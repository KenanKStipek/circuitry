"""Which models refuse a temperature, and leaving out the one nobody asked for.

``deterministic: true`` adds temperature 0, and a model that takes no
temperature answers the whole request with a 400. That added temperature is
left out for such a model, with a warning; one the document sets is sent, and
the provider's refusal is shown.

The rules name the older models that accept one, so a new model is treated
like the current ones. They go by the model's name, whichever adapter sends
it. electricity's counterpart is ``electricity-adapters/src/temperature.rs``.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import replace
from typing import Any

from .base import GenerateOptions

#: The last Claude version that accepts a temperature.
_LAST_CLAUDE_WITH_TEMPERATURE = (4, 6)

#: OpenAI models that accept a temperature at any reasoning effort.
_GPT_WITH_TEMPERATURE = ("gpt-3", "gpt-4", "gpt-oss")

#: OpenAI models whose reasoning effort is ``none`` unless the request sets
#: one. Every newer model reasons unless told not to.
_GPT_NOT_REASONING_BY_DEFAULT = ("gpt-5.1", "gpt-5.2", "gpt-5.4")


def _claude_version(name: str) -> tuple[int, int] | None:
    """``(4, 6)`` for ``claude-opus-4-6``, ``claude-opus-4.6`` and
    ``claude-opus-4-6-20260101``; ``None`` for a name without a version."""
    numbers = [
        int(part)
        for part in name.replace(".", "-").split("-")
        if part.isascii() and part.isdigit() and len(part) <= 2
    ]
    if not numbers:
        return None
    return numbers[0], numbers[1] if len(numbers) > 1 else 0


def _reasoning_effort(params: Mapping[str, Any]) -> Any:
    """The request's own effort: ``reasoning_effort``, or OpenRouter's
    ``reasoning: {effort: ...}``."""
    effort = params.get("reasoning_effort")
    if effort is None:
        reasoning = params.get("reasoning")
        effort = reasoning.get("effort") if isinstance(reasoning, Mapping) else None
    return effort


def temperature_refusal(model: str, params: Mapping[str, Any]) -> str | None:
    """Why *model* refuses a temperature in a request with *params*, as the
    end of a sentence (``"takes none"``); ``None`` when it accepts one."""
    # `openai/gpt-6-luna`, `~openai/gpt-luna-latest`, `anthropic/claude-opus-4.8:beta`
    name = model.strip().lower().rsplit("/", 1)[-1].removeprefix("ft:").split(":", 1)[0]
    if name.startswith("claude-"):
        version = _claude_version(name)
        if version is None or version > _LAST_CLAUDE_WITH_TEMPERATURE:
            return "takes none"
        thinking = params.get("thinking")
        if isinstance(thinking, Mapping) and thinking.get("type") != "disabled":
            return "takes none while it thinks"
        if params.get("top_p") is not None:
            return "takes none beside top_p"
        return None
    # OpenAI's rolling name for ChatGPT's current model.
    if name == "chat-latest":
        return "takes none"
    if name.startswith("gpt-") and not name.startswith(_GPT_WITH_TEMPERATURE):
        # `gpt-luna-latest` is a current model; `gpt-neox-20b` isn't OpenAI's.
        if not (name[4:5].isascii() and name[4:5].isdigit()) and not name.endswith("-latest"):
            return None
        effort = _reasoning_effort(params)
        if effort is None and name.startswith(_GPT_NOT_REASONING_BY_DEFAULT):
            return None
        return None if effort == "none" else "takes none while it reasons"
    return None


def without_refused_temperature(
    adapter_name: str, model: str, options: GenerateOptions
) -> tuple[GenerateOptions, tuple[str, ...]]:
    """*options* without the temperature ``deterministic`` added, when *model*
    refuses one, and the warning that says so; else *options* as they are."""
    if options.temperature is None or not options.temperature_is_from_deterministic:
        return options, ()
    refusal = temperature_refusal(model, options.params)
    if refusal is None:
        return options, ()
    warning = (
        f"adapter '{adapter_name}' left out the temperature 0 that deterministic adds: "
        f"model {model!r} {refusal}, so its replies can differ"
    )
    return replace(options, temperature=None), (warning,)
