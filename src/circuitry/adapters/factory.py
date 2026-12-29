from __future__ import annotations

import inspect
import logging
import os
import re
from collections.abc import Callable
from typing import Any

from ..agent_cli import DEFAULT_UNSET_ENV
from ..reply_limit import SetTimeout, adapter_timeout_setting
from .ai21 import AI21Adapter
from .anthropic import AnthropicAdapter
from .azure_openai import AzureOpenAIAdapter
from .base import Adapter
from .claude_code import ClaudeCodeAdapter
from .cloudflare_workers_ai import CloudflareWorkersAIAdapter
from .cohere import CohereAdapter
from .cyberdiner import CyberdinerAdapter
from .databricks import DatabricksAdapter
from .deepseek import DeepSeekAdapter
from .fireworks import FireworksAdapter
from .gemini import GeminiAdapter
from .groq import GroqAdapter
from .huggingface_inference import HuggingFaceInferenceAdapter
from .litellm import LiteLLMAdapter
from .llamacpp import LlamaCppAdapter
from .lmstudio import LMStudioAdapter
from .mistral import MistralAdapter
from .nvidia_nim import NvidiaNimAdapter
from .ollama import OllamaAdapter
from .openai import OpenAIAdapter
from .openrouter import OpenRouterAdapter
from .perplexity import PerplexityAdapter
from .pi import PiAdapter
from .qwen_dashscope import QwenDashScopeAdapter
from .replicate import ReplicateAdapter
from .scripted import ScriptedAdapter
from .tgi import TgiAdapter
from .together import TogetherAdapter
from .vllm import VllmAdapter
from .watsonx import WatsonXAdapter
from .xai import XaiAdapter

#: A builder takes the per-adapter config dict and the name the built
#: instance should report (its own registry name, or an alias's).
AdapterBuilder = Callable[..., Adapter]


def _stream_flag(cfg: dict[str, Any], adapter_name: str) -> bool:
    """``runtime.adapters.<adapter_name>.stream``, defaulting to ``True``.

    Only ``ollama``, ``anthropic``, ``openai``, the OpenAI-compatible
    family, ``pi`` and ``claude_code`` read this; every other adapter
    never streams and ignores it.
    """
    raw = cfg.get("stream", True)
    if not isinstance(raw, bool):
        raise ValueError(
            f"runtime.adapters.{adapter_name}.stream must be a boolean, got {raw!r}"
        )
    return raw


def _build_ollama(cfg: dict[str, Any], name: str = "ollama") -> Adapter:
    return OllamaAdapter(
        name=name,
        base_url=cfg.get("base_url") or "http://localhost:11434",
        streams=_stream_flag(cfg, name),
    )


def _build_openai(cfg: dict[str, Any], name: str = "openai") -> Adapter:
    return OpenAIAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.openai.com/v1",
        default_model=cfg.get("default_model") or OpenAIAdapter.default_model,
        api_key_env=resolve_api_key_env(
            cfg, default="OPENAI_API_KEY", adapter_name=name, allow_empty=False
        ),
        streams=_stream_flag(cfg, name),
    )


def _build_anthropic(cfg: dict[str, Any], name: str = "anthropic") -> Adapter:
    return AnthropicAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.anthropic.com",
        default_model=cfg.get("default_model") or AnthropicAdapter.default_model,
        max_tokens=int(cfg.get("max_tokens") or AnthropicAdapter.max_tokens),
        api_key_env=resolve_api_key_env(
            cfg, default="ANTHROPIC_API_KEY", adapter_name=name, allow_empty=False
        ),
        streams=_stream_flag(cfg, name),
    )


