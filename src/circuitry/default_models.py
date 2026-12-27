"""The model each adapter uses when nobody chose one.

:data:`DEFAULT_MODELS` is the one list of these names: the adapters' own
``default_model`` reads it, and ``electricity/scripts/
generate_default_models.py`` copies it for electricity. Providers retire
models, so an entry changes when its provider says so.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any, NamedTuple

DEFAULT_MODELS: dict[str, str] = {
    "openai": "gpt-6-luna",
    "anthropic": "claude-sonnet-5-6",
    "litellm": "openai/gpt-6-luna",
    "gemini": "gemini-3.5-flash-lite",
    "groq": "openai/gpt-oss-120b",
    # An alias OpenRouter keeps current; the `~` is part of its name.
    "openrouter": "~openai/gpt-luna-latest",
    "perplexity": "perplexity/sonar",
    "xai": "grok-4.3",
    "deepseek": "deepseek-flash",
    "together": "zai-org/GLM-5.3-Flash",
    "fireworks": "accounts/fireworks/models/glm-5p3-flash",
    "nvidia-nim": "qwen/qwen4-35b-a3b",
    "mistral": "mistral-large-latest",
    "ai21": "jamba-large",
    "huggingface-inference": "meta-llama/Llama-3.3-70B-Instruct",
    "databricks": "databricks-gpt-oss-120b",
    "qwen-dashscope": "qwen3.7-plus",
    "cohere": "command-a-03-2025",
    "cloudflare-workers-ai": "@cf/meta/llama-3.3-70b-instruct-fp8-fast",
    "replicate": "meta/meta-llama-3-70b-instruct",
    "watsonx": "meta-llama/llama-3-3-70b-instruct",
}

#: Adapters that pick a model when they are given none: the coding-agent CLIs,
#: ``cyberdiner`` its ``default_tier``, and ``host_claude`` the host's own model.
CHOOSES_ITS_OWN_MODEL: frozenset[str] = frozenset(
    {"claude_code", "cyberdiner", "host_claude", "pi"}
)

#: ``runtime_config`` key holding the run's global default model
#: (``SANE_DEFAULTS``) when that is all that is left because nobody chose one;
#: absent otherwise. Underscore-prefixed like ``_allowlists``: set by the run.
UNCHOSEN_MODEL_KEY = "_unchosen_model"

#: ``runtime_config`` key, ``True`` when :data:`UNCHOSEN_MODEL_KEY` holds the
#: config's own ``default_model``: nobody chose a model for the chat that answers
#: the prompts, but a step that names another adapter still gets the config's.
CONFIG_DEFAULT_MODEL_KEY = "_config_default_model"

#: ``runtime_config`` key, ``True`` inside a document whose ``use`` step a
#: profile gave a model: its prompts say ``meta.model_reason: profile``.
PROFILE_MODEL_KEY = "_profile_model"


class UnchosenModel(NamedTuple):
    """What a call to one adapter uses when nobody chose a model."""

    #: ``""`` when no model is sent.
    model: str
    #: ``effective_settings.sources["model"]``: ``config`` or ``default``.
    source: str
    #: Whether ``model`` is the adapter's entry in :data:`DEFAULT_MODELS`.
    built_in: bool = False


def unchosen_model(
    adapter_name: str, runtime: Mapping[str, Any] | None, global_default: str
) -> UnchosenModel:
    """The model for a call to *adapter_name* when nobody chose one.

    ``runtime.adapters.<name>.default_model``, else the adapter's built-in
    default (an alias has its target's), else none for an adapter that picks one
    itself, else *global_default*. That one comes first when it is the config's
    own (:data:`CONFIG_DEFAULT_MODEL_KEY`).
    """
    if (runtime or {}).get(CONFIG_DEFAULT_MODEL_KEY) is True:
        return UnchosenModel(global_default, "config")
    name = (adapter_name or "").strip().lower()
    adapters = (runtime or {}).get("adapters")
    entry = adapters.get(name) if isinstance(adapters, Mapping) else None
    entry = entry if isinstance(entry, Mapping) else {}
    configured = entry.get("default_model")
    if isinstance(configured, str) and configured:
        return UnchosenModel(configured, "config")
    target = entry.get("adapter")
    if isinstance(target, str):
        name = target.strip().lower()
    if name in DEFAULT_MODELS:
        return UnchosenModel(DEFAULT_MODELS[name], "default", built_in=True)
    if name in CHOOSES_ITS_OWN_MODEL:
        return UnchosenModel("", "default")
    return UnchosenModel(global_default, "config")


def model_argument(adapter: Any, model: str, runtime_config: Mapping[str, Any] | None) -> str:
    """*model*, the run's own, as ``adapter.generate`` gets it.

    ``""`` when it is the adapter's built-in default and nobody chose it: the
    adapter then fills in the same name, and knows where it came from when the
    provider doesn't have it.
    """
    global_default = (runtime_config or {}).get(UNCHOSEN_MODEL_KEY)
    if not isinstance(global_default, str):
        return model
    choice = unchosen_model(getattr(adapter, "name", ""), runtime_config, global_default)
    if choice.built_in and choice.model == model == getattr(adapter, "default_model", None):
        return ""
    return model


#: What a provider's 400 says when it doesn't know the model. A 404 says it by
#: itself.
_UNKNOWN_MODEL_PHRASES = (
    "model_not_found",
    "model_not_available",
    "model_not_supported",
    "model_decommissioned",
    "invalid_model",
    "model not exist",
    "model does not exist",
    "not a valid model",
)


def built_in_default(adapter: Any) -> str:
    """*adapter*'s ``default_model`` while it is the built-in one, else ``""``."""
    model: str = adapter.default_model
    return model if model == type(adapter).default_model else ""


def unknown_default_model_hint(
    adapter_name: str, *, asked_for: str, built_in: str, status: int | None, body: str
) -> str:
    """The sentence an error gets when the provider doesn't have the model and
    nobody asked for it: *asked_for* is empty and *built_in* was sent instead.
    ``""`` for any other failure."""
    if asked_for or not built_in:
        return ""
    unknown = status == 404 or (
        status == 400 and any(phrase in body.lower() for phrase in _UNKNOWN_MODEL_PHRASES)
    )
    if not unknown:
        return ""
    return (
        f"(nobody chose a model, so this is the built-in default of {adapter_name!r}: set one "
        f"with `model:` in the document or `runtime.adapters.{adapter_name}.default_model` in "
        "the config)"
    )
