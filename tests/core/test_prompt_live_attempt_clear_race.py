"""``PromptRuntime._live_attempt``'s own race (#856): a publish
still in flight when ``LivePublisher.close()``'s bounded join times out
must never land after the attempt's own ``finally`` clears ``meta.live``.
"""

from __future__ import annotations

import threading
import time
from dataclasses import dataclass

from circuitry.adapters.base import GenerateOptions, GenerateProgress
from circuitry.core.prompt import PromptDefinition, PromptRuntime
from circuitry.core.store import Store


@dataclass
class _StreamingAdapter:
    name: str = "pi"
    streams: bool = True
    distinguishes_thinking: bool = False


def test_a_slow_in_flight_publish_never_lands_after_the_clear() -> None:
    # `LivePublisher.close()` joins its writer thread for at most 5s. A
    # `store.set` slower than that -- scheduling delay, not an actual slow
    # write in practice -- must still never leave `meta.live` behind: the
    # attempt's own clear waits for the in-flight write instead of racing
    # past it.
    definition = PromptDefinition(name="greeting", template="hi")
    adapter = _StreamingAdapter()
    runtime = PromptRuntime(definition, adapter=adapter, model="m")
    store = Store({})

    started = threading.Event()
    release = threading.Event()
    original_set = store.set
    calls = 0

    def _slow_set(path: str, value: object, **how: bool) -> None:
        # The first call is `_live_attempt`'s own synchronous write when
        # the attempt starts -- only a later one, from the publisher's
        # own writer thread, is the one this test puts in flight.
        nonlocal calls
        calls += 1
        if calls == 1:
            original_set(path, value, **how)
            return
        started.set()
        release.wait(timeout=10.0)
        original_set(path, value, **how)

    store.set = _slow_set  # type: ignore[method-assign]
    threading.Timer(6.0, release.set).start()

    t0 = time.monotonic()
    with runtime._live_attempt(
        store=store,
        attempt_index=0,
        adapter=adapter,
        adapter_name="pi",
        model_name="m",
        prompt="hi",
        timeout_seconds=None,
        options=GenerateOptions(),
    ) as live_options:
        live_options.on_progress(GenerateProgress(delta_chars=3, delta_count=1, delta_text="hmm"))
        assert started.wait(timeout=2.0), "the publisher never reached the slow store.set"
    elapsed = time.monotonic() - t0

    # The buggy version of this returns right at `close()`'s own 5s bound,
    # before the slow write (due at 6s) ever lands -- so a check made the
    # instant the `with` block exits would pass even on the bug, having
    # looked too early. Wait out the slow write's own deadline (plus a
    # margin) before judging the final state, regardless of which path
    # the `with` block itself already took.
    remaining = 6.5 - (time.monotonic() - t0)
    if remaining > 0:
        time.sleep(remaining)

    assert store.get("greeting.meta.live") is None
    assert elapsed >= 5.9, f"_live_attempt returned after only {elapsed:.1f}s -- it didn't wait for the in-flight publish"
