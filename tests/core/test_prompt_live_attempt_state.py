"""``core.prompt._LiveAttemptState``'s own new ``meta.live`` figures
(#856): ``phase``, ``thinking_chars``, ``text_tail``, ``thinking_tail``.
"""

from __future__ import annotations

from circuitry.adapters.base import GenerateProgress
from circuitry.core.prompt import _LIVE_TAIL_CHARS, _LiveAttemptState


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
    assert "thinking_chars" not in snap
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
    assert "thinking_chars" not in snap
    assert "text_tail" not in snap
    assert "thinking_tail" not in snap

    state.apply(GenerateProgress(delta_chars=3, delta_count=1, delta_text="hmm", kind="thinking"))
    snap = _snapshot(state)
    assert snap["phase"] == "thinking"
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
