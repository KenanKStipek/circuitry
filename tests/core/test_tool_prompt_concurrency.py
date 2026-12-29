"""`ToolRuntime`/`PromptRuntime` hold a `RunConcurrencyLimiter` slot for the
duration of their actual dispatch, acquired before it and released after
(#274). The limiter rides `runtime_config["_concurrency_limiter"]` the same
way every other run-wide setting does; a `runtime_config` with no such key
dispatches exactly as it did before this feature existed.
"""

from __future__ import annotations

import threading
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from unittest.mock import MagicMock

import pytest

from circuitry.adapters.base import GenerateResult
from circuitry.core.cancellation import CancellationToken
from circuitry.core.concurrency import (
    RUNTIME_CONFIG_KEY,
    RunConcurrencyLimiter,
    UnknownConcurrencyGroupError,
)
from circuitry.core.expect import ExpectDef
from circuitry.core.prompt import PromptDefinition, PromptRuntime, RetryPolicyDef
from circuitry.core.store import Store
from circuitry.core.tool import ToolDefinition, ToolRuntime
from circuitry.plugins.base import ToolResult

_JOIN_TIMEOUT = 30.0


class _TrackingPlugin:
    """A fake tool plugin that sleeps and records peak in-flight calls.

    An optional ``barrier``, sized to the concurrency a test expects,
    makes the peak deterministic instead of inferred from the wall clock
    (#456): a call waits on it while counted as in flight, so a lower
    peak than expected times out with ``BrokenBarrierError`` instead of
    racing a sleep.
    """

    def __init__(self, delay: float = 0.03, barrier: threading.Barrier | None = None) -> None:
        self._delay = delay
        self._barrier = barrier
        self._lock = threading.Lock()
        self._in_flight = 0
        self.max_in_flight = 0

    def execute(self, *, params: dict, timeout_seconds: int) -> ToolResult:
        with self._lock:
            self._in_flight += 1
            self.max_in_flight = max(self.max_in_flight, self._in_flight)
        if self._barrier is not None:
            self._barrier.wait()
        time.sleep(self._delay)
        with self._lock:
            self._in_flight -= 1
        return ToolResult(value="ok", raw={}, stdout="", stderr="", exit_code=0)


@dataclass
class _TrackingAdapter:
    delay: float = 0.03
    name: str = "tracking"
    barrier: threading.Barrier | None = None
    max_concurrent: int = field(default=0)
    _lock: threading.Lock = field(default_factory=threading.Lock)
    _in_flight: int = field(default=0)

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
        with self._lock:
            self._in_flight += 1
            self.max_concurrent = max(self.max_concurrent, self._in_flight)
        if self.barrier is not None:
            self.barrier.wait()
        time.sleep(self.delay)
        with self._lock:
            self._in_flight -= 1
        return GenerateResult(text=prompt, raw={"model": model})


def test_tool_runtime_respects_global_cap(monkeypatch: pytest.MonkeyPatch) -> None:
    plugin = _TrackingPlugin()
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)

    limiter = RunConcurrencyLimiter(max_concurrency=1)
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})

    def run_one(i: int) -> None:
        defn = ToolDefinition(name=f"t{i}", provider="fake", params={})
        ToolRuntime(defn, runtime_config=runtime_config).execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(run_one, range(4)))

    assert plugin.max_in_flight == 1


def test_tool_runtime_without_a_limiter_is_unaffected(monkeypatch: pytest.MonkeyPatch) -> None:
    """No `_concurrency_limiter` in runtime_config: full, uncapped concurrency,
    exactly like before this feature existed.

    A barrier sized to all four calls (#456), not a sleep, proves the
    peak: on a slow runner the fourth call can start after the first has
    already finished.
    """
    plugin = _TrackingPlugin(delay=0.05, barrier=threading.Barrier(4, timeout=5))
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)
    store = Store({})

    def run_one(i: int) -> None:
        defn = ToolDefinition(name=f"t{i}", provider="fake", params={})
        ToolRuntime(defn).execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(run_one, range(4)))

    assert plugin.max_in_flight == 4


