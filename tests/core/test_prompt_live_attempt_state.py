"""``core.prompt._LiveAttemptState``'s own new ``meta.live`` figures
(#856): ``phase``, ``thinking_chars``, ``text_tail``, ``thinking_tail``;
and (#882) ``phase_started_at``, ``thinking_ms``.
"""

from __future__ import annotations

import pytest

import circuitry.core.prompt as prompt_module
from circuitry.adapters.base import GenerateProgress
from circuitry.core.prompt import _LIVE_TAIL_CHARS, _LiveAttemptState


class _FakeClock:
    """A clock the test controls: both ``time.monotonic()`` and
    ``_live_now_iso()`` read the same settable ``now``, so a test can
    move time by whole seconds between deltas and know exactly what
    ``phase_started_at``/``thinking_ms`` must come out to.
    """

    def __init__(self) -> None:
        self.now = 0.0

    def monotonic(self) -> float:
        return self.now

    def iso(self) -> str:
        # `:g` so a whole-second value reads "t=0", not Python's default
        # "t=0.0" -- the same literal the Rust twin's hardcoded test
        # timestamps use.
        return f"t={self.now:g}"


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> _FakeClock:
    fake = _FakeClock()
    monkeypatch.setattr(prompt_module.time, "monotonic", fake.monotonic)
    monkeypatch.setattr(prompt_module, "_live_now_iso", fake.iso)
    return fake


def _snapshot(state: _LiveAttemptState, **overrides: object) -> dict:
    kwargs: dict = {
        "attempt": 0,
        "adapter": "pi",
        "model": "m",
        "streaming": True,
        "tokens_sent_estimate": 10,
        "distinguishes_phases": True,
    }
    kwargs.update(overrides)
    return state.snapshot(**kwargs)


def test_phase_and_thinking_fields_absent_when_the_adapter_cannot_tell() -> None:
    state = _LiveAttemptState()
    state.apply(GenerateProgress(delta_chars=5, delta_count=1, delta_text="hello"))
    snap = _snapshot(state, distinguishes_phases=False)
    assert "phase" not in snap
    assert "phase_started_at" not in snap
    assert "thinking_chars" not in snap
    assert "thinking_ms" not in snap
    assert "thinking_tail" not in snap
    assert snap["text_tail"] == "hello"


def test_text_tail_absent_when_the_adapter_does_not_stream() -> None:
    state = _LiveAttemptState()
    snap = _snapshot(state, streaming=False, distinguishes_phases=False)
    assert "text_tail" not in snap


def test_phase_and_tail_fields_absent_until_there_is_content() -> None:
    # #856: a key is absent when there is nothing to supply -- never
    # present as "" while the model is still only thinking, or hasn't
    # produced anything at all yet.
    state = _LiveAttemptState()
    snap = _snapshot(state)
    assert "phase" not in snap
    assert "phase_started_at" not in snap
    assert "thinking_chars" not in snap
    assert "thinking_ms" not in snap
    assert "text_tail" not in snap
    assert "thinking_tail" not in snap

    state.apply(GenerateProgress(delta_chars=3, delta_count=1, delta_text="hmm", kind="thinking"))
    snap = _snapshot(state)
    assert snap["phase"] == "thinking"
    assert snap["phase_started_at"] == snap["first_token_at"]
    assert snap["thinking_ms"] == 0
    assert snap["thinking_tail"] == "hmm"
    assert "text_tail" not in snap


def test_phase_follows_the_kind_of_the_latest_delta() -> None:
    state = _LiveAttemptState()
    state.apply(GenerateProgress(delta_chars=3, delta_count=1, delta_text="hmm", kind="thinking"))
    snap = _snapshot(state)
    assert snap["phase"] == "thinking"
    assert snap["thinking_chars"] == 3
    assert snap["thinking_tail"] == "hmm"
    assert "text_tail" not in snap

    state.apply(GenerateProgress(delta_chars=5, delta_count=1, delta_text="hello", kind="text"))
    snap2 = _snapshot(state)
    assert snap2["phase"] == "writing"
    assert snap2["thinking_chars"] == 3
    assert snap2["thinking_tail"] == "hmm"
    assert snap2["text_tail"] == "hello"


def test_text_tail_holds_only_the_last_400_characters() -> None:
    state = _LiveAttemptState()
    state.apply(GenerateProgress(delta_chars=500, delta_count=1, delta_text="a" * 500))
    snap = _snapshot(state, distinguishes_phases=False)
    assert snap["text_tail"] == "a" * _LIVE_TAIL_CHARS


