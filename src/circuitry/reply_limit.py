"""How long a call to a model may take (#1164).

A limit that somebody set (a prompt's ``timeout_ms``,
``runtime.adapters.<name>.timeout_seconds``) is for the whole call. Without
one, a streamed reply goes on for as long as something comes, and only silence
ends it; a reply that isn't streamed gets a limit in all.

``electricity-adapters::reply_limit`` has the same numbers and the same words.
"""

from __future__ import annotations

import os
from dataclasses import dataclass
from typing import Any

#: Before the first byte of a streamed reply: a model on this computer may
#: have to be loaded first, and some think without a word.
FIRST_BYTE_SECONDS = 600.0
#: Between two bytes of a streamed reply. A comment or a ``ping`` counts.
SILENCE_SECONDS = 300.0
#: A reply that isn't streamed, in all.
WHOLE_REPLY_SECONDS = 600.0
#: Between two lines of ``pi`` or ``claude``, and for a whole reply of theirs that isn't
#: streamed. They print nothing while a model thinks without showing it, which can take
#: a quarter of an hour, and they look after the connection to its server themselves.
AGENT_CLI_SECONDS = 1800.0

#: For tests only: ``<first byte>,<silence>,<whole reply>`` in seconds.
_TEST_LIMITS_ENV = "CIRCUITRY_TEST_REPLY_LIMITS"


class SetTimeout(int):
    """The seconds of a limit that somebody set, and the name of the setting,
    for the error. An ``int`` to everything else, so that an adapter of any
    kind can take it as ``timeout_seconds``."""

    setting: str

    def __new__(cls, seconds: int, setting: str) -> SetTimeout:
        limit = super().__new__(cls, seconds)
        limit.setting = setting
        return limit


def adapter_timeout_setting(adapter_name: str) -> str:
    return f"`runtime.adapters.{adapter_name}.timeout_seconds`"


#: What an error calls the time limit of a prompt.
PROMPT_TIMEOUT_SETTING = "the prompt's `timeout_ms`"


def _duration(seconds: float) -> str:
    if seconds >= 120 and seconds % 60 == 0:
        return f"{int(seconds // 60)} minutes"
    return f"{seconds:g} second{'' if seconds == 1 else 's'}"


def _number(seconds: float) -> int | float:
    return int(seconds) if seconds == int(seconds) else seconds


@dataclass(frozen=True)
class ReplyLimit:
    """The limits of one call: ``whole`` seconds in all, or, without that,
    ``first_byte`` and ``silence``."""

    adapter: str
    whole: float | None = None
    first_byte: float = FIRST_BYTE_SECONDS
    silence: float = SILENCE_SECONDS
    is_set: bool = False
    setting: str | None = None

    def as_live(self) -> dict[str, Any]:
        """``meta.live.limit``: what a reader of the state is told."""
        if self.whole is None:
            return {"first_byte_s": _number(self.first_byte), "silence_s": _number(self.silence)}
        told: dict[str, Any] = {"whole_s": _number(self.whole)}
        if self.setting is not None:
            told["set_by"] = self.setting
        return told

    def whole_words(self) -> str:
        """What the error says when ``whole`` has passed."""
        assert self.whole is not None
        if not self.is_set:
            return (
                f"the reply wasn't complete after {_duration(self.whole)}, the limit for one "
                f"that isn't streamed. {self._set_another()}"
            )
        seconds = f"{self.whole:g} second{'' if self.whole == 1 else 's'}"
        if self.setting is None:
            return f"the call took longer than its limit of {seconds}."
        return f"the call took longer than the {seconds} of {self.setting}. Raise it to wait longer."

    def silence_words(self, *, before_first_byte: bool) -> str:
        """What the error says when nothing came for too long."""
        if before_first_byte:
            return f"nothing came for {_duration(self.first_byte)}. {self._set_another()}"
        return f"nothing more came for {_duration(self.silence)}. {self._set_another()}"

    def _set_another(self) -> str:
        return (
            f"To wait longer, set {adapter_timeout_setting(self.adapter)}: "
            "it limits the whole call instead."
        )


def _default_seconds(*, agent_cli: bool) -> tuple[float, float, float]:
    raw = os.environ.get(_TEST_LIMITS_ENV)
    if raw:
        first_byte, silence, whole = (float(part) for part in raw.split(","))
        return first_byte, silence, whole
    if agent_cli:
        return FIRST_BYTE_SECONDS, AGENT_CLI_SECONDS, AGENT_CLI_SECONDS
    return FIRST_BYTE_SECONDS, SILENCE_SECONDS, WHOLE_REPLY_SECONDS


def reply_limit(
    adapter: str, timeout_seconds: int | None, *, streamed: bool, agent_cli: bool = False
) -> ReplyLimit:
    """The limits of a call to *adapter*. *timeout_seconds* is what somebody
    set, ``None`` when nobody did. *agent_cli*: the adapter runs a coding agent's command."""
    if timeout_seconds is not None:
        return ReplyLimit(
            adapter,
            whole=int(timeout_seconds),
            is_set=True,
            setting=getattr(timeout_seconds, "setting", None),
        )
    first_byte, silence, whole = _default_seconds(agent_cli=agent_cli)
    if streamed:
        return ReplyLimit(adapter, first_byte=first_byte, silence=silence)
    return ReplyLimit(adapter, whole=whole)
