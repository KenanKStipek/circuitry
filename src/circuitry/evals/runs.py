"""The runs of ``cof eval``: some of them at the same time, in this process, until all are
done, or a limit or a signal ends them."""

from __future__ import annotations

import contextlib
import contextvars
import logging
import queue
import threading
import time
from collections import deque
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..core.cancellation import deferred_signal_region, get_token
from .file import Case
from .plan import Plan, Settings, request_of

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..core.run_limits import LimitWatch

__all__ = ["Outcome", "Ran", "noted_warnings", "run_all"]

_POLL_SECONDS = 0.2


@dataclass(frozen=True)
class Ran:
    """A run that came to its end."""

    column: int
    case: int
    turn: int
    #: None for one that failed: it is neither right nor wrong.
    right: bool | None
    error: str | None = None
    #: What the conditions read, by path. None for one where nothing was.
    values: Mapping[str, Any] = field(default_factory=dict)
    tokens: int = 0
    seconds: float = 0.0
    cost_usd: float | None = None


@dataclass
class Outcome:
    ran: list[Ran] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    seconds: float = 0.0
    #: Why no run can begin any more.
    refused: str | None = None
    #: The limit for all runs together that ended it: what was reached, as a sentence.
    limit: str | None = None
    #: With what this program ends, if a signal stopped it.
    signal: int | None = None


#: Set while the conditions of a case are asked. What they read is shown with the results.
_asks: contextvars.ContextVar[bool] = contextvars.ContextVar("asks", default=False)


class _Noted(logging.Filter):
    """Keeps what the runs log, each text once, and lets nothing through."""

    def __init__(self, to: dict[str, None]) -> None:
        super().__init__()
        self._to = to

    def filter(self, record: logging.LogRecord) -> bool:
        if record.levelno >= logging.WARNING and not _asks.get():
            self._to.setdefault(record.getMessage(), None)
        return False


@contextlib.contextmanager
def noted_warnings() -> Iterator[dict[str, None]]:
    """What the package logs in here isn't shown, but is in the dict that this gives: all
    runs say the same."""
    noted: dict[str, None] = {}
    note = _Noted(noted)
    handlers = list(logging.getLogger("circuitry").handlers)
    for handler in handlers:
        handler.addFilter(note)
    try:
        yield noted
    finally:
        for handler in handlers:
            handler.removeFilter(note)


def run_all(
    plan: Plan,
    settings: Settings,
    *,
    limits: Mapping[str, Any],
    progress: Callable[[int], None] = lambda done: None,
) -> Outcome:
    """Every case once with each model, then every case the second time, and so on: what
    ends it early leaves about as many runs of each."""
    from ..cli.interrupts import SigHupInterrupt, SigTermInterrupt

    cases = range(len(plan.checked.evals.cases))
    waiting = deque(
        (column, case, turn)
        for turn in range(plan.repeat)
        for column in range(len(plan.columns))
        for case in cases
    )
    outcome = Outcome()
    began = time.monotonic()
    with noted_warnings() as noted, _all_within(limits, outcome) as observer:
        work = _Work(plan, settings, outcome, observer)
        try:
            work.go_on(waiting, progress)
        except KeyboardInterrupt as exc:
            hangup, term = isinstance(exc, SigHupInterrupt), isinstance(exc, SigTermInterrupt)
            outcome.signal = 129 if hangup else 143 if term else 130
            work.go_on(deque(), progress)
    outcome.seconds = time.monotonic() - began
    if len(outcome.ran) == plan.runs:
        outcome.limit = None  # It was reached with the last step.
    outcome.warnings = list(dict.fromkeys([*outcome.warnings, *noted]))
    return outcome


