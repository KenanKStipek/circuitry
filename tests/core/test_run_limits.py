"""`runtime.limits` (#1170): what counts, what is said, and when it is looked at.

No test here waits: the clock is the test's own.
"""

from __future__ import annotations

import threading
import time
from collections.abc import Iterator
from dataclasses import dataclass
from typing import Any

import pytest

from circuitry.core import run_limits
from circuitry.core.cancellation import (
    RunCancelledBySignal,
    get_token,
    limited_run,
    process_token,
)
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.run_limits import LimitWatch, RunLimits, resolve_run_limits
from circuitry.core.store import Store


def _runtime(**limits: Any) -> dict[str, Any]:
    return {"limits": limits}


@pytest.mark.parametrize(
    ("written", "seconds"),
    [("90s", 90), ("30m", 1800), ("2h", 7200), ("1h30m", 5400), ("1h0m5s", 3605)],
)
def test_a_time_has_its_unit(written: str, seconds: int) -> None:
    limits, errors = resolve_run_limits(document=_runtime(time=written))
    assert errors == []
    assert limits.time is not None and limits.time.amount == seconds
    assert limits.setting() == {"time": written}


@pytest.mark.parametrize("value", ["30", "", "0s", "1.5h", "30 m", "5m1h", "-5s", "٣s", 30, True, [1]])
def test_a_time_without_its_unit_is_an_error(value: Any) -> None:
    limits, errors = resolve_run_limits(document=_runtime(time=value))
    assert not limits
    assert errors == [
        ("runtime.limits.time of the document must be a duration with its unit, "
        f"as 90s, 30m, 2h or 1h30m, got {value!r}.")
    ]


@pytest.mark.parametrize("value", [0, -1, 1.0, "5", True])
def test_tokens_are_a_whole_number(value: Any) -> None:
    _, errors = resolve_run_limits(config=_runtime(tokens=value))
    assert errors == [
        f"runtime.limits.tokens of the config must be a whole number above 0, got {value!r}."
    ]


@pytest.mark.parametrize("value", [0, -0.5, float("inf"), float("nan"), "2", False])
def test_a_cost_is_a_number(value: Any) -> None:
    _, errors = resolve_run_limits(options={"cost_usd": value})
    assert errors == [f"--max-cost must be a number above 0, got {value!r}."]


@pytest.mark.parametrize(
    ("key", "hint"),
    [("token", " Did you mean 'tokens'?"), ("cost-usd", " Did you mean 'cost_usd'?"), ("x", "")],
)
def test_a_key_that_is_none(key: str, hint: str) -> None:
    _, errors = resolve_run_limits(document=_runtime(**{key: 5}))
    assert errors == [
        (f"runtime.limits.{key} of the document isn't a limit; "
        f"the limits are time, tokens, cost_usd.{hint}")
    ]


def test_every_error_is_said_in_the_order_of_the_places() -> None:
    limits, errors = resolve_run_limits(
        options={"tokens": 0}, document={"limits": 5}, config=_runtime(time=1, tokens=7)
    )
    assert [error.split(" must")[0] for error in errors] == [
        "--max-tokens", "runtime.limits of the document", "runtime.limits.time of the config"
    ]
    assert limits.setting() == {"tokens": 7}


def test_the_smallest_counts_for_each() -> None:
    limits, errors = resolve_run_limits(
        options={"time": "1h", "tokens": 50},
        document=_runtime(time="90m", tokens=40, cost_usd=None),
        config=_runtime(time="59m", tokens=60, cost_usd=2),
    )
    assert errors == []
    assert limits.setting() == {"time": "59m", "tokens": 40, "cost_usd": 2}
    assert limits.sources() == {
        "limits.time": "config", "limits.tokens": "orchestration", "limits.cost_usd": "config"
    }


def test_of_equal_ones_the_first_place_counts() -> None:
    limits, _ = resolve_run_limits(
        options={"time": "60m"}, document=_runtime(time="1h", tokens=5), config=_runtime(tokens=5)
    )
    assert limits.setting() == {"time": "60m", "tokens": 5}
    assert limits.sources() == {"limits.time": "cli", "limits.tokens": "orchestration"}


@pytest.mark.parametrize("runtime", [None, {}, {"limits": None}, {"limits": {}}])
def test_no_limits(runtime: Any) -> None:
    limits, errors = resolve_run_limits(options={}, document=runtime, config=runtime)
    assert not limits and errors == []


@dataclass
class _Spent:
    effects_run: int = 0
    tokens_sent: int = 0
    tokens_received: int = 0
    cost_usd: float | None = None
    paused_seconds: float = 0.0


@dataclass
class _Clock:
    now: float = 100.0


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> Iterator[_Clock]:
    clock = _Clock()
    monkeypatch.setattr(run_limits, "_now", lambda: clock.now)
    yield clock


def _limits(**limits: Any) -> RunLimits:
    resolved, errors = resolve_run_limits(document=_runtime(**limits))
    assert errors == []
    return resolved


def test_the_time_is_over_at_its_last_moment(clock: _Clock) -> None:
    watch = LimitWatch(_limits(time="30m"), started=100.0, spent=_Spent(effects_run=41))
    clock.now += 1799.9
    assert watch.error() is None and watch.reached is None
    clock.now += 0.1
    assert watch.error() == (
        "The run reached its limit: 30m of time (the document). 41 steps had run. "
        "Go on with --resume and a higher limit."
    )
    assert watch.reached == "time"