def test_phase_started_at_and_thinking_ms_through_six_deltas(clock: _FakeClock) -> None:
    # thinking, thinking, text, text, thinking, text, one second apart --
    # `phase_started_at` moves at the 3rd, 5th and 6th delta (the kind
    # changes there); `thinking_ms` is 0 while the first thinking stretch
    # is still open, then that stretch's length once it ends, then both
    # stretches' lengths once the second one ends too (#882).
    state = _LiveAttemptState()

    clock.now = 0.0
    state.apply(GenerateProgress(delta_chars=1, delta_count=1, delta_text="a", kind="thinking"))
    snap = _snapshot(state)
    assert snap["phase_started_at"] == "t=0"
    assert snap["phase_started_at"] == snap["first_token_at"]
    assert snap["thinking_ms"] == 0

    clock.now = 1.0
    state.apply(GenerateProgress(delta_chars=1, delta_count=1, delta_text="b", kind="thinking"))
    snap = _snapshot(state)
    assert snap["phase_started_at"] == "t=0"
    assert snap["thinking_ms"] == 0

    clock.now = 2.0
    state.apply(GenerateProgress(delta_chars=1, delta_count=1, delta_text="c", kind="text"))
    snap = _snapshot(state)
    assert snap["phase_started_at"] == "t=2"
    assert snap["thinking_ms"] == 2000

    clock.now = 3.0
    state.apply(GenerateProgress(delta_chars=1, delta_count=1, delta_text="d", kind="text"))
    snap = _snapshot(state)
    assert snap["phase_started_at"] == "t=2"
    assert snap["thinking_ms"] == 2000

    clock.now = 4.0
    state.apply(GenerateProgress(delta_chars=1, delta_count=1, delta_text="e", kind="thinking"))
    snap = _snapshot(state)
    assert snap["phase_started_at"] == "t=4"
    assert snap["thinking_ms"] == 2000

    clock.now = 5.0
    state.apply(GenerateProgress(delta_chars=1, delta_count=1, delta_text="f", kind="text"))
    snap = _snapshot(state)
    assert snap["phase_started_at"] == "t=5"
    assert snap["thinking_ms"] == 3000


def test_text_only_phase_started_at_equals_first_token_at_with_no_thinking_ms(
    clock: _FakeClock,
) -> None:
    state = _LiveAttemptState()
    clock.now = 7.0
    state.apply(GenerateProgress(delta_chars=5, delta_count=1, delta_text="hello", kind="text"))
    snap = _snapshot(state)
    assert snap["phase"] == "writing"
    assert snap["phase_started_at"] == snap["first_token_at"] == "t=7"
    assert "thinking_chars" not in snap
    assert "thinking_ms" not in snap


def test_thinking_ms_does_not_lose_sub_millisecond_stretches_to_separate_rounding(
    clock: _FakeClock,
) -> None:
    # Three thinking stretches of 0.4ms each, 1.2ms in total: flooring
    # each stretch on its own before adding it in would floor every one
    # of them to 0 and lose the lot. Kept unrounded until `snapshot`
    # floors the running total instead, so all 1.2ms survive as 1ms.
    state = _LiveAttemptState()
    kinds = ["thinking", "text", "thinking", "text", "thinking", "text"]
    for i, kind in enumerate(kinds):
        clock.now = i * 0.0004
        state.apply(GenerateProgress(delta_chars=1, delta_count=1, delta_text="x", kind=kind))
    snap = _snapshot(state)
    assert snap["thinking_ms"] == 1


def test_thinking_only_has_no_ended_stretch_yet(clock: _FakeClock) -> None:
    state = _LiveAttemptState()
    clock.now = 9.0
    state.apply(GenerateProgress(delta_chars=3, delta_count=1, delta_text="hmm", kind="thinking"))
    snap = _snapshot(state)
    assert snap["phase"] == "thinking"
    assert snap["phase_started_at"] == snap["first_token_at"] == "t=9"
    assert snap["thinking_ms"] == 0


def test_a_retry_attempt_starts_the_phase_clock_over(clock: _FakeClock) -> None:
    # Pins that a fresh `_LiveAttemptState` starts with neither key set,
    # regardless of what an earlier attempt's state held -- not that a
    # retry actually constructs a fresh one, which is `PromptRuntime`'s
    # own retry loop's doing, not this class's.
    first = _LiveAttemptState()
    clock.now = 5.0
    first.apply(GenerateProgress(delta_chars=3, delta_count=1, delta_text="hmm", kind="thinking"))
    clock.now = 10.0
    first.apply(GenerateProgress(delta_chars=3, delta_count=1, delta_text="bye", kind="text"))

    clock.now = 100.0
    second = _LiveAttemptState()
    second.apply(GenerateProgress(delta_chars=3, delta_count=1, delta_text="new", kind="thinking"))
    snap = _snapshot(second)
    assert snap["phase_started_at"] == snap["first_token_at"] == "t=100"
    assert snap["thinking_ms"] == 0
