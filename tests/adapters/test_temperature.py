"""`deterministic: true` with models that refuse a temperature (#1019)."""

from __future__ import annotations

from typing import Any

import pytest

from circuitry.adapters._temperature import without_refused_temperature
from circuitry.adapters.base import GenerateOptions

ACCEPTED: list[tuple[str, dict[str, Any]]] = [
    ("claude-opus-4-6", {}),
    ("claude-sonnet-4-6", {}),
    ("claude-opus-4-5-20251101", {}),
    ("claude-haiku-4-5-20251001", {}),
    ("claude-opus-4-20250514", {}),
    ("claude-3-5-sonnet-20241022", {}),
    ("anthropic/claude-3.5-sonnet", {}),
    ("claude-opus-4-6", {"thinking": {"type": "disabled"}}),
    ("gpt-4.1", {}),
    ("gpt-4o-mini", {}),
    ("gpt-35-turbo", {}),
    ("ft:gpt-4o-mini-2024-07-18:acme::A1", {}),
    ("gpt-5.1", {}),
    ("gpt-5.4-mini", {}),
    ("gpt-6-luna", {"reasoning_effort": "none"}),
    ("openai/gpt-6-luna", {"reasoning": {"effort": "none"}}),
    # Other people's models, some with a name like OpenAI's.
    ("openai/gpt-oss-120b", {}),
    ("EleutherAI/gpt-neox-20b", {}),
    ("llama3.1:8b", {}),
    ("glm-4.6", {}),
]

REFUSED: list[tuple[str, dict[str, Any]]] = [
    ("claude-sonnet-5", {}),
    ("claude-opus-4-7", {}),
    ("claude-fable-5-2", {}),
    ("claude-mythos-preview", {}),
    ("claude-next-7", {}),
    ("anthropic/claude-opus-4.8:beta", {}),
    ("~anthropic/claude-sonnet-latest", {}),
    ("claude-opus-4-6", {"thinking": {"type": "enabled", "budget_tokens": 1024}}),
    ("claude-opus-4-6", {"top_p": 0.9}),
    ("gpt-6-luna", {}),
    ("gpt-6-luna", {"reasoning_effort": "low"}),
    ("openai/gpt-6-luna", {}),
    ("~openai/gpt-luna-latest", {}),
    ("~openai/gpt-latest", {}),
    ("chat-latest", {}),
    ("gpt-6.3-astra", {}),
    ("gpt-5", {}),
    ("gpt-5.5", {}),
    ("gpt-5.4", {"reasoning_effort": "high"}),
    ("gpt-7", {}),
]


def _options(params: dict[str, Any], *, from_deterministic: bool = True) -> GenerateOptions:
    return GenerateOptions(
        temperature=0.0,
        params=params,
        deterministic=True,
        temperature_is_from_deterministic=from_deterministic,
    )


@pytest.mark.parametrize(("model", "params"), ACCEPTED)
def test_a_model_that_takes_a_temperature_gets_it(model: str, params: dict[str, Any]) -> None:
    options = _options(params)
    assert without_refused_temperature("a", model, options) == (options, ())


@pytest.mark.parametrize(("model", "params"), REFUSED)
def test_a_model_that_refuses_one_gets_none_and_a_warning(
    model: str, params: dict[str, Any]
) -> None:
    options, warnings = without_refused_temperature("a", model, _options(params))
    assert options.temperature is None
    assert options.deterministic  # the seed is still sent where there is one
    assert len(warnings) == 1
    assert repr(model) in warnings[0]


@pytest.mark.parametrize(("model", "params"), REFUSED)
def test_a_temperature_the_document_sets_is_sent(model: str, params: dict[str, Any]) -> None:
    options = _options(params, from_deterministic=False)
    assert without_refused_temperature("a", model, options) == (options, ())
