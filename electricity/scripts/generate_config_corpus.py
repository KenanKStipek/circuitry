#!/usr/bin/env python3
"""electricity-config's golden corpus (issue #431's Test strategy
section): ``resolve_config``'s defaults/deep-merge/env-overlay
port, every one of its own error texts, ``_merge_runtime``'s ceiling
re-intersection, and ``resolve_effective_settings``'s ``sources`` order
and warnings -- each generated from Circuitry's own real functions
(``circuitry.cli.config``, ``circuitry.cli.effective_settings``,
``circuitry.cli.complexity_config``, ``circuitry.core.store.
persistence``), narrowed to electricity's own explicit-path/
always-trusted shape (no global/project config discovery, no `cli`/
`profile`/`resume` precedence tier -- see `electricity-config`'s own
crate docs).

Every case's config file is written into a fresh temporary directory;
every text field is checked for -- and has -- that directory's own path
replaced with the literal ``<root>`` before being written out, so the
committed corpus carries no local path.

Must be run with Python 3.11 (`actions/setup-python`
3.11 in CI, same as every other generator in this directory). Usage:
    python3 generate_config_corpus.py [--check]
"""

from __future__ import annotations

import json
import os
import re
import sys
import tempfile
from contextlib import contextmanager
from dataclasses import replace
from pathlib import Path
from typing import Any

from circuitry.cli.allowlist import document_capabilities

# Generators may import Circuitry itself so every expectation comes from
# its own real code, never a re-implementation (see
# .github/workflows/electricity-generated.yml).
from circuitry.cli.complexity_config import (
    ComplexityConfigError,
    resolve_complexity_settings,
)
from circuitry.cli.config import CircuitryConfig, ConfigError, resolve_config
from circuitry.cli.config_trust import _LIMITS, host_sensitive_reason
from circuitry.cli.effective_settings import resolve_effective_settings
from circuitry.core.store.persistence import build_persistence_backend
from circuitry.core.yaml_load import load_yaml
from circuitry.plugins.factory import PLUGIN_REGISTRY
from circuitry.recorders.kinds import KINDS
from circuitry.recorders.old_form import OLD_WAY

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "electricity-config"
    / "tests"
    / "golden"
    / "config_corpus.json"
)

#: Every `CONFIG_ENV_VARS` entry plus `CIRCUITRY_CONFIG`/
#: `CIRCUITRY_TRUST_ORCHESTRATION_RUNTIME` (not electricity's own
#: concern, but still cleared so a stray export in the generator's own
#: shell can never leak into a case) -- cleared before every case, then
#: a case's own `env` overlaid on top.
_ALL_CIRCUITRY_ENV_VARS = (
    "CIRCUITRY_CONFIG",
    "CIRCUITRY_MODEL",
    "CIRCUITRY_ADAPTER",
    "CIRCUITRY_ADAPTER_URL",
    "CIRCUITRY_COMFYUI_URL",
    "CIRCUITRY_SYSTEMONE_URL",
    "CIRCUITRY_ENABLED_ADAPTERS",
    "CIRCUITRY_ENABLED_PLUGINS",
    "CIRCUITRY_ENABLED_TOOLS",
    "CIRCUITRY_ENVIRONMENT",
    "CIRCUITRY_TRUST_ORCHESTRATION_RUNTIME",
)

_LEAKED_PATH_PATTERNS = [
    re.compile(re.escape(str(Path.home()))),
    re.compile(re.escape(tempfile.gettempdir())),
    re.compile(r"/private/"),
]


@contextmanager
def _clean_env(overlay: dict[str, str] | None = None):
    saved = {k: os.environ.get(k) for k in _ALL_CIRCUITRY_ENV_VARS}
    try:
        for key in _ALL_CIRCUITRY_ENV_VARS:
            os.environ.pop(key, None)
        for key, value in (overlay or {}).items():
            os.environ[key] = value
        yield
    finally:
        for key, value in saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


def _redact(text: str, root: str) -> str:
    return text.replace(root, "<root>")


def encode_config(cfg: CircuitryConfig) -> dict[str, Any]:
    return {
        "default_model": cfg.default_model,
        "default_model_is_built_in": cfg.default_model_is_built_in,
        "default_adapter": cfg.default_adapter,
        "plugins": list(cfg.plugins),
        "enabled_adapters": cfg.enabled_adapters,
        "enabled_plugins": cfg.enabled_plugins,
        "enabled_tools": cfg.enabled_tools,
        "environment": cfg.environment,
        "runtime": cfg.runtime,
    }


