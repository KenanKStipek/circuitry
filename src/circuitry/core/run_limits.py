"""``runtime.limits``: how long a whole run may work, how many tokens it may
use and what it may cost (#1170).

The config, the document and the options of a run each may set all three, and
the smallest counts: a document can only lower what the user allows. What
counts is what ``runtime.last_run.totals`` counts, and time runs from where
``wall_time_s`` does. A run that has reached a limit stops the way that a
first signal stops one, through its own token
(``core.cancellation.limited_run``).
"""

from __future__ import annotations

import math
import queue
import re
import threading
import time
from collections.abc import Callable, Iterator, Mapping
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Any, Protocol

from .cancellation import CancellationToken, limited_run
from .document_check import near_miss

SETTING_PATH = "runtime.limits"

_KEYS = ("time", "tokens", "cost_usd")

_DURATION = re.compile(r"(?:([0-9]+)h)?(?:([0-9]+)m)?(?:([0-9]+)s)?")

#: The longest that a thread is asked to wait at once, and the shortest: while the
#: run waits for a person, the time that is left doesn't change.
_LONGEST_WAIT_SECONDS = 3600.0
_SHORTEST_WAIT_SECONDS = 0.05

_now = time.monotonic


@dataclass(frozen=True)
class Limit:
    #: Seconds, tokens or dollars.
    amount: float
    #: As it was written.
    written: Any
    #: Who set it, as ``effective_settings.sources`` has it.
    source: str


@dataclass(frozen=True)
class RunLimits:
    time: Limit | None = None
    tokens: Limit | None = None
    cost_usd: Limit | None = None

    def __bool__(self) -> bool:
        return any(getattr(self, key) is not None for key in _KEYS)

    def setting(self) -> dict[str, Any]:
        """The limits that count, as ``runtime.limits`` has them."""
        return {key: limit.written for key, limit in self._each()}

    def sources(self) -> dict[str, str]:
        return {f"limits.{key}": limit.source for key, limit in self._each()}

    def _each(self) -> Iterator[tuple[str, Limit]]:
        for key in _KEYS:
            limit = getattr(self, key)
            if limit is not None:
                yield key, limit


NO_LIMITS = RunLimits()


def _duration_seconds(value: Any) -> int | None:
    match = _DURATION.fullmatch(value) if isinstance(value, str) else None
    if match is None:
        return None
    hours, minutes, seconds = (int(part or 0) for part in match.groups())
    return hours * 3600 + minutes * 60 + seconds or None


def _amount(key: str, value: Any) -> tuple[float | None, str]:
    """What *value* says, and what it must be."""
    if key == "time":
        must = "a duration with its unit, as 90s, 30m, 2h or 1h30m"
        return _duration_seconds(value), must
    number = isinstance(value, (int, float)) and not isinstance(value, bool)
    if key == "tokens":
        good = number and isinstance(value, int) and value > 0
        return (value if good else None), "a whole number above 0"
    good = number and math.isfinite(value) and value > 0
    return (value if good else None), "a number above 0"


def _parse(block: Any, source: str, named: Callable[[str], str]) -> tuple[dict[str, Limit], list[str]]:
    found: dict[str, Limit] = {}
    errors: list[str] = []
    for key, value in block.items():
        if key not in _KEYS:
            meant = near_miss(str(key), frozenset(_KEYS))
            hint = f" Did you mean {meant!r}?" if meant is not None else ""
            errors.append(
                f"{named(str(key))} isn't a limit; the limits are {', '.join(_KEYS)}.{hint}"
            )
        elif value is not None:
            amount, must = _amount(key, value)
            if amount is None:
                errors.append(f"{named(key)} must be {must}, got {value!r}.")
            else:
                found[key] = Limit(amount, value, source)
    return found, errors


def resolve_run_limits(
    *,
    options: Mapping[str, Any] | None = None,
    document: Any = None,
    config: Any = None,
) -> tuple[RunLimits, list[str]]:
    """The limits of a run, and what is wrong with them.

    *options* are ``--max-time`` and the others by their key; *document* and
    *config* are the two ``runtime:`` blocks. Of equal limits the first one
    counts, in this order.
    """
    places: list[tuple[str, Any, Callable[[str], str]]] = [
        ("cli", options, _option),
        ("orchestration", _block(document), lambda key: f"{SETTING_PATH}.{key} of the document"),
        ("config", _block(config), lambda key: f"{SETTING_PATH}.{key} of the config"),
    ]
    smallest: dict[str, Limit] = {}
    errors: list[str] = []
    for source, block, named in places:
        if block is None:
            continue
        if not isinstance(block, Mapping):
            whose = "the document" if source == "orchestration" else "the config"
            errors.append(f"{SETTING_PATH} of {whose} must be an object, got {block!r}.")
            continue
        found, wrong = _parse(block, source, named)
        errors += wrong
        for key, limit in found.items():
            if key not in smallest or limit.amount < smallest[key].amount:
                smallest[key] = limit
    return RunLimits(**smallest), errors