def test_the_first_limit_that_is_reached_stays(clock: _Clock) -> None:
    spent = _Spent(effects_run=1200, tokens_sent=203_000, tokens_received=512, cost_usd=9)
    watch = LimitWatch(
        _limits(time="1s", tokens=200_000, cost_usd=1), started=100.0, spent=spent
    )
    watch.after_step()
    said = (
        "The run reached its limit: 200,000 tokens (the document); it had used 203,512. "
        "1,200 steps had run. Go on with --resume and a higher limit."
    )
    assert watch.error() == said
    clock.now += 60
    spent.effects_run += 1
    watch.after_step()
    assert (watch.reached, watch.error()) == ("tokens", said)


@pytest.mark.parametrize(
    ("limit", "cost", "said"),
    [
        (2, 2.07, "$2.00 of cost (the document); it had cost $2.07"),
        (0.125, 0.125, "$0.125 of cost (the document); it had cost $0.125"),
        (0.00002, 1234.5, "$0.00002 of cost (the document); it had cost $1,234.50"),
    ],
)
def test_a_cost_is_said_in_dollars(clock: _Clock, limit: float, cost: float, said: str) -> None:
    del clock
    watch = LimitWatch(
        _limits(cost_usd=limit), started=100.0, spent=_Spent(effects_run=1, cost_usd=cost)
    )
    watch.after_step()
    assert watch.error() == (
        f"The run reached its limit: {said}. 1 step had run. "
        "Go on with --resume and a higher limit."
    )


def test_what_is_used_below_the_limit_stops_nothing(clock: _Clock) -> None:
    del clock
    spent = _Spent(effects_run=1, tokens_sent=5, tokens_received=4, cost_usd=None)
    watch = LimitWatch(_limits(tokens=10, cost_usd=1), started=100.0, spent=spent)
    watch.after_step()
    assert watch.error() is None
    spent.tokens_received += 1
    watch.after_step()
    assert watch.reached == "tokens"


def _limit_threads() -> int:
    return sum(thread.name == "circuitry-run-limit" for thread in threading.enumerate())


def test_the_run_has_a_token_and_a_thread_of_its_own_while_it_is_limited(clock: _Clock) -> None:
    del clock
    watch = LimitWatch(_limits(tokens=10), started=100.0, spent=_Spent(tokens_sent=10))
    assert get_token() is process_token() and _limit_threads() == 0
    with watch.stopping(None):
        assert get_token() is not process_token() and _limit_threads() == 1
        get_token().check()
        watch.after_step()
        with pytest.raises(RunCancelledBySignal):
            get_token().check()
        get_token().check(done=True)
        with get_token().cleanup():
            get_token().check()
        process_token().check()
    assert get_token() is process_token() and _limit_threads() == 0
    process_token().check()


def test_a_step_does_not_begin_before_the_thread_had_its_turn(
    clock: _Clock, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(LimitWatch, "_watch", lambda *_: None)
    watch = LimitWatch(_limits(time="1s"), started=100.0, spent=_Spent())
    with watch.stopping(None):
        get_token().check()
        clock.now += 1
        with pytest.raises(RunCancelledBySignal):
            get_token().check()


def test_the_wait_for_a_person_does_not_count(clock: _Clock) -> None:
    spent = _Spent()
    watch = LimitWatch(_limits(time="30m"), started=100.0, spent=spent)
    clock.now += 7200
    spent.paused_seconds = 7200 - 1799
    assert watch.error() is None
    clock.now += 1
    assert watch.error() is not None


def test_the_thread_waits_no_longer_than_the_time_that_is_left() -> None:
    """With the computer's clock, and less than a tenth of a second."""
    started = time.monotonic() - 1799.95
    watch = LimitWatch(_limits(time="30m"), started=started, spent=_Spent())
    woken = threading.Event()
    with watch.stopping(woken.set):
        assert woken.wait(30)
        assert get_token().is_set()


def test_a_limit_stops_only_its_own_run() -> None:
    """A server has several at once, each in a thread."""
    with limited_run(lambda: "over"):
        assert get_token().is_set()
        seen: list[bool] = []
        thread = threading.Thread(target=lambda: seen.append(get_token().is_set()))
        thread.start()
        thread.join(30)
        assert seen == [False]


_QUESTION = {"mode": "decision", "model": "d", "question": "Go on?", "state": "x"}


@pytest.mark.parametrize(
    "effect",
    [
        {"type": "if", "if": _QUESTION, "then": []},
        {"type": "loop", "while": _QUESTION, "max_iterations": 2, "body": []},
    ],
    ids=["if", "while"],
)
def test_a_question_that_fails_once_the_limit_is_reached_was_stopped(
    monkeypatch: pytest.MonkeyPatch, effect: dict[str, Any]
) -> None:
    """Its failure isn't the run's own, and no `on_error` takes it."""
    reached: list[str] = []

    class Plugin:
        def execute(self, **_: Any) -> Any:
            reached.append("over")
            raise RuntimeError("no answer")

    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **_: Plugin())
    root = compile_orchestration(orch={"effects": [{**effect, "name": "asks", "on_error": "continue"}]})
    with (
        limited_run(lambda: reached[0] if reached else None),
        pytest.raises(RunCancelledBySignal),
    ):
        DynamicRuntime(root, adapter=None, model="m").execute(store=Store({}))
    assert reached == ["over"]