def test_tool_runtime_group_cap(monkeypatch: pytest.MonkeyPatch) -> None:
    plugin = _TrackingPlugin()
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)

    limiter = RunConcurrencyLimiter(groups={"gpu": 1})
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})

    def run_one(i: int) -> None:
        defn = ToolDefinition(name=f"t{i}", provider="fake", params={}, group="gpu")
        ToolRuntime(defn, runtime_config=runtime_config).execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(run_one, range(4)))

    assert plugin.max_in_flight == 1


def test_tool_runtime_waiting_for_meta_is_visible_while_blocked(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    plugin = _TrackingPlugin(delay=0.1)
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)

    limiter = RunConcurrencyLimiter(groups={"gpu": 1})
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})
    seen_waiting: list[str | None] = []

    def watch() -> None:
        # Poll the second effect's node until it shows up waiting, or the
        # first effect finishes — whichever happens first.
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            node = store.state.get("second")
            if node is not None:
                waiting = node.get("meta", {}).get("waiting_for")
                if waiting is not None:
                    seen_waiting.append(waiting)
                    return
            time.sleep(0.005)

    def run(name: str) -> None:
        defn = ToolDefinition(name=name, provider="fake", params={}, group="gpu")
        ToolRuntime(defn, runtime_config=runtime_config).execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=3) as pool:
        f_first = pool.submit(run, "first")
        f_watch = pool.submit(watch)
        time.sleep(0.02)
        f_second = pool.submit(run, "second")
        f_first.result()
        f_second.result()
        f_watch.result()

    assert seen_waiting == ["gpu"]
    # Cleared once acquired.
    assert store.state["second"]["meta"]["waiting_for"] is None


def test_tool_runtime_unknown_group_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    plugin = _TrackingPlugin()
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)

    limiter = RunConcurrencyLimiter(groups={"gpu": 1})
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    defn = ToolDefinition(name="t", provider="fake", params={}, group="comfy")
    store = Store({})

    with pytest.raises(UnknownConcurrencyGroupError):
        ToolRuntime(defn, runtime_config=runtime_config).execute(store=store, ctx={})


def test_prompt_runtime_respects_global_cap() -> None:
    adapter = _TrackingAdapter()
    limiter = RunConcurrencyLimiter(max_concurrency=1)
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})

    def run_one(i: int) -> None:
        defn = PromptDefinition(name=f"p{i}", template="go")
        PromptRuntime(
            defn, adapter=adapter, model="unit-test", runtime_config=runtime_config
        ).execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(run_one, range(4)))

    assert adapter.max_concurrent == 1


def test_prompt_runtime_group_cap() -> None:
    adapter = _TrackingAdapter()
    limiter = RunConcurrencyLimiter(groups={"gpu": 1})
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})

    def run_one(i: int) -> None:
        defn = PromptDefinition(name=f"p{i}", template="go", group="gpu")
        PromptRuntime(
            defn, adapter=adapter, model="unit-test", runtime_config=runtime_config
        ).execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(run_one, range(4)))

    assert adapter.max_concurrent == 1


def test_prompt_runtime_without_a_limiter_is_unaffected() -> None:
    """A barrier sized to all four calls (#456), not a sleep, proves the
    peak: on a slow runner the fourth call can start after the first has
    already finished."""
    adapter = _TrackingAdapter(delay=0.05, barrier=threading.Barrier(4, timeout=5))
    store = Store({})

    def run_one(i: int) -> None:
        defn = PromptDefinition(name=f"p{i}", template="go")
        PromptRuntime(defn, adapter=adapter, model="unit-test").execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(run_one, range(4)))

    assert adapter.max_concurrent == 4


def test_prompt_runtime_waiting_for_meta_is_visible_while_blocked() -> None:
    """Same visibility `test_tool_runtime_waiting_for_meta_is_visible_while_blocked`
    proves for a tool, for a prompt (#274: only the tool side had
    a test)."""
    adapter = _TrackingAdapter(delay=0.1)
    limiter = RunConcurrencyLimiter(groups={"gpu": 1})
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})
    seen_waiting: list[str | None] = []

    def watch() -> None:
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            node = store.state.get("second")
            if node is not None:
                waiting = node.get("meta", {}).get("waiting_for")
                if waiting is not None:
                    seen_waiting.append(waiting)
                    return
            time.sleep(0.005)

    def run(name: str) -> None:
        defn = PromptDefinition(name=name, template="go", group="gpu")
        PromptRuntime(
            defn, adapter=adapter, model="unit-test", runtime_config=runtime_config
        ).execute(store=store, ctx={})

    with ThreadPoolExecutor(max_workers=3) as pool:
        f_first = pool.submit(run, "first")
        f_watch = pool.submit(watch)
        time.sleep(0.02)
        f_second = pool.submit(run, "second")
        f_first.result()
        f_second.result()
        f_watch.result()

    assert seen_waiting == ["gpu"]
    assert store.state["second"]["meta"]["waiting_for"] is None