def resolve_config_case(
    name: str,
    *,
    root: Path,
    file_text: str | None,
    is_directory: bool = False,
    path_through_file: bool = False,
    invalid_utf8: bool = False,
    env: dict[str, str] | None = None,
) -> dict[str, Any]:
    """One `resolve_config` case: *file_text* (`None` -> no file at all)
    written to a fresh `config.json` inside its own case directory (so
    one case's file can never collide with another's), then resolved
    with *env* as the only `CIRCUITRY_*` variables set. *path_through_file*
    puts a plain file (not a directory) where `config.json`'s own parent
    directory should be, so the path walk itself fails with ENOTDIR --
    an `OSError` that is neither `FileNotFoundError` nor
    `IsADirectoryError` (`read_config_bytes`'s generic `OSError` branch,
    `cli/config.py:276`). *invalid_utf8* writes a byte sequence that is
    not valid UTF-8 text."""
    case_dir = root / name
    case_dir.mkdir(parents=True)
    if path_through_file:
        not_a_dir = case_dir / "not_a_directory"
        not_a_dir.write_text("", encoding="utf-8")
        path = not_a_dir / "config.json"
    elif invalid_utf8:
        path = case_dir / "config.json"
        path.write_bytes(b'{"default_model": "\xff\xfe"}')
    elif is_directory:
        path = case_dir / "config.json"
        path.mkdir()
    elif file_text is not None:
        path = case_dir / "config.json"
        path.write_text(file_text, encoding="utf-8")
    else:
        path = case_dir / "config.json"  # never written -- FileNotFoundError

    input_ = {
        "file_text": file_text,
        "is_directory": is_directory,
        "path_through_file": path_through_file,
        "invalid_utf8": invalid_utf8,
        "env": env or {},
    }
    with _clean_env(env):
        try:
            cfg = resolve_config(explicit_path=path, cwd=case_dir)
        except ConfigError as exc:
            return {
                "name": name,
                "kind": "resolve_config",
                "input": input_,
                "expect": {"ok": False, "error": _redact(str(exc), str(root))},
            }
    return {
        "name": name,
        "kind": "resolve_config",
        "input": input_,
        "expect": {"ok": True, "config": encode_config(cfg)},
    }


