"""Resolve the merged adapter/model/plugin/runtime configuration for a run.

Note: the resulting `EffectiveSettings.runtime` dict is the *live* config used
to build adapters, persistence backends, and tool plugins, so credential
fields are intentionally NOT redacted here. The runtime snapshot embedded in
`state["runtime"]["effective_settings"]` is redacted at the embed site (see
`runtime_shim.run` and `circuitry.cli.redaction`).
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..core.finding import Finding
from ..core.parsed_stdout import parsed_stdout_errors
from ..core.prompt_record import prompt_sent_errors
from ..core.run_limits import NO_LIMITS, RunLimits, resolve_run_limits
from ..default_models import unchosen_model
from ..recorders.address import as_name, is_no_name
from ..recorders.kinds import is_enabled
from ..recorders.old_form import each_once, old_form_warning
from ..recorders.record_to import (
    NO_RECORDERS,
    RECORD_TO,
    RecordTo,
    not_enabled,
    read_record_to,
)
from .complexity_config import (
    DEFAULT_COMPLEXITY_SETTINGS,
    ComplexitySettings,
    RoutingSettings,
    resolve_complexity_settings,
)
from .config import CircuitryConfig, ConfigError, config_files

if TYPE_CHECKING:
    from .profiles import ProfileSettings


@dataclass(frozen=True)
class EffectiveSettings:
    model: str | None
    adapter: str | None
    out: Path | None
    plugins: list[str]
    runtime: dict[str, Any]
    sources: dict[
        str, str
    ]  # where each value came from (cli/router/orchestration/config/default)
    # Typed view of runtime["complexity"], validated at resolution time.
    complexity: ComplexitySettings = DEFAULT_COMPLEXITY_SETTINGS
    # True when `model` was pinned by a deliberate choice — `--model` or a
    # profile's run-level `model:` — rather than inherited from the
    # orchestration or config. Read by the runtime to tell the complexity
    # router which of the two it is looking at: it outranks the inherited
    # defaults and defers to the pinned ones. Not derivable from `sources`
    # once the router itself wins that entry.
    model_locked: bool = False
    # The global default model when nobody chose one, else None. `model` is
    # then what the run's own adapter uses instead, `""` when it sends none,
    # and a call to another adapter resolves its own (circuitry.default_models).
    unchosen_model: str | None = None
    # What the whole run may use: the smallest of the options, the document's
    # and the config's `runtime.limits`, which `runtime["limits"]` then has.
    limits: RunLimits = NO_LIMITS
    # What `runtime.record_to` names. `plugins` has none of them any more.
    record_to: RecordTo = NO_RECORDERS
    # Host `runtime:` keys and unlisted `plugins:` entries the orchestration
    # set: one line each when they were dropped, or the one "Applied host
    # settings" notice when the document is trusted. For the run's own warning
    # channel (RunResult.warnings / the validate report).
    warnings: tuple[str, ...] = ()


#: The `runtime:` keys a limited orchestration document may set. Everything
#: else in a document's `runtime:` block (adapters, plugins, persistence,
#: library, ...) is host configuration and only comes from config: a document
#: that reached `cof` indirectly can be someone else's (`run-library`, a library
#: name, a github source, an MCP or REST caller), so it must not be able to
#: repoint an adapter or launch a binary. A trusted document — one the caller
#: named by path (`trust_document`), or any document once the host sets
#: `trust_orchestration_runtime` — keeps its whole block.
ORCHESTRATION_RUNTIME_KEYS: frozenset[str] = frozenset({"complexity", "limits", "state"})

#: How many levels below `runtime.<key>` the "Applied host settings" notice
#: names: `runtime.adapters.openai.base_url`, never deeper (an `env` map's
#: variable names stay out of it). Keys only, never values.
_NOTICE_KEY_DEPTH = 2

#: `runtime` keys the notice names to a different depth: a secret by its name
#: alone, `runtime.secrets.<name>`, never where its definition reads it from.
_NOTICE_KEY_DEPTHS: dict[str, int] = {"secrets": 1}


def _strip_document_api_key_env(
    orch_runtime: dict[str, Any],
    *,
    document_name: str | None,
) -> tuple[dict[str, Any], list[str]]:
    """Drop a document's `adapters.<name>.api_key_env`, unconditionally --
    unlike `_strip_disallowed_adapter_retargets`, not gated on
    `enabled_adapters`, and not restored by a trusted document either
    (`trust_document`/`trust_orchestration_runtime`): only config ever
    chooses which environment variable an adapter's key comes from. A
    document run by path can already set `base_url`; letting it also choose
    `api_key_env` would let it point an adapter's Bearer header at any
    variable in the host's environment, not just that provider's own key
    (see `docs/threat-model.md`).
    """
    adapters = orch_runtime.get("adapters")
    if not isinstance(adapters, dict):
        return orch_runtime, []
    source = document_name or "the orchestration"
    warnings: list[str] = []
    filtered: dict[str, Any] = {}
    for name, entry in adapters.items():
        if isinstance(entry, dict) and "api_key_env" in entry:
            warnings.append(
                f"runtime.adapters.{name}.api_key_env from {source} ignored: only "
                "config chooses which environment variable an adapter's key comes from"
            )
            remainder = {k: v for k, v in entry.items() if k != "api_key_env"}
            if remainder:
                filtered[name] = remainder
        else:
            filtered[name] = entry
    if not warnings:
        return orch_runtime, []
    result = dict(orch_runtime)
    if filtered:
        result["adapters"] = filtered
    else:
        result.pop("adapters", None)
    return result, warnings


#: The search services that take a key: `plugins.web_search.KEYED_ENGINES`,
#: written out here because importing that loads every tool plugin (a test
#: keeps the two the same).
_KEYED_SEARCH_SERVICES: tuple[str, ...] = ("brave", "tavily", "exa")


def _web_search_settings(runtime: Any) -> dict[str, Any]:
    """``plugins.web_search`` in a ``runtime:`` block, empty when it has none."""
    plugins = runtime.get("plugins") if isinstance(runtime, dict) else None
    settings = plugins.get("web_search") if isinstance(plugins, dict) else None
    return settings if isinstance(settings, dict) else {}


def _strip_document_search_services(
    orch_runtime: dict[str, Any],
    *,
    document_name: str | None,
) -> tuple[dict[str, Any], list[str]]:
    """Drop a document's `plugins.web_search.<engine>` for every engine that has
    a key, trusted document or not: only config says where one is, or a document
    could have the user's key sent to an address of its own. (`_merge_runtime`
    also keeps what config says from being cleared.)
    """
    settings = _web_search_settings(orch_runtime)
    dropped = [name for name in settings if name in _KEYED_SEARCH_SERVICES]
    if not dropped:
        return orch_runtime, []
    source = document_name or "the orchestration"
    plugins = dict(orch_runtime["plugins"])
    plugins["web_search"] = {k: v for k, v in settings.items() if k not in dropped}
    if not plugins["web_search"]:
        del plugins["web_search"]
    result = {**orch_runtime, "plugins": plugins}
    if not plugins:
        del result["plugins"]
    return result, [
        f"runtime.plugins.web_search.{name} from {source} ignored: only config "
        "says where a search service with a key is"
        for name in dropped
    ]


def _keep_hosts_search_services(
    merged: dict[str, Any], *, config_runtime: dict[str, Any]
) -> dict[str, Any]:
    """*merged* with `plugins.web_search.<engine>` as config has it, for every
    engine that has a key, whatever a document's block does to it or to the
    blocks around it (`plugins: null`)."""
    ours = {k: v for k, v in _web_search_settings(config_runtime).items() if k in _KEYED_SEARCH_SERVICES}
    settings = _web_search_settings(merged)
    if ours == {k: v for k, v in settings.items() if k in _KEYED_SEARCH_SERVICES}:
        return merged
    others = {k: v for k, v in settings.items() if k not in _KEYED_SEARCH_SERVICES}
    plugins = merged.get("plugins")
    return {
        **merged,
        "plugins": {
            **(plugins if isinstance(plugins, dict) else {}),
            "web_search": {**others, **ours},
        },
    }


def _strip_disallowed_adapter_retargets(
    orch_runtime: dict[str, Any],
    *,
    enabled_adapters: list[str] | None,
    document_name: str | None,
) -> tuple[dict[str, Any], list[str]]:
    """Drop a document's `adapters.<name>.adapter` key when `enabled_adapters`
    is set: only config may then define or retarget an adapter alias, or a
    trusted document could point an allowlisted alias at an adapter the
    allowlist doesn't list. Without `enabled_adapters`, a document keeps its
    current power to define or retarget an alias. Other keys in the same
    block (a `base_url` override, say) are untouched.
    """
    if enabled_adapters is None:
        return orch_runtime, []
    adapters = orch_runtime.get("adapters")
    if not isinstance(adapters, dict):
        return orch_runtime, []
    source = document_name or "the orchestration"
    warnings: list[str] = []
    filtered: dict[str, Any] = {}
    for name, entry in adapters.items():
        if isinstance(entry, dict) and "adapter" in entry:
            warnings.append(
                f"runtime.adapters.{name}.adapter from {source} ignored: with "
                "enabled_adapters set, only config defines adapter aliases"
            )
            remainder = {k: v for k, v in entry.items() if k != "adapter"}
            if remainder:
                filtered[name] = remainder
        else:
            filtered[name] = entry
    if not warnings:
        return orch_runtime, []
    result = dict(orch_runtime)
    if filtered:
        result["adapters"] = filtered
    else:
        result.pop("adapters", None)
    return result, warnings


def _split_orchestration_runtime(
    orch_runtime: dict[str, Any],
    *,
    trusted: bool,
    enabled_adapters: list[str] | None = None,
    document_name: str | None = None,
) -> tuple[dict[str, Any], list[str]]:
    """Keep the author-level keys of a document's `runtime:` block.

    Returns the accepted block and one warning per dropped key. A trusted
    document keeps its whole block, except an adapter-alias retarget
    `enabled_adapters` disallows (see
    :func:`_strip_disallowed_adapter_retargets`), an `api_key_env`
    override (see :func:`_strip_document_api_key_env`) and the address of a
    search service (see :func:`_strip_document_search_services`), all stripped
    either way.
    """
    orch_runtime, api_key_env_warnings = _strip_document_api_key_env(
        orch_runtime, document_name=document_name
    )
    orch_runtime, search_warnings = _strip_document_search_services(
        orch_runtime, document_name=document_name
    )
    orch_runtime, alias_warnings = _strip_disallowed_adapter_retargets(
        orch_runtime, enabled_adapters=enabled_adapters, document_name=document_name
    )
    alias_warnings = [*api_key_env_warnings, *search_warnings, *alias_warnings]
    if trusted:
        return dict(orch_runtime), alias_warnings
    allowed = ", ".join(f"runtime.{k}" for k in sorted(ORCHESTRATION_RUNTIME_KEYS))
    accepted: dict[str, Any] = {}
    warnings: list[str] = list(alias_warnings)
    for key, value in orch_runtime.items():
        if key in ORCHESTRATION_RUNTIME_KEYS:
            accepted[key] = value
            continue
        warnings.append(
            f"Ignored runtime.{key} from the orchestration: it is a host "
            f"setting and must go in config.json (an orchestration may only "
            f"set {allowed})."
        )
    return accepted, warnings


def _split_orchestration_plugins(
    orch_plugins: list[Any], *, cfg: CircuitryConfig, trusted: bool
) -> tuple[list[Any], list[str]]:
    """Keep the document `plugins:` entries the host config already lists.

    A runtime plugin is an imported module, so a document may only name one
    that config's `plugins` or `enabled_plugins` already carries. A trusted
    document keeps its whole list.
    """
    if trusted:
        return list(orch_plugins), []
    host_listed = [it for it in (*cfg.plugins, *(cfg.enabled_plugins or [])) if isinstance(it, str)]
    accepted: list[Any] = []
    warnings: list[str] = []
    for plugin_id in orch_plugins:
        # Non-strings pass through to the "Plugins must be strings" error.
        if not isinstance(plugin_id, str) or is_enabled(plugin_id, host_listed):
            accepted.append(plugin_id)
            continue
        warnings.append(
            f"Skipped plugin '{as_name(plugin_id)}' from the orchestration: it is not "
            f"listed in config.json 'plugins' or 'enabled_plugins'."
        )
    return accepted, warnings


def _key_label(key: Any) -> str:
    """A document key as notice text, kept on one line."""
    text = str(key)
    return text if text.isprintable() else repr(text)


def _key_paths(prefix: str, value: Any, depth: int) -> list[str]:
    if depth <= 0 or not isinstance(value, dict) or not value:
        return [prefix]
    return [
        path
        for key, sub in value.items()
        for path in _key_paths(f"{prefix}.{_key_label(key)}", sub, depth - 1)
    ]


def _ceiling_intersected_paths(cfg: CircuitryConfig) -> frozenset[str]:
    """The `_CEILING_LIST_KEYS` notice paths for which the host actually has
    a pin set — those are narrowed to an intersection, never applied
    outright, so the notice says so (#316)."""
    config_runtime = cfg.runtime or {}
    paths: set[str] = set()
    for top_key, name, leaf_key in _CEILING_LIST_KEYS:
        host_block = config_runtime.get(top_key)
        host_cfg = host_block.get(name) if isinstance(host_block, dict) else None
        host_list = host_cfg.get(leaf_key) if isinstance(host_cfg, dict) else None
        if isinstance(host_list, list):
            paths.add(f"runtime.{top_key}.{name}.{leaf_key}")
    return frozenset(paths)


def _applied_host_settings_notice(
    orch_runtime: dict[str, Any],
    orch_plugins: list[Any],
    *,
    cfg: CircuitryConfig,
    document_name: str | None,
) -> list[str]:
    """The one line naming the host settings a trusted document applies.

    Dotted key paths for the `runtime:` keys outside
    ORCHESTRATION_RUNTIME_KEYS and the `plugins:` entries config does not
    list; no values, so a credential in the document never reaches it. Empty
    when the document sets only author-level keys. A `_CEILING_LIST_KEYS`
    path is tagged to say it was narrowed to an intersection with the host's
    pin, not applied as the document wrote it.
    """
    ceiling_paths = _ceiling_intersected_paths(cfg)
    runtime_paths = [
        f"{path} (intersected with host pin)"
        if path in ceiling_paths
        # An address in place of a name can have a password in it.
        else f"runtime.{key}"
        if key in ("record_to", "runtime_plugins") and is_no_name(path)
        else path
        for key, value in orch_runtime.items()
        if key not in ORCHESTRATION_RUNTIME_KEYS
        for path in _key_paths(
            f"runtime.{_key_label(key)}", value, _NOTICE_KEY_DEPTHS.get(key, _NOTICE_KEY_DEPTH)
        )
    ]
    host_listed = {*cfg.plugins, *(cfg.enabled_plugins or [])}
    plugin_ids = [
        _key_label(as_name(p)) for p in orch_plugins if isinstance(p, str) and p not in host_listed
    ]
    if not runtime_paths and not plugin_ids:
        return []
    parts = [*runtime_paths]
    if plugin_ids:
        parts.append("plugins: " + ", ".join(plugin_ids))
    source = document_name or "the orchestration"
    return [f"Applied host settings from {source}: {', '.join(parts)}"]


def orchestration_host_setting_warnings(
    orch: dict[str, Any],
    cfg: CircuitryConfig,
    *,
    trust_document: bool = False,
    document_name: str | None = None,
) -> list[str]:
    """The warnings `resolve_effective_settings` would record for *orch*.

    For `cof check`, which reports them without resolving a whole run (and
    without failing on a malformed block — schema validation owns that).
    """
    orch_plugins = orch.get("plugins")
    if not isinstance(orch_plugins, list):
        orch_plugins = []
    orch_runtime = orch.get("runtime")
    if not isinstance(orch_runtime, dict):
        orch_runtime = {}
    if trust_document or cfg.trust_orchestration_runtime:
        orch_runtime, api_key_env_warnings = _strip_document_api_key_env(
            orch_runtime, document_name=document_name
        )
        orch_runtime, search_warnings = _strip_document_search_services(
            orch_runtime, document_name=document_name
        )
        orch_runtime, alias_warnings = _strip_disallowed_adapter_retargets(
            orch_runtime, enabled_adapters=cfg.enabled_adapters, document_name=document_name
        )
        return [
            *_applied_host_settings_notice(
                orch_runtime, orch_plugins, cfg=cfg, document_name=document_name
            ),
            *api_key_env_warnings,
            *search_warnings,
            *alias_warnings,
        ]
    return [
        *_split_orchestration_plugins(orch_plugins, cfg=cfg, trusted=False)[1],
        *_split_orchestration_runtime(
            orch_runtime,
            trusted=False,
            enabled_adapters=cfg.enabled_adapters,
            document_name=document_name,
        )[1],
    ]


def recorders_of_a_run(
    runtime: dict[str, Any],
    plugins: list[str],
    *,
    cfg: CircuitryConfig,
    orch_runtime: dict[str, Any],
    document_name: str | None,
) -> tuple[list[str], RecordTo]:
    """*plugins* without those that the merged `runtime.record_to` has too, and what it
    says. Its sentences begin with the file that has the list; only a document's own have
    a place."""
    found = read_record_to(runtime)
    is_of_document = "record_to" in orch_runtime
    file = (document_name or "the orchestration") if is_of_document else config_files(cfg)

    def placed(one: Finding) -> Finding:
        said = f"{file}: {one}"
        return one.saying(said) if is_of_document else Finding(said, one.code)

    plugins, twice = each_once(plugins, found)
    return plugins, RecordTo(
        found.entries,
        tuple(placed(one) for one in found.errors),
        (
            *(placed(one) for one in found.warnings),
            *(Finding(said, "deprecated") for said in twice),
            *(
                Finding(not_enabled(entry), "not-allowed")
                for entry in found.entries
                if not is_enabled(entry.module, cfg.enabled_plugins)
            ),
        ),
    )


def old_form_warnings(
    orch_plugins: list[Any],
    orch_runtime: dict[str, Any],
    runtime: dict[str, Any],
    *,
    cfg: CircuitryConfig,
    trusted: bool,
    document_name: str | None,
) -> list[Finding]:
    """What to write in place of `plugins`: once for the config, and once for a document
    that may say `runtime.record_to`."""
    of_config = old_form_warning(
        config_files(cfg), cfg.plugins, cfg.runtime, record_to=read_record_to(cfg.runtime)
    )
    of_document = (
        old_form_warning(
            document_name or "the orchestration",
            orch_plugins,
            runtime,
            record_to=read_record_to(orch_runtime),
            own_runtime=orch_runtime,
        )
        if trusted
        else None
    )
    found = [Finding(of_config, of_config.code)] if of_config is not None else []
    return [*found, *([of_document] if of_document is not None else [])]


#: `runtime` keys merged one level deeper than the rest: a document setting
#: `plugins.sqlite.*` must not drop `plugins.shell.*`, and one setting
#: `adapters.ollama.*` must not drop every other adapter's config (#316).
#: Every other top-level runtime key (`complexity`, `persistence`, `state`,
#: `library`, ...) still replaces the config-level value wholesale — see
#: `complexity_config` and the `persistence`/`complexity` comments below for
#: why that is each key's own deliberate choice, not an oversight shared with
#: this one.
_DEEP_MERGE_RUNTIME_KEYS: frozenset[str] = frozenset({"plugins", "adapters"})

#: `runtime` keys merged by name (#601): a document's `secrets.<name>` adds to
#: the host's secrets, and one with a host secret's name replaces that whole
#: definition (a merge inside it would mix two sources).
_NAME_MERGE_RUNTIME_KEYS: frozenset[str] = frozenset({"secrets"})

#: Host ceiling that survives a merge as an intersection, never a plain
#: overlay — a document (trusted or not) can only narrow it, never replace
#: it outright (#316, the shell half of #264; #381 gives `service` the
#: same ceiling). `(top_key, name, leaf_key)`.
_CEILING_LIST_KEYS: tuple[tuple[str, str, str], ...] = (
    ("plugins", "shell", "allowed_commands"),
    ("plugins", "service", "allowed_commands"),
)


def _deep_merge_dicts(base: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    """Recursively merge *overlay* onto *base*; a nested dict merges key by
    key, any other value (including a list) replaces the base's value for
    that key outright."""
    merged = dict(base)
    for key, value in overlay.items():
        base_value = merged.get(key)
        if isinstance(value, dict) and isinstance(base_value, dict):
            merged[key] = _deep_merge_dicts(base_value, value)
        else:
            merged[key] = value
    return merged


def secret_definition_sources(
    names: Iterable[str],
    *,
    config_runtime: dict[str, Any] | None,
    orch_runtime: dict[str, Any],
) -> dict[str, str]:
    """Where each secret in *names* is defined for a run, by name:
    ``"document"`` when the document's accepted `runtime:` block (see
    `_split_orchestration_runtime`) defines it, which wins over the host's,
    else ``"host"`` when config does, else ``"not defined"``. For `cof check`
    (#601)."""
    document = orch_runtime.get("secrets")
    host = (config_runtime or {}).get("secrets")
    return {
        name: (
            "document"
            if isinstance(document, dict) and name in document
            else "host"
            if isinstance(host, dict) and name in host
            else "not defined"
        )
        for name in names
    }


def _apply_ceiling_intersections(
    merged: dict[str, Any], *, config_runtime: dict[str, Any], orch_runtime: dict[str, Any]
) -> dict[str, Any]:
    """Re-narrow each `_CEILING_LIST_KEYS` entry to the host/document
    intersection after the deep merge, which would otherwise let a
    document's own list — or a `null`/non-dict value that erases the whole
    block the deep merge would otherwise have preserved — drop the host's
    pin instead of narrowing it. Whenever the host has a pin, it survives:
    intersected against the document's own list if it gave one, or
    untouched if the document's value for that leaf (or an ancestor block)
    isn't a list at all. The one leaf the merge must not treat like every
    other overridable key."""
    for top_key, name, leaf_key in _CEILING_LIST_KEYS:
        host_block = (config_runtime or {}).get(top_key)
        host_cfg = host_block.get(name) if isinstance(host_block, dict) else None
        host_list = host_cfg.get(leaf_key) if isinstance(host_cfg, dict) else None
        if not isinstance(host_list, list):
            continue
        orch_block = (orch_runtime or {}).get(top_key)
        orch_cfg = orch_block.get(name) if isinstance(orch_block, dict) else None
        orch_list = orch_cfg.get(leaf_key) if isinstance(orch_cfg, dict) else None
        effective = (
            [c for c in host_list if c in orch_list]
            if isinstance(orch_list, list)
            else host_list
        )
        merged = dict(merged)
        merged_top = merged.get(top_key)
        merged[top_key] = dict(merged_top) if isinstance(merged_top, dict) else {}
        merged_name = merged[top_key].get(name)
        merged[top_key][name] = dict(merged_name) if isinstance(merged_name, dict) else {}
        merged[top_key][name][leaf_key] = effective
    return merged


def _merge_runtime(
    config_runtime: dict[str, Any], orch_runtime: dict[str, Any]
) -> dict[str, Any]:
    config_runtime = config_runtime or {}
    orch_runtime = orch_runtime or {}
    merged = dict(config_runtime)
    for key, value in orch_runtime.items():
        base_value = merged.get(key)
        if (
            key in _DEEP_MERGE_RUNTIME_KEYS
            and isinstance(value, dict)
            and isinstance(base_value, dict)
        ):
            merged[key] = _deep_merge_dicts(base_value, value)
        elif (
            key in _NAME_MERGE_RUNTIME_KEYS
            and isinstance(value, dict)
            and isinstance(base_value, dict)
        ):
            merged[key] = {**base_value, **value}
        else:
            merged[key] = value
    merged = _keep_hosts_search_services(merged, config_runtime=config_runtime)
    return _apply_ceiling_intersections(
        merged, config_runtime=config_runtime, orch_runtime=orch_runtime
    )


def resolve_effective_settings(
    *,
    cfg: CircuitryConfig,
    orch: dict[str, Any],
    cli_model: str | None = None,
    cli_adapter: str | None = None,
    cli_plugins: list[str] | None = None,
    cli_out: Path | None = None,
    cli_scoring: bool | None = None,
    cli_routing: bool | None = None,
    cli_decompose: bool | None = None,
    cli_split: bool | None = None,
    cli_limits: Mapping[str, Any] | None = None,
    profile: ProfileSettings | None = None,
    trust_document: bool = False,
    document_name: str | None = None,
    resume_default_out: Path | None = None,
) -> EffectiveSettings:
    """Merge cli > profile > orchestration > config > default for one run.

    *trust_document* is True only when the caller named the document by path
    (`cof run ./my.yml`, the SDK's `run_orchestration`); it then keeps the
    document's whole `runtime:` block and `plugins:` list, as does
    `cfg.trust_orchestration_runtime`. *document_name* labels the notice a
    trusted document that applies host settings produces.
    """
    trusted = trust_document or cfg.trust_orchestration_runtime
    sources: dict[str, str] = {}
    warnings: list[str] = []
    model: str | None
    adapter: str | None
    out: Path | None
    plugins: list[str]

    # model precedence: cli > profile > orch > config > default
    if cli_model is not None:
        model = cli_model
        sources["model"] = "cli"
    elif profile is not None and profile.model is not None:
        model = profile.model
        sources["model"] = "profile"
    elif orch.get("model") is not None:
        raw_model = orch.get("model")
        model = str(raw_model) if raw_model is not None else None
        sources["model"] = "orchestration"
    elif cfg.default_model is not None:
        model = cfg.default_model
        sources["model"] = "config"
    else:
        model = None
        sources["model"] = "default"

    # adapter precedence: cli > profile > orch > config > default
    if cli_adapter is not None:
        adapter = cli_adapter
        sources["adapter"] = "cli"
    elif profile is not None and profile.adapter is not None:
        adapter = profile.adapter
        sources["adapter"] = "profile"
    elif orch.get("adapter") is not None:
        raw_adapter = orch.get("adapter")
        adapter = str(raw_adapter) if raw_adapter is not None else None
        sources["adapter"] = "orchestration"
    elif cfg.default_adapter is not None:
        adapter = cfg.default_adapter
        sources["adapter"] = "config"
    else:
        adapter = None
        sources["adapter"] = "default"

    # out precedence: cli > profile > resume source > default (no file
    # written). Unlike model/adapter there is no orchestration/config
    # layer — `--out` has never had one, and a profile is orthogonal to the
    # persistence backend selected via the `persistence` block (see
    # docs/profiles.md). `resume_default_out` — the file `--resume` loaded
    # its state from, named by the caller (`cli.app.run_cmd`) — ranks below
    # a profile's own `out:` but above writing nothing: a resumed run that
    # names neither still needs its own progress saved back somewhere, or a
    # second crash loses everything the resume itself just finished (#270
    # F10).
    if cli_out is not None:
        out = cli_out
        sources["out"] = "cli"
    elif profile is not None and profile.out is not None:
        out = Path(profile.out)
        sources["out"] = "profile"
    elif resume_default_out is not None:
        out = resume_default_out
        sources["out"] = "resume"
    else:
        out = None
        sources["out"] = "default"

    # plugins: cli replaces if provided; else merge config + the orch entries
    # config already lists (dedupe)
    orch_plugins = orch.get("plugins") or []
    if orch_plugins and not isinstance(orch_plugins, list):
        raise ValueError("Orchestration 'plugins' must be a list if provided.")
    orch_runtime = orch.get("runtime") or {}
    if orch_runtime and not isinstance(orch_runtime, dict):
        raise ValueError("Orchestration 'runtime' must be an object if provided.")
    # runtime: orch overrides config, deep-merged under `plugins`/`adapters`
    # (see _DEEP_MERGE_RUNTIME_KEYS), merged by name under `secrets` (see
    # _NAME_MERGE_RUNTIME_KEYS), shallow everywhere else — for the
    # author-level keys only, unless the document is trusted (see
    # ORCHESTRATION_RUNTIME_KEYS). Also strips a disallowed adapter-alias
    # retarget up front (see _strip_disallowed_adapter_retargets), so the
    # applied-settings notice below never lists a key that was actually
    # dropped.
    orch_runtime, runtime_warnings = _split_orchestration_runtime(
        orch_runtime,
        trusted=trusted,
        enabled_adapters=cfg.enabled_adapters,
        document_name=document_name,
    )
    if trusted:
        warnings.extend(
            _applied_host_settings_notice(
                orch_runtime,
                orch_plugins if cli_plugins is None else [],
                cfg=cfg,
                document_name=document_name,
            )
        )

    if cli_plugins is not None:
        plugins = list(cli_plugins)
        sources["plugins"] = "cli"
    else:
        orch_plugins, plugin_warnings = _split_orchestration_plugins(
            orch_plugins, cfg=cfg, trusted=trusted
        )
        warnings.extend(plugin_warnings)
        combined = [*cfg.plugins, *orch_plugins]
        seen: set[str] = set()
        plugins = []
        for p in combined:
            if not isinstance(p, str):
                raise ValueError("Plugins must be strings.")
            name = as_name(p)
            if name not in seen:
                seen.add(name)
                plugins.append(name)
        sources["plugins"] = (
            "orchestration"
            if orch_plugins
            else ("config" if cfg.plugins else "default")
        )
    warnings.extend(runtime_warnings)

    runtime = _merge_runtime(cfg.runtime, orch_runtime)
    plugins, record_to = recorders_of_a_run(
        runtime, plugins, cfg=cfg, orch_runtime=orch_runtime, document_name=document_name
    )
    if record_to.errors:
        raise ConfigError(f"Invalid {RECORD_TO}:\n" + "\n".join(f"  - {one}" for one in record_to.errors))
    warnings.extend(record_to.warnings)
    if cli_plugins is None:
        warnings.extend(
            old_form_warnings(
                orch_plugins, orch_runtime, runtime, cfg=cfg, trusted=trusted, document_name=document_name
            )
        )
    sources["runtime"] = (
        "orchestration" if orch_runtime else ("config" if cfg.runtime else "default")
    )

    # adapter timeout: `runtime.adapters.<adapter>.timeout_seconds` (see
    # cli.runtime_shim, which resolves it generically for whichever adapter
    # the run selected — ollama and every curl-based adapter share the same
    # `generate(timeout_seconds=...)` knob). `adapters` merges one level
    # deeper than the rest of `runtime` (see `_DEEP_MERGE_RUNTIME_KEYS`), so
    # an orchestration setting a *different* adapter's config must not claim
    # this one's timeout — check the document's own `adapters.<adapter>`
    # sub-block, not just whether it touched `adapters` at all.
    # "default" means the key was absent and circuitry.reply_limit's limits
    # apply.
    if adapter:
        adapters_cfg = runtime.get("adapters")
        this_adapter_cfg = (
            adapters_cfg.get(adapter) if isinstance(adapters_cfg, dict) else None
        )
        if (
            isinstance(this_adapter_cfg, dict)
            and this_adapter_cfg.get("timeout_seconds") is not None
        ):
            orch_adapters_cfg = orch_runtime.get("adapters")
            orch_this_adapter_cfg = (
                orch_adapters_cfg.get(adapter)
                if isinstance(orch_adapters_cfg, dict)
                else None
            )
            sources[f"adapters.{adapter}.timeout_seconds"] = (
                "orchestration"
                if isinstance(orch_this_adapter_cfg, dict)
                and orch_this_adapter_cfg.get("timeout_seconds") is not None
                else "config"
            )
        else:
            sources[f"adapters.{adapter}.timeout_seconds"] = "default"

    # model, when nobody chose one: the default of the adapter the run calls.
    unchosen_model_name: str | None = None
    if sources["model"] == "config" and cfg.default_model_is_built_in and model:
        unchosen_model_name = model
        choice = unchosen_model(adapter or "", runtime, model)
        model = choice.model
        sources["model"] = choice.source
        if choice.source == "config" and unchosen_model(adapter or "", orch_runtime, "") == choice:
            sources["model"] = "orchestration"

    # persistence: a profile's `persistence:` block replaces (never merges
    # with) whatever the orchestration/config supplied — backends take
    # disjoint config keys, so a partial overlay would produce a chimera.
    # `enabled` defaults to true for a profile-supplied block: naming a
    # backend in a profile is the opt-in. There is no CLI persistence flag
    # today; if one is added it layers on top of this.
    if profile is not None and profile.persistence is not None:
        profile_persistence = dict(profile.persistence)
        profile_persistence.setdefault("enabled", True)
        runtime = dict(runtime)
        runtime["persistence"] = profile_persistence
        sources["persistence"] = "profile"
    elif isinstance(orch_runtime.get("persistence"), dict):
        sources["persistence"] = "orchestration"
    elif isinstance((cfg.runtime or {}).get("persistence"), dict):
        sources["persistence"] = "config"

    # complexity: no separate plumbing — the block rides the same shallow
    # runtime merge above, so an orchestration-level block replaces the
    # config-level one wholesale. Resolving it here means a malformed block
    # fails at config resolution rather than mid-run, and records provenance
    # alongside model/adapter/persistence.
    #
    # `--scoring`/`--routing`/`--decompose` are layered onto the merged block
    # *before* it validates, each flipping only its own switch's `enabled`
    # field — so a flag combination that violates the scoring prerequisite
    # raises the identical `ComplexityConfigError` the config path raises,
    # and a flag never has to restate bands/weights/thresholds it isn't
    # touching.
    runtime = _apply_cli_complexity_overrides(
        runtime,
        cli_scoring=cli_scoring,
        cli_routing=cli_routing,
        cli_decompose=cli_decompose,
        cli_split=cli_split,
    )
    complexity = resolve_complexity_settings(runtime)
    # `runtime.state.prompt_sent` (#577) and `runtime.state.parsed_stdout`
    # (#592) are checked here too, so a bad value fails the run before any
    # effect dispatches rather than leaving text in state the document asked
    # to keep out of it.
    state_errors = [*prompt_sent_errors(runtime), *parsed_stdout_errors(runtime)]
    if state_errors:
        raise ConfigError(state_errors[0])
    limits, limit_errors = resolve_run_limits(
        options=cli_limits, document=orch_runtime, config=cfg.runtime
    )
    if limit_errors:
        raise ConfigError(limit_errors[0])
    if limits:
        runtime = {**runtime, "limits": limits.setting()}
        sources.update(limits.sources())
    _record_complexity_sources(
        sources,
        config_block=(cfg.runtime or {}).get("complexity"),
        orch_block=orch_runtime.get("complexity"),
        cli_scoring=cli_scoring,
        cli_routing=cli_routing,
        cli_decompose=cli_decompose,
        cli_split=cli_split,
    )

    # Resolved after the complexity block because that is what decides it: the
    # router sits between the pinned layers and the inherited ones, so it can
    # only be slotted into the model chain once the routing switch is known.
    model, model_locked = _apply_router_precedence(
        sources, model=model, routing=complexity.routing
    )

    return EffectiveSettings(
        model=model,
        adapter=adapter,
        out=out,
        plugins=plugins,
        runtime=runtime,
        sources=sources,
        complexity=complexity,
        model_locked=model_locked,
        unchosen_model=unchosen_model_name,
        limits=limits,
        record_to=record_to,
        warnings=tuple(warnings),
    )


def _apply_router_precedence(
    sources: dict[str, str],
    *,
    model: str | None,
    routing: RoutingSettings,
) -> tuple[str | None, bool]:
    """Slot the complexity router into the model precedence chain.

    Full order, once routing is in it:

    ``--model`` > per-effect ``model:`` > profile effect override > **router**
    > orchestration default > config default

    Only the run-level layers are visible here; the two per-effect ones live on
    the compiled definition and are applied at dispatch. What this function
    settles is the boundary either side of the router — which is why it returns
    ``model_locked`` as well as the model: the runtime needs to know whether the
    string it is handed came from above the router or below it, and once the
    router wins ``sources["model"]`` that entry no longer says.

    The value in ``model`` stays the *run default* even when the router wins the
    source entry, because the router's real answer is per-effect: this is what a
    prompt falls back to when there is no score to route on, and what every
    non-prompt effect uses. The one exception is a run that configures a band
    table and no default model at all — a perfectly coherent thing to want,
    which used to fail with "no model resolved". There the catch-all band, whose
    whole job is "the model for anything not otherwise matched", *is* the run
    default.
    """
    locked = sources.get("model") in ("cli", "profile")
    if not routing.enabled or not routing.bands:
        return model, locked
    if locked and routing.respect_explicit:
        return model, locked

    sources["model"] = "router"
    if model is None:
        # Validation guarantees a non-empty table ends in the catch-all.
        model = routing.bands[-1].model
    return model, locked


def _apply_cli_complexity_overrides(
    runtime: dict[str, Any],
    *,
    cli_scoring: bool | None,
    cli_routing: bool | None,
    cli_decompose: bool | None,
    cli_split: bool | None,
) -> dict[str, Any]:
    """Layer `--scoring`/`--routing`/`--decompose`/`--split` onto the merged runtime.

    Each flag flips only its switch's `enabled` field, leaving the rest of
    that sub-block (weights, bands, threshold, ...) exactly as the
    orchestration/config left it — a flag never has to restate a band table
    just to force routing on for one run.

    A malformed `complexity` (or sub-)block is left untouched rather than
    coerced into a dict here: `resolve_complexity_settings` raises its own
    named-path "must be an object" error for it, and that error is more
    useful than one about an override this function invented.
    """
    if (
        cli_scoring is None
        and cli_routing is None
        and cli_decompose is None
        and cli_split is None
    ):
        return runtime

    complexity_raw = runtime.get("complexity")
    if complexity_raw is not None and not isinstance(complexity_raw, dict):
        return runtime
    complexity: dict[str, Any] = dict(complexity_raw) if complexity_raw else {}

    def _set_enabled(key: str, value: bool | None) -> None:
        if value is None:
            return
        sub_raw = complexity.get(key)
        if sub_raw is not None and not isinstance(sub_raw, dict):
            return
        sub: dict[str, Any] = dict(sub_raw) if sub_raw else {}
        sub["enabled"] = value
        complexity[key] = sub

    _set_enabled("scoring", cli_scoring)
    _set_enabled("routing", cli_routing)
    _set_enabled("decomposition", cli_decompose)
    _set_enabled("splitting", cli_split)

    runtime = dict(runtime)
    runtime["complexity"] = complexity
    return runtime


def _record_complexity_sources(
    sources: dict[str, str],
    *,
    config_block: Any,
    orch_block: Any,
    cli_scoring: bool | None = None,
    cli_routing: bool | None = None,
    cli_decompose: bool | None = None,
    cli_split: bool | None = None,
) -> None:
    """Record which layer supplied the complexity block and each sub-block.

    Sub-block provenance is not redundant with the block-level entry: the
    runtime merge replaces the whole `complexity` key, so an orchestration
    block that only defines `routing` leaves `scoring` on its defaults even
    when the config file defined one. A CLI flag outranks both layers for its
    own switch only — the block-level entry still names whichever of
    orchestration/config/default supplied everything the flags didn't touch.
    """
    orch_is_block = isinstance(orch_block, dict)
    config_is_block = isinstance(config_block, dict)

    if orch_is_block:
        winner: dict[str, Any] = orch_block
        sources["complexity"] = "orchestration"
    elif config_is_block:
        winner = config_block
        sources["complexity"] = "config"
    else:
        winner = {}
        sources["complexity"] = "default"

    cli_flags = {
        "scoring": cli_scoring,
        "routing": cli_routing,
        "decomposition": cli_decompose,
        "splitting": cli_split,
    }
    for key in ("scoring", "routing", "decomposition", "splitting"):
        if cli_flags[key] is not None:
            sources[f"complexity.{key}"] = "cli"
        else:
            sources[f"complexity.{key}"] = (
                sources["complexity"] if key in winner else "default"
            )

    # Fine-grained provenance for the values that have no CLI override of
    # their own — the band table and the three decomposition scalars. Each is
    # sourced from whichever layer's sub-block actually defines that key: the
    # block winner can define `routing.enabled` without `routing.bands` (or
    # vice versa), so this can't just reuse `sources["complexity.routing"]`.
    def _field_source(sub_key: str, field_key: str) -> str:
        sub = winner.get(sub_key)
        if isinstance(sub, dict) and sub.get(field_key) is not None:
            return sources["complexity"]
        return "default"

    sources["complexity.routing.bands"] = _field_source("routing", "bands")
    sources["complexity.decomposition.threshold"] = _field_source(
        "decomposition", "threshold"
    )
    sources["complexity.decomposition.max_depth"] = _field_source(
        "decomposition", "max_depth"
    )
    sources["complexity.decomposition.on_failure"] = _field_source(
        "decomposition", "on_failure"
    )
    sources["complexity.splitting.max_input_tokens"] = _field_source(
        "splitting", "max_input_tokens"
    )
    sources["complexity.splitting.models"] = _field_source("splitting", "models")
    sources["complexity.splitting.max_parts"] = _field_source(
        "splitting", "max_parts"
    )
    sources["complexity.splitting.max_depth"] = _field_source(
        "splitting", "max_depth"
    )
    sources["complexity.splitting.max_concurrency"] = _field_source(
        "splitting", "max_concurrency"
    )
    sources["complexity.splitting.on_failure"] = _field_source(
        "splitting", "on_failure"
    )