def _litellm_timeout_raw(cfg: dict[str, Any], *, adapter_name: str = "litellm") -> Any:
    """``cfg["timeout_seconds"]``, falling back to the deprecated ``timeout``
    alias (warns once per call site) so an existing config keeps working.
    Shared between :func:`_build_litellm` and
    :func:`configured_timeout_seconds` — a per-attempt dispatch
    (``core.prompt._attempt_timeout_seconds``) and the run default
    (``cli.runtime_shim``) both need the same alias resolved, not just the
    adapter instance's own default. ``adapter_name`` names whichever block
    *cfg* came from — an alias of litellm names its own block, not litellm's.
    """
    raw = cfg.get("timeout_seconds")
    if raw is None and cfg.get("timeout") is not None:
        raw = cfg.get("timeout")
        logging.getLogger(__name__).warning(
            "runtime.adapters.%s.timeout is deprecated; use "
            "runtime.adapters.%s.timeout_seconds instead.",
            adapter_name,
            adapter_name,
        )
    return raw


def _build_litellm(cfg: dict[str, Any], name: str = "litellm") -> Adapter:
    timeout_raw = _litellm_timeout_raw(cfg, adapter_name=name)
    return LiteLLMAdapter(
        name=name,
        default_model=cfg.get("default_model") or LiteLLMAdapter.default_model,
        api_base=cfg.get("api_base") or "",
        timeout=int(timeout_raw) if timeout_raw else None,
    )


def configured_timeout_seconds(
    adapter_name: str, runtime: dict[str, Any] | None
) -> SetTimeout | None:
    """``runtime.adapters.<adapter_name>.timeout_seconds`` for one adapter,
    or ``None`` when nothing usable is configured.

    Normalises ``adapter_name`` the same way :func:`build_adapter` does
    (``.strip().lower()``) so a ``provider: Ollama`` in an orchestration
    still finds a ``runtime.adapters.ollama`` block written in the
    conventional lower-case. Falls back to litellm's deprecated ``timeout``
    alias via :func:`_litellm_timeout_raw`. ``0`` or a negative value counts
    as unset, not "no limit" — callers (the per-attempt dispatch timeout,
    the run default) treat ``None`` as "use the next fallback in the
    precedence chain", and a stray ``0`` must fall through the same way
    rather than being read as unlimited.
    """
    name = (adapter_name or "").strip().lower()
    adapters_cfg = (runtime or {}).get("adapters") or {}
    cfg = adapters_cfg.get(name) or {}
    raw = cfg.get("timeout_seconds")
    target = cfg.get("adapter")
    effective_name = target.strip().lower() if isinstance(target, str) else name
    if raw is None and effective_name == "litellm":
        raw = _litellm_timeout_raw(cfg, adapter_name=name)
    if raw is None:
        return None
    try:
        value = int(raw)
    except (TypeError, ValueError):
        return None
    return SetTimeout(value, adapter_timeout_setting(name)) if value > 0 else None