def _block(runtime: Any) -> Any:
    return runtime.get("limits") if isinstance(runtime, Mapping) else None


def _option(key: str) -> str:
    return "--max-cost" if key == "cost_usd" else f"--max-{key}"


def _dollars(amount: float) -> str:
    """Cents, and as many more digits as it takes to say something."""
    for digits in (4, 10):
        whole, _, rest = f"{amount:.{digits}f}".partition(".")
        rest = rest.rstrip("0")
        if rest or int(whole):
            break
    return f"${int(whole):,}.{rest.ljust(2, '0')}"


class Spent(Protocol):
    """What a run has used so far: ``cli.runtime_shim._TotalsAccumulator``."""

    effects_run: int
    tokens_sent: int
    tokens_received: int
    cost_usd: float | None

    @property
    def paused_seconds(self) -> float:
        """How long the run did nothing but wait for a person's answer."""


class LimitWatch:
    """Looks whether a run has reached one of its limits."""

    def __init__(self, limits: RunLimits, *, started: float, spent: Spent) -> None:
        self._limits = limits
        self._started = started
        self._spent = spent
        #: The first limit that was reached, and what the run says then. No
        #: lock: a signal's handler asks for it, in the middle of anything.
        self._reached: dict[str, tuple[str, str]] = {}
        #: Wakes the thread: to stop the run, or (``None``) to end itself.
        self._wake: queue.SimpleQueue[str | None] = queue.SimpleQueue()

    def worked_seconds(self) -> float:
        """How long the run has worked. What doesn't count is taken off here."""
        return _now() - self._started - self._spent.paused_seconds

    def _remaining(self) -> float | None:
        limit = self._limits.time
        return None if limit is None else limit.amount - self.worked_seconds()

    @property
    def reached(self) -> str | None:
        """``time``, ``tokens`` or ``cost_usd``, once the run has reached it."""
        first = self._reached.get("first")
        return first[0] if first else None

    def error(self) -> str | None:
        """What the run ends with, ``None`` while no limit is reached. Looks at
        the clock itself: a step must not begin because a thread that waits for
        the time hasn't had its turn."""
        if not self._reached:
            remaining = self._remaining()
            if remaining is None or remaining > 0:
                return None
            self._reach("time")
        return self._reached["first"][1]

    def after_step(self) -> None:
        """Called once a step is in the totals."""
        tokens, cost = self._limits.tokens, self._limits.cost_usd
        spent = self._spent
        if tokens is not None and spent.tokens_sent + spent.tokens_received >= tokens.amount:
            self._reach("tokens")
        elif cost is not None and (spent.cost_usd or 0) >= cost.amount:
            self._reach("cost_usd")

    def _reach(self, key: str) -> None:
        if self._reached:
            return
        limit = getattr(self._limits, key)
        place = {
            "cli": _option(key),
            "orchestration": "the document",
            "config": f"{SETTING_PATH} of the config",
        }[limit.source]
        if key == "time":
            what = f"{limit.written} of time ({place})"
        elif key == "tokens":
            used = self._spent.tokens_sent + self._spent.tokens_received
            what = f"{limit.amount:,} tokens ({place}); it had used {used:,}"
        else:
            cost = _dollars(self._spent.cost_usd or 0)
            what = f"{_dollars(limit.amount)} of cost ({place}); it had cost {cost}"
        ran = self._spent.effects_run
        steps = "No step" if not ran else "1 step" if ran == 1 else f"{ran:,} steps"
        error = (
            f"The run reached its limit: {what}. {steps} had run. "
            "Go on with --resume and a higher limit."
        )
        self._reached.setdefault("first", (key, error))
        self._wake.put(key)

    def _watch(self, token: CancellationToken, wake_main: Callable[[], None] | None) -> None:
        while self.error() is None:
            remaining = self._remaining()
            try:
                if self._wake.get(
                    timeout=None
                    if remaining is None
                    else min(max(remaining, _SHORTEST_WAIT_SECONDS), _LONGEST_WAIT_SECONDS)
                ) is None:
                    return
            except queue.Empty:
                pass
        token.request()
        if wake_main is not None:
            wake_main()

    @contextmanager
    def stopping(self, wake_main: Callable[[], None] | None) -> Iterator[None]:
        """The run in the ``with`` body stops when it reaches a limit.

        A thread waits for that: it ends the programs that run then, which a
        step of the run itself may be waiting for. *wake_main* interrupts the
        main thread, if the run is on it.
        """
        with limited_run(self.error) as token:
            thread = threading.Thread(
                target=self._watch,
                args=(token, wake_main),
                name="circuitry-run-limit",
                daemon=True,
            )
            thread.start()
            try:
                yield
            finally:
                self._wake.put(None)
                thread.join()