def test_prompt_runtime_zero_retries_still_releases_the_slot() -> None:
    """A ``default_prompt_retries`` of 0 makes the retry loop run zero
    times, falling through `execute`'s dispatch `try` with no `return` and
    no exception — the one path the old hand-written release calls missed
    (#274). A second prompt under the same cap of 1 must still
    get its slot; joined with a timeout so a reintroduced leak fails loudly
    instead of hanging the suite."""
    adapter = _TrackingAdapter()
    limiter = RunConcurrencyLimiter(max_concurrency=1)
    runtime_config = {RUNTIME_CONFIG_KEY: limiter, "default_prompt_retries": 0}
    store = Store({})

    def run(name: str) -> None:
        defn = PromptDefinition(name=name, template="go")
        PromptRuntime(
            defn, adapter=adapter, model="unit-test", runtime_config=runtime_config
        ).execute(store=store, ctx={})

    errors: list[BaseException] = []

    def go() -> None:
        try:
            run("first")
            run("second")
        except BaseException as exc:
            errors.append(exc)

    thread = threading.Thread(target=go, daemon=True)
    thread.start()
    thread.join(timeout=_JOIN_TIMEOUT)
    assert not thread.is_alive(), (
        "second prompt never dispatched — the first leaked its slot"
    )
    if errors:
        raise errors[0]


def test_prompt_runtime_on_error_continue_releases_the_slot_on_failure() -> None:
    """A failed dispatch (`on_error: continue`) must release its slot in
    the `except` path too — proven by a second prompt under the same cap
    of 1 still dispatching, joined with a timeout (#274)."""

    class _FailingAdapter:
        name = "failing"

        def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
            raise RuntimeError("boom")

    adapter = _FailingAdapter()
    limiter = RunConcurrencyLimiter(max_concurrency=1)
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})

    ok_adapter = _TrackingAdapter()
    errors: list[BaseException] = []

    def go() -> None:
        try:
            failing_defn = PromptDefinition(name="first", template="go", on_error="continue")
            PromptRuntime(
                failing_defn, adapter=adapter, model="unit-test", runtime_config=runtime_config
            ).execute(store=store, ctx={})

            ok_defn = PromptDefinition(name="second", template="go")
            PromptRuntime(
                ok_defn, adapter=ok_adapter, model="unit-test", runtime_config=runtime_config
            ).execute(store=store, ctx={})
        except BaseException as exc:
            errors.append(exc)

    thread = threading.Thread(target=go, daemon=True)
    thread.start()
    thread.join(timeout=_JOIN_TIMEOUT)
    assert not thread.is_alive(), (
        "second prompt never dispatched — the failed first leaked its slot"
    )
    if errors:
        raise errors[0]
    assert store.state["first"]["meta"]["error"] is not None
    assert ok_adapter.max_concurrent == 1