def _build_gemini(cfg: dict[str, Any], name: str = "gemini") -> Adapter:
    return GeminiAdapter(
        name=name,
        base_url=cfg.get("base_url")
        or "https://generativelanguage.googleapis.com/v1beta/openai",
        default_model=cfg.get("default_model") or GeminiAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="GOOGLE_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


# OpenAI-compatible adapters share the same shape: per-provider defaults
# baked into the dataclass, runtime config can override base_url and
# default_model. Network transport is in adapters/_openai_compat.py.
def _build_groq(cfg: dict[str, Any], name: str = "groq") -> Adapter:
    return GroqAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.groq.com/openai/v1",
        default_model=cfg.get("default_model") or GroqAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="GROQ_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_openrouter(cfg: dict[str, Any], name: str = "openrouter") -> Adapter:
    return OpenRouterAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://openrouter.ai/api/v1",
        default_model=cfg.get("default_model") or OpenRouterAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="OPENROUTER_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_perplexity(cfg: dict[str, Any], name: str = "perplexity") -> Adapter:
    return PerplexityAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.perplexity.ai",
        default_model=cfg.get("default_model") or PerplexityAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="PERPLEXITY_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_xai(cfg: dict[str, Any], name: str = "xai") -> Adapter:
    return XaiAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.x.ai/v1",
        default_model=cfg.get("default_model") or XaiAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="XAI_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_deepseek(cfg: dict[str, Any], name: str = "deepseek") -> Adapter:
    return DeepSeekAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.deepseek.com/v1",
        default_model=cfg.get("default_model") or DeepSeekAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="DEEPSEEK_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_together(cfg: dict[str, Any], name: str = "together") -> Adapter:
    return TogetherAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.together.xyz/v1",
        default_model=cfg.get("default_model") or TogetherAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="TOGETHER_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_fireworks(cfg: dict[str, Any], name: str = "fireworks") -> Adapter:
    return FireworksAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.fireworks.ai/inference/v1",
        default_model=cfg.get("default_model") or FireworksAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="FIREWORKS_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_nvidia_nim(cfg: dict[str, Any], name: str = "nvidia-nim") -> Adapter:
    return NvidiaNimAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://integrate.api.nvidia.com/v1",
        default_model=cfg.get("default_model") or NvidiaNimAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="NIM_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_vllm(cfg: dict[str, Any], name: str = "vllm") -> Adapter:
    return VllmAdapter(
        name=name,
        base_url=cfg.get("base_url") or "http://localhost:8000/v1",
        default_model=cfg.get("default_model") or "",
        api_key_env=resolve_api_key_env(cfg, default="", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_llamacpp(cfg: dict[str, Any], name: str = "llamacpp") -> Adapter:
    return LlamaCppAdapter(
        name=name,
        base_url=cfg.get("base_url") or LlamaCppAdapter.base_url,
        finds_server=not cfg.get("base_url"),
        default_model=cfg.get("default_model") or "",
        api_key_env=resolve_api_key_env(cfg, default="", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_lmstudio(cfg: dict[str, Any], name: str = "lmstudio") -> Adapter:
    return LMStudioAdapter(
        name=name,
        base_url=cfg.get("base_url") or "http://localhost:1234/v1",
        default_model=cfg.get("default_model") or "",
        api_key_env=resolve_api_key_env(cfg, default="", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_mistral(cfg: dict[str, Any], name: str = "mistral") -> Adapter:
    return MistralAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.mistral.ai/v1",
        default_model=cfg.get("default_model") or MistralAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="MISTRAL_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_ai21(cfg: dict[str, Any], name: str = "ai21") -> Adapter:
    return AI21Adapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.ai21.com/studio/v1",
        default_model=cfg.get("default_model") or AI21Adapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="AI21_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_huggingface_inference(
    cfg: dict[str, Any], name: str = "huggingface-inference"
) -> Adapter:
    return HuggingFaceInferenceAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://router.huggingface.co/v1",
        default_model=cfg.get("default_model") or HuggingFaceInferenceAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="HF_TOKEN", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_tgi(cfg: dict[str, Any], name: str = "tgi") -> Adapter:
    return TgiAdapter(
        name=name,
        base_url=cfg.get("base_url") or "http://localhost:3000/v1",
        default_model=cfg.get("default_model") or "",
        api_key_env=resolve_api_key_env(cfg, default="", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_cyberdiner(cfg: dict[str, Any], name: str = "cyberdiner") -> Adapter:
    raw_valid_tiers = cfg.get("valid_tiers") or ()
    if isinstance(raw_valid_tiers, str):
        raw_valid_tiers = (raw_valid_tiers,)
    return CyberdinerAdapter(
        name=name,
        expo_url=cfg.get("expo_url") or "",
        token=cfg.get("token") or "",
        default_tier=cfg.get("default_tier") or "cheap",
        valid_tiers=tuple(
            str(tier).strip() for tier in raw_valid_tiers if str(tier).strip()
        ),
        poll_interval_ms=int(cfg.get("poll_interval_ms") or 500),
        timeout_seconds=int(cfg.get("timeout_seconds") or 30),
        max_in_flight=int(cfg.get("max_in_flight") or 0),
    )


def _build_databricks(cfg: dict[str, Any], name: str = "databricks") -> Adapter:
    return DatabricksAdapter(
        name=name,
        base_url=cfg.get("base_url") or "",
        default_model=cfg.get("default_model") or DatabricksAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="DATABRICKS_TOKEN", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_qwen_dashscope(cfg: dict[str, Any], name: str = "qwen-dashscope") -> Adapter:
    return QwenDashScopeAdapter(
        name=name,
        base_url=cfg.get("base_url")
        or "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        default_model=cfg.get("default_model") or QwenDashScopeAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="DASHSCOPE_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_cohere(cfg: dict[str, Any], name: str = "cohere") -> Adapter:
    return CohereAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.cohere.com",
        default_model=cfg.get("default_model") or CohereAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="COHERE_API_KEY", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_cloudflare_workers_ai(
    cfg: dict[str, Any], name: str = "cloudflare-workers-ai"
) -> Adapter:
    return CloudflareWorkersAIAdapter(
        name=name,
        base_url=cfg.get("base_url") or "",
        account_id=cfg.get("account_id") or "",
        default_model=cfg.get("default_model") or CloudflareWorkersAIAdapter.default_model,
        api_key_env=resolve_api_key_env(cfg, default="CF_API_TOKEN", adapter_name=name),
        streams=_stream_flag(cfg, name),
    )


def _build_azure_openai(cfg: dict[str, Any], name: str = "azure-openai") -> Adapter:
    return AzureOpenAIAdapter(
        name=name,
        endpoint=cfg.get("endpoint") or cfg.get("base_url") or "",
        api_version=cfg.get("api_version") or "2024-10-21",
        default_model=cfg.get("default_model") or "",
        api_key_env=resolve_api_key_env(
            cfg, default="AZURE_OPENAI_API_KEY", adapter_name=name, allow_empty=False
        ),
        streams=_stream_flag(cfg, name),
    )


def _build_replicate(cfg: dict[str, Any], name: str = "replicate") -> Adapter:
    return ReplicateAdapter(
        name=name,
        base_url=cfg.get("base_url") or "https://api.replicate.com/v1",
        default_model=cfg.get("default_model") or ReplicateAdapter.default_model,
        api_key_env=resolve_api_key_env(
            cfg, default="REPLICATE_API_TOKEN", adapter_name=name, allow_empty=False
        ),
    )


def _build_watsonx(cfg: dict[str, Any], name: str = "watsonx") -> Adapter:
    return WatsonXAdapter(
        name=name,
        base_url=cfg.get("base_url") or "",
        default_model=cfg.get("default_model") or WatsonXAdapter.default_model,
        api_version=cfg.get("api_version") or "2024-03-14",
        api_key_env=resolve_api_key_env(
            cfg, default="WATSONX_API_KEY", adapter_name=name, allow_empty=False
        ),
    )


def _string_list(
    cfg: dict[str, Any], key: str, *, adapter_name: str, default: tuple[str, ...] = ()
) -> tuple[str, ...]:
    """``cfg[key]`` as a tuple of strings, ``default`` when absent; an empty
    list is kept as empty."""
    raw = cfg.get(key)
    if raw is None:
        return default
    if not isinstance(raw, list) or not all(isinstance(item, str) for item in raw):
        raise ValueError(
            f"runtime.adapters.{adapter_name}.{key} must be a list of strings, got {raw!r}"
        )
    return tuple(raw)


#: What a variable name in ``env`` (or ``api_key_env``) must look like.
_ENV_NAME_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def resolve_api_key_env(
    cfg: dict[str, Any],
    *,
    default: str,
    adapter_name: str,
    allow_empty: bool = True,
) -> str:
    """``cfg["api_key_env"]`` when present, else *default* -- the name of the
    environment variable an adapter reads its credential from.

    An empty string is a valid, explicit override (self-hosted endpoints
    that take no key at all); only a present, non-empty value must match
    an environment-variable name. ``allow_empty=False`` (``openai``,
    ``anthropic``, ``replicate``, ``watsonx``, ``azure-openai``) rejects
    ``""`` the same way any other invalid name is rejected: those adapters
    always send a credential, so there is no endpoint for an explicit
    "no key" to describe. Only config ever reaches here:
    ``runtime.adapters.<name>.api_key_env`` from an orchestration document
    is stripped before merge (see ``cli.effective_settings``), on the
    security grounds in ``docs/threat-model.md`` -- a document that could
    choose the variable could point an adapter's Bearer header at any
    secret in the host's environment, not just that provider's own key.
    """
    if "api_key_env" not in cfg:
        return default
    raw = cfg["api_key_env"]
    valid = isinstance(raw, str) and (raw == "" or _ENV_NAME_RE.fullmatch(raw))
    if raw == "" and not allow_empty:
        valid = False
    if not valid:
        raise ValueError(
            f"runtime.adapters.{adapter_name}.api_key_env must be an environment "
            f"variable name, got {raw!r}"
        )
    return raw


def _env_pairs(cfg: dict[str, Any], *, adapter_name: str) -> tuple[tuple[str, str], ...]:
    """``cfg["env"]`` as ``(name, value)`` pairs for a CLI child; empty when absent.

    A leading ``~/`` in a value becomes the home directory, nothing else is
    expanded. An error names the variable, never its value: ``env`` can hold
    anything the CLI reads.
    """
    raw = cfg.get("env")
    if raw is None:
        return ()
    if not isinstance(raw, dict):
        raise ValueError(
            f"runtime.adapters.{adapter_name}.env must be a mapping of variable names "
            f"to strings, got {type(raw).__name__}"
        )
    pairs: list[tuple[str, str]] = []
    for key, value in raw.items():
        if not isinstance(key, str) or not _ENV_NAME_RE.fullmatch(key):
            raise ValueError(
                f"runtime.adapters.{adapter_name}.env has an invalid variable name "
                f"{key!r}: a name matches [A-Za-z_][A-Za-z0-9_]*"
            )
        if not isinstance(value, str):
            raise ValueError(
                f"runtime.adapters.{adapter_name}.env.{key} must be a string, "
                f"got {type(value).__name__}"
            )
        pairs.append((key, os.path.expanduser(value) if value.startswith("~/") else value))
    return tuple(pairs)


def _build_pi(cfg: dict[str, Any], name: str = "pi") -> Adapter:
    return PiAdapter(
        name=name,
        binary=cfg.get("binary") or "pi",
        default_model=cfg.get("default_model") or "",
        thinking=cfg.get("thinking") or "",
        streams=_stream_flag(cfg, name),
        unset_env=_string_list(cfg, "unset_env", adapter_name=name, default=DEFAULT_UNSET_ENV),
        extra_args=_string_list(cfg, "extra_args", adapter_name=name),
        env=_env_pairs(cfg, adapter_name=name),
    )


def _build_claude_code(cfg: dict[str, Any], name: str = "claude_code") -> Adapter:
    return ClaudeCodeAdapter(
        name=name,
        binary=cfg.get("binary") or "claude",
        default_model=cfg.get("default_model") or "",
        streams=_stream_flag(cfg, name),
        unset_env=_string_list(cfg, "unset_env", adapter_name=name, default=DEFAULT_UNSET_ENV),
        extra_args=_string_list(cfg, "extra_args", adapter_name=name),
        env=_env_pairs(cfg, adapter_name=name),
    )


def _build_scripted(cfg: dict[str, Any], name: str = "scripted") -> Adapter:
    return ScriptedAdapter(
        name=name,
        replies_file=cfg.get("replies_file") or "scripted-replies.yaml",
    )


def _build_host_claude(cfg: dict[str, Any], name: str = "host_claude") -> Adapter:
    raise RuntimeError(
        "host_claude cannot be built from config; it requires a "
        "request_handler injected at runtime via RunRequest.adapter "
        "(see circuitry-mcp). Run `circuitry-mcp` (or `cof mcp`) and "
        "drive the orchestration via the MCP tool loop, or supply "
        "RunRequest(adapter=HostClaudeAdapter(request_handler=...)) "
        "from a programmatic caller."
    )


ADAPTER_REGISTRY: dict[str, AdapterBuilder] = {
    "ollama": _build_ollama,
    "openai": _build_openai,
    "anthropic": _build_anthropic,
    "litellm": _build_litellm,
    "host_claude": _build_host_claude,
    "gemini": _build_gemini,
    # OpenAI-compatible providers (shared transport via _openai_compat).
    "groq": _build_groq,
    "openrouter": _build_openrouter,
    "perplexity": _build_perplexity,
    "xai": _build_xai,
    "deepseek": _build_deepseek,
    "together": _build_together,
    "fireworks": _build_fireworks,
    "nvidia-nim": _build_nvidia_nim,
    "vllm": _build_vllm,
    "llamacpp": _build_llamacpp,
    "lmstudio": _build_lmstudio,
    "mistral": _build_mistral,
    "ai21": _build_ai21,
    "huggingface-inference": _build_huggingface_inference,
    "tgi": _build_tgi,
    "cyberdiner": _build_cyberdiner,
    "databricks": _build_databricks,
    "qwen-dashscope": _build_qwen_dashscope,
    "cohere": _build_cohere,
    "cloudflare-workers-ai": _build_cloudflare_workers_ai,
    "azure-openai": _build_azure_openai,
    "replicate": _build_replicate,
    "watsonx": _build_watsonx,
    # Coding-agent CLIs, called through their own login (agent_cli).
    "pi": _build_pi,
    "claude_code": _build_claude_code,
    "scripted": _build_scripted,
}


def _supported_names() -> tuple[str, ...]:
    return tuple(sorted(ADAPTER_REGISTRY.keys()))


def alias_names(runtime: dict[str, Any] | None) -> tuple[str, ...]:
    """Every ``runtime.adapters`` entry that sets ``adapter``, whether or not it is
    a valid alias (building it reports what is wrong)."""
    adapters_cfg = (runtime or {}).get("adapters") or {}
    return tuple(
        name
        for name, cfg in adapters_cfg.items()
        if isinstance(name, str) and isinstance(cfg, dict) and "adapter" in cfg
    )


def is_known_adapter(adapter_name: str, runtime: dict[str, Any] | None) -> bool:
    """Whether ``adapter_name`` is a compiled-in adapter or an alias that builds."""
    name = (adapter_name or "").strip().lower()
    if name in ADAPTER_REGISTRY:
        return True
    if name not in alias_names(runtime):
        return False
    try:
        build_adapter(adapter_name=name, runtime=runtime or {})
    except ValueError:
        return False
    return True


def alias_config_errors(runtime: dict[str, Any] | None) -> list[str]:
    """Why each alias in *runtime* does not build, in name order; ``[]`` when
    all do. Every alias in the merged runtime is checked up front here,
    whether or not any effect actually selects it."""
    errors: list[str] = []
    for name in sorted(alias_names(runtime)):
        try:
            build_adapter(adapter_name=name, runtime=runtime or {})
        except ValueError as exc:
            errors.append(str(exc))
    return errors


#: Adapters that always send a credential -- unlike the OpenAI-compatible
#: self-hosted family, there is no endpoint of theirs an explicit ``""``
#: ("no key") could describe, so :func:`adapter_api_key_env_errors` rejects
#: it for them the same way their own builder does (``allow_empty=False``
#: at each of their call sites in this module).
_ALWAYS_KEYED_ADAPTERS = frozenset(
    {"openai", "anthropic", "replicate", "watsonx", "azure-openai"}
)


def adapter_api_key_env_errors(runtime: dict[str, Any] | None) -> list[str]:
    """Why each ``runtime.adapters.<name>.api_key_env`` is invalid, in name
    order; ``[]`` when every one present is a valid environment-variable
    name (or, for an adapter that doesn't always need one, ``""``, an
    explicit "no key"). Checked for every adapter entry -- built-in or
    alias -- whether or not any effect selects it, the same way
    :func:`alias_config_errors` checks every alias target.

    An alias's own entry is checked against its *target*'s rule (an alias
    of ``openai`` rejects ``""`` exactly as ``openai`` itself does), not
    its own name's -- the same substitution :func:`_build_alias` makes
    when it calls the target's builder with the alias's settings.
    """
    adapters_cfg = (runtime or {}).get("adapters") or {}
    errors: list[str] = []
    for name in sorted(adapters_cfg):
        cfg = adapters_cfg[name]
        if not isinstance(cfg, dict) or "api_key_env" not in cfg:
            continue
        raw_target = cfg.get("adapter")
        target = raw_target.strip().lower() if isinstance(raw_target, str) else name
        try:
            resolve_api_key_env(
                cfg,
                default="",
                adapter_name=name,
                allow_empty=target not in _ALWAYS_KEYED_ADAPTERS,
            )
        except ValueError as exc:
            errors.append(str(exc))
    return errors


def _build_alias(name: str, cfg: dict[str, Any], adapters_cfg: dict[str, Any]) -> Adapter:
    """The target adapter built from the alias's own settings, under the
    alias's name.

    The target's own ``runtime.adapters`` entry is not consulted: an alias
    starts from nothing, so it never touches the target's config or another
    alias's.
    """
    if name in ADAPTER_REGISTRY:
        raise ValueError(
            f"runtime.adapters.{name}.adapter is set, but {name!r} is a built-in "
            "adapter; an alias needs a name of its own"
        )
    raw_target = cfg.get("adapter")
    target = raw_target.strip().lower() if isinstance(raw_target, str) else None
    if target not in ADAPTER_REGISTRY:
        target_entry = adapters_cfg.get(target) if target is not None else None
        itself_alias = isinstance(target_entry, dict) and "adapter" in target_entry
        raise ValueError(
            f"runtime.adapters.{name}.adapter must name a built-in adapter, got {raw_target!r}"
            + (", which is itself an alias" if itself_alias else "")
        )
    if target == "host_claude":
        raise ValueError(
            f"runtime.adapters.{name}.adapter cannot be 'host_claude': it is "
            "supplied at run time by circuitry-mcp, never built from config"
        )
    settings = {key: value for key, value in cfg.items() if key != "adapter"}
    builder = ADAPTER_REGISTRY[target]
    if "name" not in inspect.signature(builder).parameters:
        raise ValueError(
            f"runtime.adapters.{name}.adapter targets {target!r}, which cannot be aliased"
        )
    try:
        return builder(settings, name=name)
    except (ValueError, TypeError) as exc:
        message = str(exc)
        prefix = f"runtime.adapters.{name}"
        # The CLI builders' own env/unset_env/extra_args errors already
        # name the alias's block (they take adapter_name=name); only a
        # builder's unlabelled error (e.g. int()'s own message) needs it
        # added.
        raise ValueError(message if message.startswith(prefix) else f"{prefix}: {message}") from exc


def build_adapter(*, adapter_name: str, runtime: dict[str, Any]) -> Adapter:
    """
    Build an adapter instance from configuration.

    Adapters register themselves in ADAPTER_REGISTRY: a dict from canonical
    lower-case name to a builder callable that takes the per-adapter config
    dict (read from runtime.adapters.<adapter_name>) and the name the built
    instance should report, and returns an Adapter.

    A ``runtime.adapters.<name>`` entry that sets ``adapter`` is an alias of
    any built-in adapter except host_claude: see :func:`_build_alias`.

    host_claude is a registered name but its builder raises RuntimeError —
    it can only be supplied via RunRequest.adapter at runtime.
    """
    adapter_name = (adapter_name or "").strip().lower()
    adapters_cfg = (runtime or {}).get("adapters") or {}
    cfg = adapters_cfg.get(adapter_name) or {}

    if isinstance(cfg, dict) and "adapter" in cfg:
        return _build_alias(adapter_name, cfg, adapters_cfg)

    builder = ADAPTER_REGISTRY.get(adapter_name)
    if builder is None:
        supported = ", ".join(_supported_names())
        raise ValueError(
            f"Unknown adapter: {adapter_name!r}. Supported adapters: {supported}. "
            "Check runtime.adapters.<adapter_name> and default_adapter/adapter resolution."
        )

    return builder(cfg)