class _Work:
    def __init__(
        self, plan: Plan, settings: Settings, outcome: Outcome, observer: Any
    ) -> None:
        self.plan, self.settings, self.outcome, self.observer = plan, settings, outcome, observer
        self.started: list[threading.Thread] = []
        self.ended: list[None] = []
        #: Gets something whenever a run has ended. (One of C: a signal that comes while the
        #: main thread waits for it leaves no lock behind.)
        self.news: queue.SimpleQueue[None] = queue.SimpleQueue()
        #: The bytes of the document, for all runs: who changes it meanwhile doesn't mix two.
        self.file_cache: dict[Path, bytes] = {}

    def go_on(self, waiting: deque[tuple[int, int, int]], progress: Callable[[int], None]) -> None:
        """Starts what is *waiting*, and comes back when nothing runs any more."""
        token = get_token()
        while True:
            if token.is_set() or self.outcome.refused is not None:
                waiting.clear()
            running = len(self.started) - len(self.ended)
            if not waiting and not running:
                return
            while waiting and running < self.plan.at_once:
                with deferred_signal_region():
                    context = contextvars.copy_context()
                    thread = threading.Thread(
                        target=context.run, args=(self._run, *waiting.popleft()), daemon=True
                    )
                    self.started.append(thread)
                    thread.start()
                running += 1
            progress(len(self.outcome.ran))
            with contextlib.suppress(queue.Empty):
                self.news.get(timeout=_POLL_SECONDS)

    def _run(self, column: int, case: int, turn: int) -> None:
        try:
            self._run_and_judge(column, case, turn)
        except BaseException as exc:
            # A signal can come as one. Anything else is a mistake of ours, and no answer.
            if not get_token().is_set():
                self.outcome.ran.append(Ran(column, case, turn, None, f"{type(exc).__name__}: {exc}"))
        finally:
            self.ended.append(None)
            self.news.put(None)

    def _run_and_judge(self, column: int, case: int, turn: int) -> None:
        from ..cli.runtime_shim import run

        request = request_of(
            self.plan.checked, case, self.plan.columns[column], self.settings,
            file_cache=self.file_cache, effect_observer=self.observer,
        )  # fmt: skip
        result = run(request)
        refused = sorted(request.stand_ins.refused)
        if not result.ok and get_token().is_set():
            return  # It was cut off.
        if not result.began:
            self.outcome.refused = result.error or "The run didn't begin"
            return
        self.outcome.warnings += result.warnings
        right: bool | None = None
        error, values = result.error, dict[str, Any]()
        if refused:
            # An `on_error` may have let it go on.
            error = f"{', '.join(refused)} can do something outside of a run, and has no stand-in"
        elif result.ok:
            right, error, values = _judge(self.plan.checked.evals.cases[case], result.state)
        last_run = (result.state.get("runtime") or {}).get("last_run") or {}
        totals = last_run.get("totals") or {}
        self.outcome.ran.append(
            Ran(
                column, case, turn, right, error, values,
                tokens=totals.get("tokens_sent", 0) + totals.get("tokens_received", 0),
                seconds=totals.get("wall_time_s", 0.0),
                cost_usd=totals.get("cost_usd"),
            )
        )  # fmt: skip


def _judge(
    case: Case, state: dict[str, Any]
) -> tuple[bool | None, str | None, dict[str, Any]]:
    """Whether every condition of *case* holds, as an ``if`` would read it, or why that
    can't be said; and what they have read."""
    from ..core.cel_eval import CelError, condition_paths, decision_inputs, evaluate_cel

    right, values = True, dict[str, Any]()
    asks = _asks.set(True)
    try:
        for expr in case.expect:
            if not condition_paths(expr).reads_whole_state:
                found, unset = decision_inputs(expr, state)
                values.update(dict.fromkeys(unset))
                values.update(found)
            right = evaluate_cel(expr, state) and right
    except CelError as exc:
        return None, str(exc), values
    finally:
        _asks.reset(asks)
    return right, None, values


@contextlib.contextmanager
def _all_within(
    options: Mapping[str, Any], outcome: Outcome
) -> Iterator[Callable[[str, dict[str, Any]], None] | None]:
    """The limits *options* for all runs in here together. Gives what has to see each step
    of them."""
    from ..cli.runtime_shim import _limit_observer, _TotalsAccumulator
    from ..core.run_limits import LimitWatch, resolve_run_limits

    limits, errors = resolve_run_limits(options=options)
    assert not errors, errors
    if not any(value is not None for value in options.values()):
        yield None
        return
    spent, lock = _TotalsAccumulator(), threading.Lock()
    watch = LimitWatch(limits, started=time.monotonic(), spent=spent)
    look = _limit_observer(watch, limits, outcome.warnings)

    def observe(path: str, node: dict[str, Any]) -> None:
        with lock:
            spent.observe(path, node)
        look(path, node)

    with watch.stopping(None):
        yield observe
    outcome.limit = _reached(watch, options)


def _reached(watch: LimitWatch, options: Mapping[str, Any]) -> str | None:
    key = watch.reached
    if key is None:
        return None
    option = "--max-cost" if key == "cost_usd" else f"--max-{key}"
    return f"It ended early, at the limit for all runs together: {option} {options[key]}."