def test_tool_retry_releases_group_slot_during_backoff(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A grouped tool's retry loop releases its slot before the backoff
    sleep between attempts (#333 x #273) — another grouped leaf, scheduled
    while the first is sleeping, must still be able to acquire and finish
    well inside that sleep rather than block on it."""
    limiter = RunConcurrencyLimiter(groups={"gpu": 1})
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})

    ok_result = ToolResult(value="done", raw={}, stdout="", stderr="", exit_code=0)
    retry_plugin = MagicMock()
    attempt_failed = threading.Event()

    def retry_side_effect(*, params: dict, timeout_seconds: int) -> ToolResult:
        if retry_plugin.execute.call_count == 1:
            attempt_failed.set()
            raise RuntimeError("transient")
        return ok_result

    retry_plugin.execute.side_effect = retry_side_effect
    second_plugin = _TrackingPlugin(delay=0.01)

    def build_plugin(*, plugin_name: str, runtime: dict) -> object:
        return retry_plugin if plugin_name == "retry_provider" else second_plugin

    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", build_plugin)

    second_is_done = threading.Event()
    done_in_the_pause: list[bool] = []

    def pause(self: CancellationToken, seconds: float) -> None:
        done_in_the_pause.append(second_is_done.wait(timeout=_JOIN_TIMEOUT))

    monkeypatch.setattr(CancellationToken, "sleep_or_raise", pause)
    retry_defn = ToolDefinition(
        name="retry_tool",
        provider="retry_provider",
        params={},
        group="gpu",
        retries=RetryPolicyDef(max_attempts=2, backoff_ms=300),
    )
    second_defn = ToolDefinition(
        name="second_tool", provider="second_provider", params={}, group="gpu"
    )

    def run_retry() -> None:
        ToolRuntime(retry_defn, runtime_config=runtime_config).execute(store=store, ctx={})

    def run_second() -> None:
        assert attempt_failed.wait(timeout=_JOIN_TIMEOUT)
        ToolRuntime(second_defn, runtime_config=runtime_config).execute(store=store, ctx={})
        second_is_done.set()

    with ThreadPoolExecutor(max_workers=2) as pool:
        f_retry = pool.submit(run_retry)
        f_second = pool.submit(run_second)
        f_retry.result(timeout=2 * _JOIN_TIMEOUT)
        f_second.result(timeout=_JOIN_TIMEOUT)

    # The second tool ran in the gap instead of blocking on the group slot
    # the first attempt still held.
    assert done_in_the_pause == [True]
    assert store.state["retry_tool"]["value"] == "done"


def test_tool_expect_model_mode_runs_after_group_slot_released(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A model-mode `expect:` on a grouped tool dispatches its own adapter
    call after the tool's group slot is released (#333 x #273) — a second
    grouped leaf, scheduled while `expect:` is still evaluating, must not
    block waiting for that slot."""
    limiter = RunConcurrencyLimiter(groups={"gpu": 1})
    runtime_config = {RUNTIME_CONFIG_KEY: limiter}
    store = Store({})

    ok_result = ToolResult(value="a summary", raw={}, stdout="", stderr="", exit_code=0)
    first_plugin = MagicMock()
    first_plugin.execute.return_value = ok_result
    second_plugin = _TrackingPlugin(delay=0.01)

    def build_plugin(*, plugin_name: str, runtime: dict) -> object:
        return first_plugin if plugin_name == "first_provider" else second_plugin

    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", build_plugin)

    expect_started = threading.Event()
    second_is_done = threading.Event()
    done_beside_expect: list[bool] = []

    class _SlowAdapter:
        name = "slow"

        def generate(
            self, *, model: str, prompt: str, timeout_seconds: int = 120
        ) -> GenerateResult:
            expect_started.set()
            done_beside_expect.append(second_is_done.wait(timeout=_JOIN_TIMEOUT))
            return GenerateResult(text="yes", raw={"model": model})

    defn = ToolDefinition(
        name="first_tool",
        provider="first_provider",
        params={},
        group="gpu",
        expect=ExpectDef(mode="model", template="Does this look right? {{value}}"),
    )
    second_defn = ToolDefinition(
        name="second_tool", provider="second_provider", params={}, group="gpu"
    )

    def run_first() -> None:
        ToolRuntime(
            defn, runtime_config=runtime_config, adapter=_SlowAdapter(), model="m"
        ).execute(store=store, ctx={})

    def run_second() -> None:
        assert expect_started.wait(timeout=_JOIN_TIMEOUT)
        ToolRuntime(second_defn, runtime_config=runtime_config).execute(store=store, ctx={})
        second_is_done.set()

    with ThreadPoolExecutor(max_workers=2) as pool:
        f_first = pool.submit(run_first)
        f_second = pool.submit(run_second)
        f_first.result(timeout=2 * _JOIN_TIMEOUT)
        f_second.result(timeout=_JOIN_TIMEOUT)

    # The second tool ran while expect: was still in flight instead of
    # waiting on it.
    assert done_beside_expect == [True]
    assert store.state["first_tool"]["meta"]["expect"]["result"] is True