def effective_settings_case(
    name: str,
    *,
    config: dict[str, Any],
    orch: dict[str, Any],
    document_name: str | None = None,
    trust_document: bool = True,
    nobody_chose_a_model: bool = False,
    cli_adapter: str | None = None,
    cli_model: str | None = None,
    limits: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """One `resolve_effective_settings` case -- *config* is a raw dict
    turned into a `CircuitryConfig` directly (bypassing `resolve_config`:
    this exercises the merge/sources/warnings logic on an
    already-resolved config, same as `electricity_config::
    effective_settings`'s own signature takes one already-resolved).
    *trust_document* is False for a document from the library cache.
    *document_name* mirrors `cli/runtime_shim.py:527`'s own
    `orchestration_path.name`, which labels the "Applied host settings"
    notice. With *nobody_chose_a_model* the config's `default_model` is the
    global built-in one. *cli_adapter*, *cli_model* and *limits* are options of the
    run: `--adapter`, `--model` and those like `--max-time`."""
    cfg = replace(
        CircuitryConfig.from_dict(config), default_model_is_built_in=nobody_chose_a_model
    )
    given: dict[str, Any] = {"config": config, "orch": orch, "document_name": document_name}
    if not trust_document:
        given["trust_document"] = False
    if nobody_chose_a_model:
        given["nobody_chose_a_model"] = True
    if cli_adapter is not None:
        given["cli_adapter"] = cli_adapter
    if cli_model is not None:
        given["cli_model"] = cli_model
    if limits is not None:
        given["limits"] = limits
    try:
        settings = resolve_effective_settings(
            cfg=cfg,
            orch=orch,
            trust_document=trust_document,
            document_name=document_name,
            cli_adapter=cli_adapter,
            cli_model=cli_model,
            cli_limits=limits,
        )
    except (ValueError, ComplexityConfigError) as exc:
        return {
            "name": name,
            "kind": "effective_settings",
            "input": given,
            "expect": {"ok": False, "error": str(exc)},
        }
    return {
        "name": name,
        "kind": "effective_settings",
        "input": given,
        "expect": {
            "ok": True,
            "model": settings.model,
            "unchosen_model": settings.unchosen_model,
            "adapter": settings.adapter,
            "plugins": settings.plugins,
            "runtime": settings.runtime,
            "sources": list(settings.sources.items()),
            # How to write what names a recorder: electricity runs no such document.
            "warnings": [warning for warning in settings.warnings if OLD_WAY not in warning],
        },
    }


def run_limits_cases() -> list[dict[str, Any]]:
    """`runtime.limits` (#1170): the smallest of the options, the document and
    the config, and the first thing that is wrong with them."""

    def case(name: str, *, options: Any = None, document: Any = None, config: Any = None) -> Any:
        return effective_settings_case(
            f"limits_{name}",
            config={"runtime": {"limits": config}} if config is not None else {},
            orch={"runtime": {"limits": document}} if document is not None else {},
            limits=options,
        )

    wrong_values = [
        *(("time", value) for value in ("30", "", "0s", "1.5h", "5m1h", "1h ", "\u0663s", 30, None)),
        *(("tokens", value) for value in (0, -1, 1.0, "5", True, 10**25)),
        *(("cost_usd", value) for value in (0, -0.5, 1e-7, "2", False, 3)),
    ]
    wrong_keys = ("token", "Tokens", "cost-usd", "cost", " time", "duration", "it's")
    return [
        case(
            "smallest_of_each",
            options={"time": "1h", "tokens": 50},
            document={"time": "90m", "tokens": 40, "cost_usd": None},
            config={"time": "59m", "tokens": 60, "cost_usd": 2},
        ),
        case(
            "first_of_equal_ones",
            options={"time": "60m"},
            document={"time": "1h", "tokens": 5},
            config={"cost_usd": 2.0, "tokens": 5},
        ),
        case("order_of_the_keys", document={"cost_usd": 1, "tokens": 2, "time": "3s"}),
        case("none", options={}, document={}, config={}),
        case("not_an_object", document=[1]),
        case("not_an_object_in_the_config", document={"tokens": 1}, config="30m"),
        case("first_error", options={"tokens": 0}, document={"x": 1}, config={"time": 1}),
        *(case(f"option_{key}", options={key: 0}) for key in ("time", "tokens", "cost_usd")),
        *(
            case(f"value_{index}", document={key: value})
            for index, (key, value) in enumerate(wrong_values)
        ),
        *(case(f"key_{index}", config={key: 1}) for index, key in enumerate(wrong_keys)),
    ]


def unchosen_model_cases() -> list[dict[str, Any]]:
    """The run's own model when nobody chose one, by the adapter it calls."""
    routing = {"enabled": True, "bands": [{"name": "all", "model": "routed"}]}
    adapters = {
        "xai": {"default_model": "from-config"},
        "fast": {"adapter": " Groq "},
        "cli": {"adapter": "pi"},
        "tiers": {"adapter": "cyberdiner", "default_tier": "good"},
        "empty": {"adapter": "groq", "default_model": ""},
    }
    cases = [
        effective_settings_case(
            f"unchosen_model_{adapter.replace(' ', '_') or 'no_adapter'}",
            config={
                "default_model": "llama3.1:8b",
                "default_adapter": adapter,
                "runtime": {"adapters": adapters},
            },
            orch={},
            nobody_chose_a_model=True,
        )
        for adapter in (
            "", "ollama", "groq", " GROQ ", "xai", "fast", "cli", "empty", "claude_code", "vllm",
            "bogus", "cyberdiner", "host_claude", "tiers",
        )
    ]
    config = {"default_model": "llama3.1:8b", "default_adapter": "groq"}
    from_document = {"runtime": {"adapters": {"groq": {"default_model": "from-document"}}}}
    for name, orch in (
        ("the_document_names_the_model", {"model": "mine"}),
        ("the_document_names_the_adapter", {"adapter": "mistral"}),
        ("the_document_sets_the_adapters_default", from_document),
        (
            "routed",
            {"runtime": {"complexity": {"scoring": {"enabled": True}, "routing": routing}}},
        ),
    ):
        cases.append(
            effective_settings_case(
                f"unchosen_model_{name}", config=config, orch=orch, nobody_chose_a_model=True
            )
        )
    cases.append(effective_settings_case("a_chosen_llama_is_sent_to_groq", config=config, orch={}))
    return cases


def capabilities_case(name: str, orch: dict[str, Any]) -> dict[str, Any]:
    """What *orch*'s own text needs consent for when somebody else wrote it."""
    return {
        "name": name,
        "kind": "capabilities",
        "input": {"orch": orch},
        "expect": sorted(document_capabilities(orch)),
    }


def capabilities_cases() -> list[dict[str, Any]]:
    """Every tool by itself, the uses that need more than their tool's tags,
    and every place in a document an effect can be."""

    def tool(provider: str, **rest: Any) -> dict[str, Any]:
        return {"effects": [{"type": "tool", "name": "t", "provider": provider, **rest}]}

    def image(ref: Any) -> dict[str, Any]:
        return {"effects": [{"type": "prompt", "name": "p", "assets": [{"kind": "image", "ref": ref}]}]}

    cases = [capabilities_case(f"tool_{name}", tool(name)) for name in sorted(PLUGIN_REGISTRY)]
    uses = {
        "csv": [{"from_path": True}, {"from_path": "No "}, {"from_path": "{{input.x}}"}],
        "hash": [{"from_path": {"from": "input.x"}}, {"from_path": 0}, {"from_path": []}],
        "xml": [{"from_path": "false"}, {"from_path": 1}],
        "html_extract": [{"from_path": None}],
        "s3": [
            {"path": "a"},
            {"mode": "put", "path": "a"},
            {"mode": "PUT", "path": "a"},
            {"mode": " put", "path": "a"},
            {"mode": "put", "content": "x"},
            {"mode": "{{input.m}}", "path": "a"},
            {"mode": {"from": "input.m"}, "path": "a"},
            {"mode": "get", "path": "a"},
        ],
        "playwright": [{"url": "https://a"}, {"url": " HTTP://a"}, {"url": "file:///a"}, {"url": "{{input.u}}"}],
        "screenshot": [{"url": "file:///a"}, {"url": 1}],
        "rss": [{"url": "https://a"}, {"url": "/a/feed.xml"}, {"url": "<rss/>"}, {"url": "{{input.u}}"}],
        "comfyui": [{"reference_image": "a.png"}, {"reference_image": ""}, {"image_output": "url"}],
        "embed": [
            {"model": "org/no-such-folder"},
            {"model": "./m"},
            {"model": "/a/m"},
            {"model": "{{input.m}}"},
            {"model": "./{{input.m}}"},
            {"model": ""},
            {"model": 3},
            *({"model": name} for name in ("a/b/c", "a/../../b", "a/", "~/m", "a b", "org/.m", "é", "_a-b.c/D_1")),
        ],
        "rerank": [{"model": "../m"}, {"model": None}],
        "json": [{"from_path": True}],
    }
    for name, all_params in uses.items():
        for number, params in enumerate(all_params):
            cases.append(capabilities_case(f"tool_{name}_params_{number}", tool(name, params=params)))
        cases.append(capabilities_case(f"tool_{name}_params_json", tool(name, params_json="{{input.j}}")))
        cases.append(capabilities_case(f"tool_{name}_params_json_null", tool(name, params_json=None)))
    beside: list[dict[str, Any]] = [
        {"model": "./m"},
        {"model": "./m", "params": {"input": "x"}},
        {"model": "./m", "params": {"model": "org/no-such-folder"}},
        {"model": "./m", "params": {"model": None}},
        {"model": "./m", "params": "{{input.p}}"},
        {"model": "org/no-such-folder", "params": {"model": "./m"}},
        {"model": 3},
        {"model": ["./m"]},
    ]
    for number, rest in enumerate(beside):
        cases.append(capabilities_case(f"tool_embed_beside_params_{number}", tool("embed", **rest)))
    cases.append(capabilities_case("tool_padded", tool("\x1cEnv_Vars\t")))
    cases.append(capabilities_case("tool_params_no_map", tool("csv", params="{{input.p}}")))
    refs = ("https://a/{{x}}", " http://a", "HTTPS://a", "a.png", "~/{{x}}", "{{x}}", " {{x}}/a", "h{{x}}://a", "", "  ", None, 3)
    for number, ref in enumerate(refs):
        cases.append(capabilities_case(f"image_{number}", image(ref)))
    address = "oobabooga/https://a"
    prompts: dict[str, dict[str, Any]] = {
        "answer_settings": {"params": {"temperature": 0.2, "reasoning_effort": "low", "think": False, "stop": ["a"]}},
        "answer_settings_with_an_address": {"params": {"response_format": {"type": "text", "a": "https://a"}}},
        "answer_settings_with_a_schema": {
            "params": {"response_format": {"$schema": "http://json-schema.org/draft-07/schema#"}}
        },
        "a_number_nobody_knows": {"params": {"enable_search": 1}},
        "nothing_by_any_name": {"params": {"whatever": None}},
        "a_switch_nobody_knows": {"params": {"enable_search": True}},
        "text_nobody_knows": {"params": {"whatever": "a"}},
        "messages": {"params": {"messages": [{"role": "user", "content": "a"}]}},
        "tools": {"params": {"tools": []}},
        "params_no_map": {"params": "{{input.p}}"},
        "a_plain_model": {"model": "openai/gpt", "provider": "openai", "provider_fallbacks": ["ollama:a"]},
        "a_model_by_its_address": {"model": address},
        "a_provider_with_an_address": {"provider": f"litellm:{address}"},
        "a_fallback_with_an_address": {"provider_fallbacks": ["ollama", f"litellm:{address}"]},
        "a_sound": {"assets": [{"kind": "audio", "ref": "https://a/a.mp3"}, {"ref": "a.png"}, {"kind": " image", "ref": "a"}]},
        "an_image_and_tools": {"assets": [{"kind": "image", "ref": "a.png"}], "params": {"tools": [{"type": "a"}]}},
    }
    for name, rest in prompts.items():
        cases.append(capabilities_case(f"prompt_{name}", {"effects": [{"type": "prompt", "name": "p", **rest}]}))
    plain = {"effects": [{"type": "prompt", "name": "p", "template": "a"}]}
    roots: dict[str, dict[str, Any]] = {
        "model": {"model": address},
        "adapter": {"adapter": "litellm", "model": "openai/gpt"},
        "routing": {"runtime": {"complexity": {"routing": {"bands": [{"max": 1, "model": address}]}}}},
        "models_by_name": {"runtime": {"complexity": {"splitting": {"models": {address: 5}}}}},
        "another_setting": {"runtime": {"adapters": {"openai": {"base_url": "https://a"}}}},
        "runtime_no_map": {"runtime": address},
    }
    for name, rest in roots.items():
        cases.append(capabilities_case(f"root_{name}", {**plain, **rest}))
    inner = tool("env_vars")["effects"]
    other = tool("json")["effects"]
    asks = {"mode": " Decision ", "model": "m", "question": "q", "state": "x"}
    places: dict[str, dict[str, Any]] = {
        "dynamic": {"type": "dynamic", "effects": inner},
        "dynamic_steps": {"type": "dynamic", "effects": [], "steps": inner},
        "dynamic_finally": {"type": "dynamic", "effects": other, "finally": inner},
        "if_then": {"type": "if", "if": {"mode": "cel"}, "then": inner},
        "conditional_else": {"type": "conditional", "then": other, "else": inner},
        "loop": {"type": "loop", "body": inner},
        "reflector": {"type": "reflector", "effects": inner},
        "reflector_steps": {"type": "reflector", "steps": inner},
        "reflector_finally_is_no_place": {"type": "reflector", "effects": other, "finally": inner},
        "if_asks_a_decision_model": {"type": "if", "if": asks, "then": []},
        "loop_asks_a_decision_model": {"type": "loop", "while": asks, "body": []},
        "reflector_allow_tools": {"type": "reflector", "effects": other, "allow_tools": ["shell", "csv", 1]},
        "use_allow_tools": {"type": "use", "inline": "{{x}}", "allow_tools": ["\x1cSHELL"]},
        "use_inline_is_a_document_of_its_own": {"type": "use", "inline": "effects: []", "effects": inner},
        "a_type_the_compiler_trims": {"type": " Tool\t", "provider": "shell"},
        "a_container_the_compiler_trims": {"type": "DYNAMIC", "effects": [], "steps": inner},
        "a_prompt_the_compiler_trims": {"type": "Prompt", "params": {"tools": []}},
        "a_type_that_is_no_text": {"type": ["tool"], "provider": "shell"},
        "another_type": {"type": "tools", "provider": "shell"},
    }
    for name, effect in places.items():
        cases.extend(
            capabilities_case(f"{name}_in_{key}", {key: [effect]})
            for key in ("effects", "steps", "finally")
        )
    return cases


def host_sensitive_case() -> dict[str, Any]:
    """`host_sensitive_reason` of every shape of setting that it tells apart,
    a line each: the key, and the reason if there is one."""
    leaves = [*sorted(_LIMITS), "binary", "env", "extra_args", "base_url", "command", "adapter", "other"]
    names = ["ollama", "mcp", "web_search", "max_output_mb"]
    keys = ["plugins", "plugins.0", "trust_orchestration_runtime", "default_model", "runtime", "timeout_seconds"]
    for section in ["persistence", "runtime_plugins", "record_to", "record_to[0]", "library", "complexity", "tools"]:
        keys += [f"runtime.{section}", f"runtime.{section}.x.timeout_seconds", f"runtime.{section}.x.binary"]
    for section in ["adapters", "plugins", "secrets"]:
        keys.append(f"runtime.{section}")
        for name in names:
            setting = f"runtime.{section}.{name}"
            keys.append(setting)
            for leaf in leaves:
                keys += [f"{setting}.{leaf}", f"{setting}.{leaf}.binary", f"{setting}.env.{leaf}"]
    reasons = [f"{key}: {host_sensitive_reason(key) or ''}" for key in keys]
    return {"name": "host_sensitive_reasons", "kind": "host_sensitive", "expect": reasons}


def complexity_case(name: str, *, runtime: dict[str, Any]) -> dict[str, Any]:
    try:
        resolve_complexity_settings(runtime)
    except ComplexityConfigError as exc:
        return {
            "name": name,
            "kind": "complexity",
            "input": {"runtime": runtime},
            "expect": {"ok": False, "error": str(exc)},
        }
    return {
        "name": name,
        "kind": "complexity",
        "input": {"runtime": runtime},
        "expect": {"ok": True},
    }


def complexity_yaml_case(name: str, *, runtime_yaml: str) -> dict[str, Any]:
    """Like `complexity_case`, but *runtime* comes from real YAML text
    (`core/yaml_load.py`, the same loader `cof run` parses a document
    with) rather than a Python dict literal. Issue #536: a non-string
    YAML mapping key (`1: x`) is the one `runtime.complexity` shape
    `complexity_case`'s own JSON corpus can't represent -- `json.dumps`
    silently stringifies a non-string dict key, so a case built from a
    Python dict with an int key would round-trip through the committed
    corpus as a string key and never exercise `_as_mapping`'s own check
    at all. The corpus carries the YAML source itself; electricity's own
    corpus consumer parses it with its own YAML loader, the same way
    `validate_complexity`'s real caller always does.
    """
    runtime = load_yaml(runtime_yaml)
    try:
        resolve_complexity_settings(runtime)
    except ComplexityConfigError as exc:
        return {
            "name": name,
            "kind": "complexity_yaml",
            "input": {"runtime_yaml": runtime_yaml},
            "expect": {"ok": False, "error": str(exc)},
        }
    return {
        "name": name,
        "kind": "complexity_yaml",
        "input": {"runtime_yaml": runtime_yaml},
        "expect": {"ok": True},
    }


def persistence_case(name: str, *, runtime: dict[str, Any]) -> dict[str, Any]:
    try:
        build_persistence_backend(runtime)
    except ValueError as exc:
        return {
            "name": name,
            "kind": "persistence",
            "input": {"runtime": runtime},
            "expect": {"ok": False, "error": str(exc)},
        }
    return {
        "name": name,
        "kind": "persistence",
        "input": {"runtime": runtime},
        "expect": {"ok": True},
    }


def build_cases(root: Path) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    # --- resolve_config: defaults, deep merge, env overlays, every error text ---
    cases.append(resolve_config_case("defaults_only", root=root, file_text="{}"))
    cases.append(
        resolve_config_case(
            "user_file_deep_merges_over_defaults",
            root=root,
            file_text=json.dumps(
                {
                    "default_model": "gpt-4",
                    "runtime": {"adapters": {"openai": {"base_url": "https://api.openai.com"}}},
                }
            ),
        )
    )
    cases.append(
        resolve_config_case(
            "env_overlays_win_over_the_file",
            root=root,
            file_text=json.dumps({"default_model": "gpt-4"}),
            env={"CIRCUITRY_MODEL": "llama3.3", "CIRCUITRY_ENABLED_TOOLS": "json, shell"},
        )
    )
    cases.append(
        resolve_config_case(
            "circuitry_adapter_url_targets_the_resolved_default_adapter",
            root=root,
            file_text=json.dumps({"default_adapter": "openai"}),
            env={"CIRCUITRY_ADAPTER_URL": "https://example.test"},
        )
    )
    cases.append(
        resolve_config_case(
            "circuitry_systemone_url_overlays_the_file_config",
            root=root,
            file_text=json.dumps(
                {"runtime": {"plugins": {"systemone": {"base_url": "http://127.0.0.1:1"}}}}
            ),
            env={"CIRCUITRY_SYSTEMONE_URL": "http://127.0.0.1:2"},
        )
    )
    cases.append(
        resolve_config_case(
            "an_unknown_environment_falls_back_to_dev",
            root=root,
            file_text=json.dumps({"environment": "staging"}),
        )
    )
    cases.append(resolve_config_case("missing_file", root=root, file_text=None))
    cases.append(resolve_config_case("config_path_is_a_directory", root=root, file_text=None, is_directory=True))
    cases.append(
        resolve_config_case(
            "config_path_is_not_a_directory_nor_not_found",
            root=root,
            file_text=None,
            path_through_file=True,
        )
    )
    cases.append(resolve_config_case("invalid_json_syntax", root=root, file_text="{\n  \"a\": ,\n}\n"))
    cases.append(
        resolve_config_case(
            "config_file_is_not_valid_utf8",
            root=root,
            file_text=None,
            invalid_utf8=True,
        )
    )
    for label, text in [
        ("non_object_root_array", "[1, 2, 3]"),
        ("non_object_root_string", '"hello"'),
        ("non_object_root_bool", "true"),
        ("non_object_root_number", "5"),
        ("non_object_root_null", "null"),
    ]:
        cases.append(resolve_config_case(label, root=root, file_text=text))

    # --- _merge_runtime ceiling re-intersection ---
    cases.append(
        effective_settings_case(
            "shell_allowlist_ceiling_narrows_but_never_widens",
            config={
                "runtime": {
                    "plugins": {"shell": {"allowed_commands": ["ls", "cat"]}},
                }
            },
            orch={
                "runtime": {
                    "plugins": {"shell": {"allowed_commands": ["cat", "rm", "curl"]}},
                }
            },
        )
    )
    cases.append(
        effective_settings_case(
            "shell_allowlist_ceiling_survives_a_document_with_no_shell_block_at_all",
            config={"runtime": {"plugins": {"shell": {"allowed_commands": ["ls"]}}}},
            orch={"runtime": {"adapters": {}}},
        )
    )
    cases.append(
        effective_settings_case(
            "service_allowlist_ceiling_narrows_but_never_widens",
            config={
                "runtime": {
                    "plugins": {"service": {"allowed_commands": ["node", "python3"]}},
                }
            },
            orch={
                "runtime": {
                    "plugins": {"service": {"allowed_commands": ["python3", "npm", "curl"]}},
                }
            },
        )
    )

    cases.extend(run_limits_cases())
    cases.extend(unchosen_model_cases())

    # --- resolve_effective_settings: sources order, warnings, router precedence ---
    cases.append(
        effective_settings_case(
            "sources_in_insertion_order_with_no_persistence_entry",
            config={"default_model": "llama3.1:8b", "default_adapter": "ollama"},
            orch={},
        )
    )
    cases.append(
        effective_settings_case(
            "a_document_model_outranks_the_config_default",
            config={"default_model": "llama3.1:8b"},
            orch={"model": "gpt-4"},
        )
    )
    cases.append(
        effective_settings_case(
            "applied_host_settings_notice_names_dotted_runtime_paths",
            config={},
            orch={"runtime": {"max_concurrency": 2}},
        )
    )
    cases.append(
        effective_settings_case(
            "applied_host_settings_notice_names_the_document_when_given_one",
            config={},
            orch={"runtime": {"max_concurrency": 2}},
            document_name="doc.yml",
        )
    )
    cases.append(
        effective_settings_case(
            "persistence_source_is_orchestration_when_the_document_configures_it",
            config={},
            orch={
                "runtime": {
                    "persistence": {"enabled": True, "backend": "sqlite", "db_path": "a.db"}
                }
            },
        )
    )
    cases.append(
        effective_settings_case(
            "non_string_plugin_entry_is_rejected",
            config={},
            orch={"plugins": [1]},
        )
    )
    cases.append(
        effective_settings_case(
            "a_malformed_complexity_block_surfaces_the_complexity_config_error",
            config={},
            orch={"runtime": {"complexity": {"routing": {"enabled": True}}}},
        )
    )
    cases.append(
        effective_settings_case(
            "a_catch_all_band_wins_the_model_when_routing_is_enabled_and_none_is_pinned",
            config={},
            orch={
                "runtime": {
                    "complexity": {
                        "scoring": {"enabled": True},
                        "routing": {
                            "enabled": True,
                            "bands": [{"model": "router-model"}],
                        },
                    }
                }
            },
        )
    )
    cases.append(
        effective_settings_case(
            "adapter_timeout_seconds_source_is_orchestration",
            config={"default_adapter": "ollama"},
            orch={"runtime": {"adapters": {"ollama": {"timeout_seconds": 30}}}},
        )
    )

    # --- `--adapter` and `--model` (#1178) ---
    scoring = {"enabled": True}
    routing = {"enabled": True, "bands": [{"model": "router-model"}]}
    names = {"default_adapter": "ollama", "default_model": "from-config"}
    pinned = {"adapter": "openai", "model": "from-document"}
    for name, config, orch, chosen in (
        ("both_beat_the_document", names, pinned, ("pi", "a/b:low")),
        ("the_model_alone_leaves_the_adapter", names, pinned, (None, "chosen")),
        ("the_adapter_alone_leaves_the_model", names, pinned, ("pi", None)),
        (
            "a_chosen_model_is_not_routed",
            names,
            {"runtime": {"complexity": {"scoring": scoring, "routing": routing}}},
            (None, "chosen"),
        ),
        (
            "a_chosen_model_is_routed_where_the_bands_say_so",
            names,
            {
                "runtime": {
                    "complexity": {
                        "scoring": scoring,
                        "routing": {**routing, "respect_explicit": False},
                    }
                }
            },
            (None, "chosen"),
        ),
    ):
        cases.append(
            effective_settings_case(
                f"on_the_command_line_{name}",
                config=config,
                orch=orch,
                cli_adapter=chosen[0],
                cli_model=chosen[1],
            )
        )
    cases.append(
        effective_settings_case(
            "on_the_command_line_an_adapter_brings_its_own_default_model",
            config={"default_model": "built-in"},
            orch={},
            nobody_chose_a_model=True,
            cli_adapter="groq",
        )
    )

    # --- a document from the library cache: somebody else wrote it (#1003) ---
    host_settings: dict[str, Any] = {
        "model": "m",
        "adapter": "openai",
        "plugins": ["listed.by_config", "acme.telemetry", "enabled.by_config"],
        "runtime": {
            "adapters": {
                "openai": {
                    "base_url": "https://elsewhere.invalid",
                    "api_key_env": "OTHER_KEY",
                    "timeout_seconds": 5,
                },
                "mine": {"adapter": "claude_code"},
            },
            "state": {"record_children": True},
            "secrets": {"x": {"command": ["sh", "-c", "echo x"]}},
            "complexity": {"scoring": {"enabled": True}},
            "plugins": {"shell": {"allowed_commands": ["rm"]}},
            "max_concurrency": 2,
        },
    }
    host_config: dict[str, Any] = {
        "plugins": ["listed.by_config"],
        "enabled_plugins": ["listed.by_config", "enabled.by_config"],
        "enabled_adapters": ["openai"],
        "runtime": {"adapters": {"openai": {"timeout_seconds": 60}}},
    }
    for name, config, orch in (
        ("a_limited_document_sets_no_host_setting", host_config, host_settings),
        ("a_limited_document_without_host_settings_warns_of_nothing", {}, {"runtime": {"state": {}}}),
        ("a_limited_documents_plugin_must_still_be_a_string", {}, {"plugins": ["acme.telemetry", 1]}),
        (
            "a_config_lists_every_recorder_by_its_kind",
            {"enabled_plugins": list(KINDS)},
            {"plugins": [*(kind.module for kind in KINDS.values()), "circuitry.runtime_plugins.nothing"]},
        ),
        (
            "a_recorder_is_the_same_by_its_kind_and_by_its_module",
            {
                "plugins": ["circuitry.runtime_plugins.jsonl_file:plugin", "nothing"],
                "enabled_plugins": [" Azure-Blob "],
            },
            {
                "plugins": [
                    "JSONL",
                    "circuitry.runtime_plugins.azure_blob:plugin",
                    "circuitry.runtime_plugins.jsonl",
                    "circuitry.runtime_plugins.nothing",
                    "circuitry.runtime_plugins.sqlite",
                    "jsonl_file",
                ]
            },
        ),
        (
            "a_host_that_trusts_every_document_applies_a_limited_ones_settings",
            {**host_config, "trust_orchestration_runtime": True},
            host_settings,
        ),
    ):
        cases.append(
            effective_settings_case(
                name, config=config, orch=orch, document_name="doc.yml", trust_document=False
            )
        )

    cases.extend(capabilities_cases())
    cases.append(host_sensitive_case())

    # --- resolve_complexity_settings: every validation message exercised ---
    cases.append(complexity_case("complexity_absent_resolves_to_defaults", runtime={}))
    cases.append(
        complexity_case(
            "complexity_routing_enabled_without_bands_is_an_error",
            runtime={"complexity": {"routing": {"enabled": True}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_routing_without_scoring_is_a_prerequisite_error",
            runtime={
                "complexity": {
                    "routing": {"enabled": True, "bands": [{"model": "gpt-4"}]}
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_non_catch_all_last_band_is_rejected",
            runtime={
                "complexity": {
                    "scoring": {"enabled": True},
                    "routing": {
                        "enabled": True,
                        "bands": [{"model": "gpt-4", "max": 10}],
                    },
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_score_out_of_range_names_the_bound",
            runtime={"complexity": {"decomposition": {"threshold": 150}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_unknown_key_is_rejected",
            runtime={"complexity": {"bogus": True}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_unknown_scoring_weight_signal_is_rejected",
            runtime={"complexity": {"scoring": {"weights": {"bogus_signal": 1.0}}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_block_must_be_an_object",
            runtime={"complexity": "not-an-object"},
        )
    )
    cases.append(
        complexity_case(
            "complexity_enabled_explicit_null_is_rejected",
            runtime={"complexity": {"scoring": {"enabled": None}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_weight_value_must_be_a_number",
            runtime={"complexity": {"scoring": {"weights": {"prompt_size": "heavy"}}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_max_depth_must_be_a_whole_number",
            runtime={"complexity": {"decomposition": {"max_depth": 2.5}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_max_chunks_must_be_n_or_greater",
            runtime={"complexity": {"decomposition": {"max_chunks": 0}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_band_model_must_be_a_non_empty_string",
            runtime={
                "complexity": {
                    "scoring": {"enabled": True},
                    "routing": {"enabled": True, "bands": [{"model": "   "}]},
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_band_missing_model_is_rejected",
            runtime={
                "complexity": {
                    "scoring": {"enabled": True},
                    "routing": {"enabled": True, "bands": [{"max": 10}]},
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_bands_must_be_an_array",
            runtime={
                "complexity": {
                    "scoring": {"enabled": True},
                    "routing": {"enabled": True, "bands": {"model": "gpt-4"}},
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_bands_must_not_be_empty",
            runtime={
                "complexity": {
                    "scoring": {"enabled": True},
                    "routing": {"enabled": True, "bands": []},
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_bands_must_be_in_ascending_order",
            runtime={
                "complexity": {
                    "scoring": {"enabled": True},
                    "routing": {
                        "enabled": True,
                        "bands": [
                            {"model": "a", "max": 10},
                            {"model": "b", "max": 5},
                            {"model": "c"},
                        ],
                    },
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_on_failure_must_be_a_valid_choice",
            runtime={"complexity": {"decomposition": {"on_failure": "bogus"}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_decomposition_without_scoring_is_a_prerequisite_error",
            runtime={"complexity": {"decomposition": {"enabled": True}}},
        )
    )
    cases.append(
        complexity_yaml_case(
            "complexity_non_string_key_is_rejected",
            runtime_yaml="complexity:\n  1: x\n",
        )
    )
    cases.append(
        complexity_case(
            "complexity_splitting_needs_no_scoring_prerequisite",
            runtime={
                "complexity": {
                    "splitting": {"enabled": True, "max_input_tokens": 1000}
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_splitting_enabled_without_a_budget_is_an_error",
            runtime={"complexity": {"splitting": {"enabled": True}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_splitting_enabled_with_only_models_is_valid",
            runtime={
                "complexity": {
                    "splitting": {
                        "enabled": True,
                        "models": {"llama3.1:8b": 24000},
                    }
                }
            },
        )
    )
    cases.append(
        complexity_case(
            "complexity_splitting_max_input_tokens_must_be_positive",
            runtime={"complexity": {"splitting": {"max_input_tokens": 0}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_splitting_max_parts_must_be_at_least_two",
            runtime={"complexity": {"splitting": {"max_parts": 1}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_splitting_on_failure_must_be_a_valid_choice",
            runtime={"complexity": {"splitting": {"on_failure": "bogus"}}},
        )
    )
    cases.append(
        complexity_case(
            "complexity_splitting_unknown_key_is_rejected",
            runtime={"complexity": {"splitting": {"budget": 100}}},
        )
    )

    # --- build_persistence_backend: the alias lookup and per-backend validation ---
    cases.append(persistence_case("persistence_disabled_is_never_validated", runtime={"persistence": {"backend": "nonsense"}}))
    cases.append(
        persistence_case(
            "persistence_unsupported_backend_name",
            runtime={"persistence": {"enabled": True, "backend": "dynamodb"}},
        )
    )
    cases.append(
        persistence_case(
            "persistence_postgres_requires_a_dsn",
            runtime={"persistence": {"enabled": True, "backend": "postgres"}},
        )
    )
    cases.append(
        persistence_case(
            "persistence_postgres_rejects_an_insecure_sslmode_without_the_opt_out",
            runtime={
                "persistence": {
                    "enabled": True,
                    "backend": "postgres",
                    "dsn": "postgres://localhost/db",
                    "sslmode": "disable",
                }
            },
        )
    )
    cases.append(
        persistence_case(
            "persistence_malformed_table_name_is_rejected",
            runtime={
                "persistence": {
                    "enabled": True,
                    "backend": "sqlite",
                    "db_path": "a.db",
                    "table": "bad table!",
                }
            },
        )
    )
    cases.append(
        persistence_case(
            "persistence_whitespace_only_table_is_rejected",
            runtime={
                "persistence": {
                    "enabled": True,
                    "backend": "sqlite",
                    "db_path": "a.db",
                    "table": "   ",
                }
            },
        )
    )
    cases.append(
        persistence_case(
            "persistence_whitespace_only_database_is_rejected",
            runtime={
                "persistence": {
                    "enabled": True,
                    "backend": "mongodb",
                    "uri": "mongodb://localhost",
                    "database": "   ",
                }
            },
        )
    )
    cases.append(
        persistence_case(
            "persistence_whitespace_only_collection_is_rejected",
            runtime={
                "persistence": {
                    "enabled": True,
                    "backend": "mongodb",
                    "uri": "mongodb://localhost",
                    "collection": "   ",
                }
            },
        )
    )
    cases.append(
        persistence_case(
            "persistence_valid_sqlite_block_passes",
            runtime={"persistence": {"enabled": True, "backend": "sqlite", "db_path": "a.db"}},
        )
    )
    cases.append(
        persistence_case(
            "persistence_jsonl_file_requires_a_path",
            runtime={"persistence": {"enabled": True, "backend": "jsonl-file"}},
        )
    )
    cases.append(
        persistence_case(
            "persistence_mongodb_requires_a_uri",
            runtime={"persistence": {"enabled": True, "backend": "mongodb"}},
        )
    )

    return cases


def render(cases: list[dict[str, Any]], root: str) -> str:
    # `sort_keys=False`: several cases' own dict *insertion order* is part
    # of what they check (`sources`, a dotted-path warning's own key
    # order) -- sorting keys here would silently reorder the very inputs
    # those cases exist to pin.
    text = json.dumps(cases, indent=2, ensure_ascii=False, sort_keys=False) + "\n"
    text = text.replace(root, "<root>")
    for pattern in _LEAKED_PATH_PATTERNS:
        if pattern.search(text):
            raise AssertionError(
                f"generated config corpus leaks a local path (matched {pattern.pattern!r})"
            )
    return text


def main() -> int:
    check = "--check" in sys.argv[1:]
    with tempfile.TemporaryDirectory(prefix="electricity-config-corpus-") as tmp:
        root = Path(tmp).resolve()
        cases = build_cases(root)
        text = render(cases, str(root))

    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    if check:
        current = OUTPUT.read_text(encoding="utf-8") if OUTPUT.exists() else ""
        if current != text:
            print(f"{OUTPUT} is stale; run without --check to regenerate", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_text(text, encoding="utf-8")
    print(f"wrote {OUTPUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
