"""``core.prompt._LiveAttemptState``'s own new ``meta.live`` figures
(#856): ``phase``, ``thinking_chars``, ``text_tail``, ``thinking_tail``,
and the secret-scrubbing rule for ``text_tail``/``thinking_tail``.
"""

from __future__ import annotations

import uuid

from circuitry.adapters.base import GenerateProgress
from circuitry.core.prompt import _LIVE_TAIL_CHARS, _LiveAttemptState
from circuitry.secrets import SecretValues


def _fake_secret() -> str:
    # A random suffix, never a recognisable placeholder literal: this is
    # a resolved secret *value* standing in for whatever `env`/`keychain`/
    # `command` actually returned, not a credential of any kind.
    return "tok_" + uuid.uuid4().hex


def _snapshot(state: _LiveAttemptState, **overrides: object) -> dict:
    kwargs: dict = {
        "attempt": 0,
        "adapter": "pi",
        "model": "m",
        "streaming": True,
        "tokens_sent_estimate": 10,
        "distinguishes_phases": True,
        "secret_values": SecretValues(),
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


def test_text_tail_and_thinking_tail_absent_until_there_is_content() -> None:
    # #856: a key is absent when there is nothing to supply -- never
    # present as "" while the model is still only thinking, or hasn't
    # produced anything at all yet.
    state = _LiveAttemptState()
    snap = _snapshot(state)
    assert "text_tail" not in snap
    assert "thinking_tail" not in snap

    state.apply(
        GenerateProgress(
            delta_chars=3, delta_count=1, delta_text="hmm", kind="thinking"
        )
    )
    snap = _snapshot(state)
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


def test_a_configured_secret_never_appears_in_text_tail() -> None:
    secret = _fake_secret()
    secret_values = SecretValues()
    secret_values.values["key"] = secret
    secret_values._add(secret, "[secret:key]")

    state = _LiveAttemptState()
    state.apply(GenerateProgress(delta_chars=20, delta_count=1, delta_text="hello " + secret[:14]))
    state.apply(GenerateProgress(delta_chars=len(secret) - 14, delta_count=1, delta_text=secret[14:]))
    state.apply(GenerateProgress(delta_chars=4, delta_count=1, delta_text=" bye"))
    snap = _snapshot(
        state, distinguishes_phases=False, secret_values=secret_values
    )
    assert secret not in snap["text_tail"]
    assert "[secret:key]" in snap["text_tail"]


def test_a_secret_is_scrubbed_even_when_the_400_char_window_starts_inside_it() -> None:
    secret = _fake_secret()
    secret_values = SecretValues()
    secret_values.values["key"] = secret
    secret_values._add(secret, "[secret:key]")

    state = _LiveAttemptState()
    # Enough filler that the raw 400-char tail window, taken naively from
    # the unscrubbed buffer, would start partway through the secret.
    filler = "x" * (_LIVE_TAIL_CHARS - 10)
    state.apply(GenerateProgress(delta_chars=len(filler), delta_count=1, delta_text=filler))
    state.apply(GenerateProgress(delta_chars=len(secret), delta_count=1, delta_text=secret))
    state.apply(GenerateProgress(delta_chars=20, delta_count=1, delta_text="y" * 20))
    snap = _snapshot(state, distinguishes_phases=False, secret_values=secret_values)
    assert secret not in snap["text_tail"]
    # No fragment of the secret four characters or longer survives either
    # -- not just the whole value.
    for start in range(len(secret) - 3):
        assert secret[start : start + 4] not in snap["text_tail"]
