from __future__ import annotations

import copy
import json
import logging
import os
import stat
from collections.abc import Mapping
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any, Literal

from ..recorders.address import as_name
from .config_trust import (
    TRUST_STATE_LABELS,
    TRUST_STORE_FILENAME,
    ProjectConfigStatus,
    check_trust,
)

Environment = Literal["dev", "prod", "test"]
_VALID_ENVIRONMENTS: tuple[str, ...] = ("dev", "prod", "test")

logger = logging.getLogger(__name__)


DEFAULT_CONFIG_FILENAMES = ("circuitry.config.json", "config.json")


class ConfigError(ValueError):
    """A config file the user pointed at cannot be used.

    Message text is user-facing: CLI commands print it verbatim after
    ``Error:`` and exit 1, so it must read as a complete sentence.

    Subclasses ``ValueError`` on purpose — the auto-discovery layers in
    :func:`resolve_config` already catch ``ValueError`` and degrade to a
    warning, so a broken *discovered* config keeps its softer behaviour
    while an explicitly requested one is fatal.
    """

GLOBAL_CONFIG_DIR = Path.home() / ".config" / "circuitry"
GLOBAL_CONFIG_PATH = GLOBAL_CONFIG_DIR / "config.json"


def trust_store_path() -> Path:
    """``trusted.json`` beside the global config (see :mod:`.config_trust`)."""
    return GLOBAL_CONFIG_PATH.parent / TRUST_STORE_FILENAME

SANE_DEFAULTS: dict[str, Any] = {
    "default_model": "llama3.1:8b",
    "default_adapter": "ollama",
    "enabled_adapters": None,
    "enabled_plugins": None,
    "enabled_tools": None,
    "environment": "dev",
    "runtime": {
        "adapters": {
            "ollama": {
                "base_url": "http://localhost:11434",
            },
        },
        "plugins": {
            "comfyui": {
                "base_url": "http://localhost:8188",
            },
        },
    },
}


_ALLOWLIST_KEYS: tuple[str, ...] = ("enabled_adapters", "enabled_plugins", "enabled_tools")

#: Environment variables :func:`_apply_env_vars` overlays onto a resolved config.
CONFIG_ENV_VARS: tuple[str, ...] = (
    "CIRCUITRY_MODEL",
    "CIRCUITRY_ADAPTER",
    "CIRCUITRY_ADAPTER_URL",
    "CIRCUITRY_COMFYUI_URL",
    "CIRCUITRY_SYSTEMONE_URL",
    "CIRCUITRY_ENABLED_ADAPTERS",
    "CIRCUITRY_ENABLED_PLUGINS",
    "CIRCUITRY_ENABLED_TOOLS",
    "CIRCUITRY_ENVIRONMENT",
)

ConfigSourceKind = Literal["global", "project", "CIRCUITRY_CONFIG", "--config", "env"]


@dataclass(frozen=True)
class ConfigSource:
    """One layer :func:`resolve_config` considered: a config file or an env var.

    A discovered project source is listed even when it was skipped for lack
    of trust — ``note`` then says why, so the ``Config:`` line explains a
    setting's *absence* as well as its presence.
    """

    kind: ConfigSourceKind
    #: The file path, or the environment variable's name for ``kind == "env"``.
    location: str
    #: Extra context after the kind — a project source's trust state
    #: (``"trusted"``, ``"not trusted — skipped"``, ...). None elsewhere.
    note: str | None = None

    def describe(self) -> str:
        kind = f"{self.kind}, {self.note}" if self.note else self.kind
        return f"{self.location} ({kind})"


def describe_config_sources(sources: tuple[ConfigSource, ...]) -> str:
    """One line naming every layer a config came from — or was skipped for —
    for run/check headers."""
    if not sources:
        return "— (built-in defaults)"
    return ", ".join(source.describe() for source in sources)


def where_a_plugin_is_configured(
    plugin_id: str, cfg: CircuitryConfig, document: Path | None = None
) -> str:
    """The files whose ``plugins`` can have named *plugin_id*, for a message."""
    if plugin_id not in map(as_name, cfg.plugins) and document is not None:
        return str(document)
    return config_files(cfg)


def config_files(cfg: CircuitryConfig | None) -> str:
    """The files that *cfg* was read from, for a message about what is in one."""
    files = [
        source.location
        for source in (cfg.sources if cfg is not None else ())
        if source.kind != "env" and "skipped" not in (source.note or "")
    ]
    return " or ".join(files) or "the config"


@dataclass(frozen=True)
class CircuitryConfig:
    """
    CLI-facing configuration. Keep this intentionally narrow and stable.
    Anything runtime-specific can live under `runtime` and pass through.
    """

    # Common defaults users will want
    default_model: str | None = None
    default_adapter: str | None = None

    # Whether default_model is SANE_DEFAULTS' own, which nobody chose: a run
    # then uses the default of the adapter it calls (circuitry.default_models).
    default_model_is_built_in: bool = False

    # Plugins: keep as a list of dotted paths or simple identifiers
    plugins: list[str] = field(default_factory=list)

    # Allowlist gates per extension category. None = default-open (all
    # compiled-in extensions allowed). [] = locked down. ["x", "y"] = strict.
    enabled_adapters: list[str] | None = None
    enabled_plugins: list[str] | None = None  # RuntimePlugin allowlist
    enabled_tools: list[str] | None = None  # ToolPlugin allowlist

    # Deployment environment; controls store_raw default for SQL persistence.
    environment: Environment = "dev"

    # Any additional runtime config to pass through untouched
    runtime: dict[str, Any] = field(default_factory=dict)

    # Let an orchestration's own `runtime:` block set host settings (adapters,
    # tool plugins, persistence, library, ...) and its `plugins:` list import
    # modules config doesn't list. Off by default: only for hosts that run
    # nothing but their own documents — see cli.effective_settings.
    trust_orchestration_runtime: bool = False

    # The project config resolve_config discovered in cwd and its trust
    # state; None when there was none or a file was named explicitly.
    # Reporting only — excluded from equality.
    project_config: ProjectConfigStatus | None = field(default=None, compare=False)

    # Where this config came from, in the order resolve_config applied the
    # layers. Reporting only — excluded from equality.
    sources: tuple[ConfigSource, ...] = field(default=(), compare=False)

    def resolution_warnings(self) -> list[str]:
        """Warnings from resolving this config, for a run's warnings channel."""
        warnings = []
        project_warning = self.project_config.skip_warning() if self.project_config else None
        if project_warning:
            warnings.append(project_warning)
        return warnings

    @staticmethod
    def from_dict(d: dict[str, Any]) -> CircuitryConfig:
        env = d.get("environment") or "dev"
        if env not in _VALID_ENVIRONMENTS:
            logger.warning(
                "Unknown environment %r; falling back to 'dev'. Valid: %s",
                env, _VALID_ENVIRONMENTS,
            )
            env = "dev"
        return CircuitryConfig(
            default_model=d.get("default_model"),
            default_adapter=d.get("default_adapter"),
            plugins=list(d.get("plugins") or []),
            enabled_adapters=_normalize_allowlist(d.get("enabled_adapters"), lowercase=True),
            enabled_plugins=_normalize_allowlist(d.get("enabled_plugins")),
            enabled_tools=_normalize_allowlist(d.get("enabled_tools"), lowercase=True),
            environment=env,  # type: ignore[arg-type]
            runtime=dict(d.get("runtime") or {}),
            trust_orchestration_runtime=d.get("trust_orchestration_runtime") is True,
        )


def _normalize_allowlist(value: Any, *, lowercase: bool = False) -> list[str] | None:
    """Coerce config-loaded allowlist values into Optional[list[str]].

    None → None (default-open).
    list → list[str] (filtered to truthy strings).
    Anything else → None (treated as unset).

    ``lowercase`` matches the case-insensitive comparison ``enabled_adapters``
    / ``enabled_tools`` get everywhere else (``adapter_denial``, ``tool_denial``,
    ``require_adapter``, ``require_tool``), so ``["JSON"]`` matches the
    lowercase provider name ``json``. ``enabled_plugins`` entries are dotted
    Python import paths, which are case-sensitive, so callers leave it False.
    """
    if value is None:
        return None
    if isinstance(value, list):
        items = [str(item).strip() for item in value if str(item).strip()]
        return [item.lower() for item in items] if lowercase else items
    return None


def _deep_merge(base: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    """Deep-merge *overlay* onto *base*. Overlay keys win; nested dicts recurse."""
    merged = dict(base)
    for key, value in overlay.items():
        if (
            key in merged
            and isinstance(merged[key], dict)
            and isinstance(value, dict)
        ):
            merged[key] = _deep_merge(merged[key], value)
        else:
            merged[key] = value
    return merged


def _first_existing(paths: list[Path]) -> Path | None:
    for p in paths:
        if p.exists() and p.is_file():
            return p
    return None


_JSON_ROOT_NAMES = {
    list: "an array",
    str: "a string",
    bool: "a boolean",
    int: "a number",
    float: "a number",
    type(None): "null",
}


def _config_error_message(
    path: Path, env_var: str | None, *, reason: str, default: str
) -> str:
    """The message for a config-loading failure at *path*.

    With no *env_var*, returns *default* verbatim — the long-standing
    wording ``--config`` and auto-discovered config files use. With
    *env_var* (currently only ``"CIRCUITRY_CONFIG"``), names the variable
    instead of just the path it resolved to, so a stale export in a shell
    profile is diagnosable rather than looking like a hard-coded path
    mistake (#326).
    """
    if env_var:
        return f"{env_var} points to {path}, which {reason}; unset it or fix the path"
    return default


def read_config_bytes(path: Path, *, env_var: str | None = None) -> bytes:
    """Read *path*, raising :class:`ConfigError` on any problem."""
    try:
        return path.read_bytes()
    except FileNotFoundError as exc:
        raise ConfigError(
            _config_error_message(
                path, env_var, reason="does not exist", default=f"Config file not found: {path}"
            )
        ) from exc
    except IsADirectoryError as exc:
        raise ConfigError(
            _config_error_message(
                path,
                env_var,
                reason="is a directory, not a file",
                default=f"Config path is a directory, not a file: {path}",
            )
        ) from exc
    except OSError as exc:
        detail = exc.strerror or str(exc)
        raise ConfigError(
            _config_error_message(
                path,
                env_var,
                reason=f"could not be read ({detail})",
                default=f"Config file could not be read: {path} ({detail})",
            )
        ) from exc


def parse_config_bytes(
    path: Path, data: bytes, *, env_var: str | None = None
) -> dict[str, Any]:
    """Parse *data*, read from *path*, as a JSON object; :class:`ConfigError` if not."""
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ConfigError(
            _config_error_message(
                path,
                env_var,
                reason="is not valid UTF-8 text",
                default=f"Config file is not valid UTF-8 text: {path}",
            )
        ) from exc

    try:
        raw = json.loads(text)
    except json.JSONDecodeError as exc:
        reason = f"is not valid JSON: {exc.msg} (line {exc.lineno}, column {exc.colno})"
        raise ConfigError(
            _config_error_message(path, env_var, reason=reason, default=f"Config file {path} {reason}")
        ) from exc

    if not isinstance(raw, dict):
        found = _JSON_ROOT_NAMES.get(type(raw), "a non-object value")
        reason = f"must contain a JSON object at the root; found {found}"
        raise ConfigError(
            _config_error_message(
                path, env_var, reason=reason, default=f"Config file {path} {reason}."
            )
        )
    return raw


def _load_json_file(path: Path, *, env_var: str | None = None) -> dict[str, Any]:
    """Read *path* as a JSON object, raising :class:`ConfigError` on any problem."""
    return parse_config_bytes(path, read_config_bytes(path, env_var=env_var), env_var=env_var)


def discover_project_config(cwd: Path | None = None) -> Path | None:
    """The project config file in *cwd* (default: the working directory), if any."""
    base = cwd or Path.cwd()
    return _first_existing([base / name for name in DEFAULT_CONFIG_FILENAMES])


def project_config_status(path: Path) -> ProjectConfigStatus:
    """Whether a discovered project config at *path* may be applied."""
    return ProjectConfigStatus(
        path, check_trust(path, read_config_bytes(path), store_path=trust_store_path())
    )


def find_config_path(
    *,
    explicit_path: Path | None,
    cwd: Path | None = None,
) -> Path | None:
    """
    Resolution order:
      1) explicit_path (if provided)
      2) env var CIRCUITRY_CONFIG (if set)
      3) cwd / default filenames, if trusted (see :mod:`.config_trust`)
      4) global ~/.config/circuitry/config.json
    """
    if explicit_path:
        return explicit_path

    env = os.getenv("CIRCUITRY_CONFIG")
    if env:
        return Path(env)

    found = discover_project_config(cwd)
    if found:
        try:
            if project_config_status(found).applied:
                return found
        except ConfigError:
            # Unreadable and undiscoverable-as-trusted: treat it the same as
            # untrusted rather than handing back a file callers can't load.
            pass

    if GLOBAL_CONFIG_PATH.exists() and GLOBAL_CONFIG_PATH.is_file():
        return GLOBAL_CONFIG_PATH

    return None


def _refuse_wrong_plugins(data: Mapping[str, Any], files: str) -> None:
    """Here, and not where one file is read: a global config that can't be read is passed
    over as a whole, and the runs would go on without the model that is set in it."""
    plugins = data.get("plugins") or []
    if not isinstance(plugins, list) or not all(isinstance(it, str) for it in plugins):
        raise ConfigError(
            f"{files}: 'plugins' has something in it that isn't the name of a module. A "
            "recorder with its settings goes into runtime.record_to."
        )


def load_config(path: Path | None) -> CircuitryConfig:
    if not path:
        return CircuitryConfig()

    data = _load_json_file(path)
    _refuse_wrong_plugins(data, str(path))
    return CircuitryConfig.from_dict(data)


def _apply_env_vars(d: dict[str, Any]) -> dict[str, Any]:
    """Overlay environment variable overrides onto a config dict."""
    result = dict(d)

    env_model = os.getenv("CIRCUITRY_MODEL")
    if env_model:
        result["default_model"] = env_model

    env_adapter = os.getenv("CIRCUITRY_ADAPTER")
    if env_adapter:
        result["default_adapter"] = env_adapter

    env_url = os.getenv("CIRCUITRY_ADAPTER_URL")
    if env_url:
        adapter_name = result.get("default_adapter") or "ollama"
        runtime = dict(result.get("runtime") or {})
        adapters = dict(runtime.get("adapters") or {})
        adapter_cfg = dict(adapters.get(adapter_name) or {})
        adapter_cfg["base_url"] = env_url
        adapters[adapter_name] = adapter_cfg
        runtime["adapters"] = adapters
        result["runtime"] = runtime

    env_comfyui_url = os.getenv("CIRCUITRY_COMFYUI_URL")
    if env_comfyui_url:
        runtime = dict(result.get("runtime") or {})
        plugins = dict(runtime.get("plugins") or {})
        comfyui_cfg = dict(plugins.get("comfyui") or {})
        comfyui_cfg["base_url"] = env_comfyui_url
        plugins["comfyui"] = comfyui_cfg
        runtime["plugins"] = plugins
        result["runtime"] = runtime

    # Only the server: allow_remote and api_key_env stay in config, so a
    # remote URL from here is still refused unless config allows it.
    env_systemone_url = os.getenv("CIRCUITRY_SYSTEMONE_URL")
    if env_systemone_url:
        runtime = dict(result.get("runtime") or {})
        plugins = dict(runtime.get("plugins") or {})
        systemone_cfg = dict(plugins.get("systemone") or {})
        systemone_cfg["base_url"] = env_systemone_url
        plugins["systemone"] = systemone_cfg
        runtime["plugins"] = plugins
        result["runtime"] = runtime

    # Allowlist env vars override config.json values. Unset env var → leave
    # whatever the config layer produced. Set env var → overlay (including
    # empty-string lockdown).
    for env_key, cfg_key in (
        ("CIRCUITRY_ENABLED_ADAPTERS", "enabled_adapters"),
        ("CIRCUITRY_ENABLED_PLUGINS", "enabled_plugins"),
        ("CIRCUITRY_ENABLED_TOOLS", "enabled_tools"),
    ):
        raw = os.getenv(env_key)
        if raw is None:
            continue
        result[cfg_key] = [item.strip() for item in raw.split(",") if item.strip()]

    env_environment = os.getenv("CIRCUITRY_ENVIRONMENT")
    if env_environment:
        result["environment"] = env_environment

    env_trust = os.getenv("CIRCUITRY_TRUST_ORCHESTRATION_RUNTIME")
    if env_trust is not None and env_trust.strip():
        result["trust_orchestration_runtime"] = env_trust.strip().lower() in (
            "1", "true", "yes", "on",
        )

    return result


def _applied_env_vars() -> list[str]:
    """The CONFIG_ENV_VARS :func:`_apply_env_vars` actually overlays right now.

    An allowlist variable applies whenever it is set (empty means lockdown);
    the rest only when non-empty.
    """
    return [
        name
        for name in CONFIG_ENV_VARS
        if (
            os.getenv(name) is not None
            if name.startswith("CIRCUITRY_ENABLED_")
            else os.getenv(name)
        )
    ]


@dataclass(frozen=True)
class UserEnvResult:
    """What :func:`load_user_env` did with the user's private ``.env``.

    ``supplied``/``skipped``/``invalid`` carry variable *names* only —
    never values, so a caller (``cof doctor``) can report them verbatim.
    """

    path: Path
    loaded: bool
    supplied: tuple[str, ...] = ()
    skipped: tuple[str, ...] = ()
    invalid: tuple[str, ...] = ()
    warning: str | None = None


def _user_env_path() -> Path:
    """The private ``.env`` ``cof setup`` writes, next to the global config."""
    return GLOBAL_CONFIG_DIR / ".env"


#: The most recent :func:`load_user_env` call's result, for ``cof doctor`` to
#: report — a CLI invocation's root callback loads the file once, before
#: `doctor` (or any other subcommand) runs in the same process, so `doctor`
#: reads what actually happened rather than recomputing it (which would see
#: every variable as already-set and misreport it as "skipped").
_last_user_env_result: UserEnvResult | None = None


def last_user_env_result() -> UserEnvResult | None:
    """The result of the most recent :func:`load_user_env` call in this
    process, or ``None`` if it has not run yet."""
    return _last_user_env_result


def load_user_env() -> UserEnvResult:
    """Load the global ``.env`` (the file ``cof setup`` writes) into ``os.environ``.

    Every host entry point (the ``cof`` CLI, the TUI, the MCP server, the REST
    trigger service) calls this once at startup, before config resolution.
    Only this one private file is ever loaded — never a ``.env`` in the
    working directory or a document's directory, and never by
    ``circuitry.api``, whose embedding program owns its own environment.

    A variable already set in the real environment always wins (``override``
    semantics), and a file not owned by the current user, or writable by
    group or others, is refused rather than loaded (one warning naming the
    fix). A file merely *readable* by group or others is still loaded, with
    the same warning ``cof doctor`` already prints for that case.

    An entry whose key is empty, or whose key contains ``=`` or a NUL byte,
    or whose value contains a NUL byte, can never be set with
    ``os.environ[key] = value`` (it raises ``ValueError``); such an entry is
    skipped with one warning naming only the key (never the value), and the
    rest of the file still loads (#473). Electricity's own port of this
    loader prints the identical line.

    ``dotenv`` is imported lazily here, not at module import time, to keep
    the CLI's lazy-import startup budget (#321).
    """
    global _last_user_env_result
    path = _user_env_path()
    try:
        st = path.stat()
    except OSError:
        _last_user_env_result = UserEnvResult(path=path, loaded=False)
        return _last_user_env_result

    mode = stat.S_IMODE(st.st_mode)
    # POSIX ownership/mode bits are meaningless on Windows (`os.getuid` does
    # not exist there, and files commonly report a permissive mode like
    # 0o666 regardless of any real ACL) — skip the ownership/writability
    # refusal and just load the file.
    if hasattr(os, "getuid"):
        owned_by_user = st.st_uid == os.getuid()
        group_or_other_writable = bool(mode & 0o022)
        if not owned_by_user or group_or_other_writable:
            unsafe_warning = (
                f"{path} is not safe to load (owner mismatch or group/world-writable, "
                f"mode {oct(mode)}); refusing to load it. Run 'chmod 600 {path}' and "
                "check its ownership."
            )
            logger.warning(unsafe_warning)
            _last_user_env_result = UserEnvResult(path=path, loaded=False, warning=unsafe_warning)
            return _last_user_env_result

    warning: str | None = None
    if hasattr(os, "getuid") and mode & 0o077:
        warning = f"{path} is mode {oct(mode)} (group/world-readable); run 'chmod 600 {path}'."
        logger.warning(warning)

    from dotenv import dotenv_values

    try:
        values = dotenv_values(path)
    except (OSError, UnicodeDecodeError) as exc:
        unreadable_warning = f"{path} could not be read ({exc.__class__.__name__}); skipping it."
        logger.warning(unreadable_warning)
        _last_user_env_result = UserEnvResult(path=path, loaded=False, warning=unreadable_warning)
        return _last_user_env_result

    supplied: list[str] = []
    skipped: list[str] = []
    invalid: list[str] = []
    for key, value in values.items():
        if key in os.environ:
            skipped.append(key)
            continue
        if value is None:
            continue
        if not key or "=" in key or "\x00" in key or "\x00" in value:
            invalid_warning = (
                f"{path}: skipping {key!r}: not a valid environment variable name or value."
            )
            logger.warning(invalid_warning)
            invalid.append(key)
            continue
        os.environ[key] = value
        supplied.append(key)

    _last_user_env_result = UserEnvResult(
        path=path,
        loaded=True,
        supplied=tuple(supplied),
        skipped=tuple(skipped),
        invalid=tuple(invalid),
        warning=warning,
    )
    return _last_user_env_result


def _narrow_allowlists(
    merged: dict[str, Any],
    *,
    global_config: dict[str, Any],
    project_config: dict[str, Any],
    project_path: Path,
) -> dict[str, Any]:
    """Keep a discovered project config from widening a global allowlist.

    For each ``enabled_*`` list the global config set, the project may only
    narrow it: a project list is intersected with the global one, and a
    project ``null`` (or a missing key) leaves the global list in force.
    Without this, a cloned repo's ``circuitry.config.json`` could re-open
    everything the machine's owner locked down.
    """
    result = dict(merged)
    for key in _ALLOWLIST_KEYS:
        lowercase = key != "enabled_plugins"
        global_list = _normalize_allowlist(global_config.get(key), lowercase=lowercase)
        if global_list is None or key not in project_config:
            continue
        project_list = _normalize_allowlist(project_config.get(key), lowercase=lowercase)
        if project_list is None:
            logger.warning(
                "Project config %s cannot re-open %s; keeping the global list %s.",
                project_path, key, global_list,
            )
            result[key] = global_list
            continue
        widened = [name for name in project_list if name not in global_list]
        if widened:
            logger.warning(
                "Project config %s cannot widen %s beyond the global list; "
                "ignoring %s.",
                project_path, key, widened,
            )
        result[key] = [name for name in project_list if name in global_list]
    return result


def resolve_config(
    *,
    explicit_path: Path | None = None,
    cwd: Path | None = None,
) -> CircuitryConfig:
    """
    Build a fully-resolved CircuitryConfig by layering:

    1. Sane defaults (lowest priority)
    2. Global config (~/.config/circuitry/config.json)
    3. Project-local config (circuitry.config.json / config.json in cwd)
    4. Explicit --config path, or CIRCUITRY_CONFIG (if either is set —
       replaces #2 and #3 entirely, does not layer on top of them)
    5. Environment variables (CIRCUITRY_MODEL, CIRCUITRY_ADAPTER,
       CIRCUITRY_ADAPTER_URL, CIRCUITRY_COMFYUI_URL, CIRCUITRY_SYSTEMONE_URL,
       CIRCUITRY_ENABLED_*, CIRCUITRY_ENVIRONMENT)

    Each layer deep-merges onto the previous, with two exceptions. A project
    config *discovered* in cwd applies only if the user trusted it
    (``cof trust``) or ``CIRCUITRY_TRUST_PROJECT_CONFIG`` is set; otherwise
    it is skipped and the result's ``project_config`` says why. And, when it
    does apply, it may narrow, but never widen, an allowlist the global
    config set (see :func:`_narrow_allowlists`). A file the caller named —
    ``--config`` or ``CIRCUITRY_CONFIG`` — is trusted as given.

    Every layer the resolution considered is recorded on the result's
    ``sources`` — including a discovered project file that was skipped,
    whose entry's ``note`` says why (see :class:`ConfigSource`), so the
    ``Config:`` line explains an absence as well as a presence.
    """
    merged = copy.deepcopy(SANE_DEFAULTS)
    built_in_model = merged.pop("default_model")
    sources: list[ConfigSource] = []
    project_config: ProjectConfigStatus | None = None

    env = os.getenv("CIRCUITRY_CONFIG") if not explicit_path else None

    if explicit_path or env:
        # An explicit file — --config or CIRCUITRY_CONFIG — skips global/
        # project discovery entirely and replaces them, same as
        # find_config_path's own resolution order; it does not layer on top
        # of the global config (#269 item 13 follow-up).
        local_path = explicit_path or Path(env)  # type: ignore[arg-type]
        local_kind: ConfigSourceKind = "--config" if explicit_path else "CIRCUITRY_CONFIG"
        file_config = _load_json_file(
            local_path, env_var=None if explicit_path else "CIRCUITRY_CONFIG"
        )
        merged = _deep_merge(merged, file_config)
        sources.append(ConfigSource(local_kind, str(local_path)))
    else:
        # Layer global config
        global_config: dict[str, Any] = {}
        if GLOBAL_CONFIG_PATH.exists() and GLOBAL_CONFIG_PATH.is_file():
            try:
                global_config = _load_json_file(GLOBAL_CONFIG_PATH)
                merged = _deep_merge(merged, global_config)
                sources.append(ConfigSource("global", str(GLOBAL_CONFIG_PATH)))
            except (json.JSONDecodeError, ValueError, OSError) as exc:
                logger.warning("Skipping malformed global config %s: %s", GLOBAL_CONFIG_PATH, exc)

        # Layer project-local config (discovered, not named by --config/
        # CIRCUITRY_CONFIG — those are handled above, before global layers)
        discovered_path = discover_project_config(cwd)

        if discovered_path and discovered_path.exists():
            try:
                data = read_config_bytes(discovered_path)
                project_config = ProjectConfigStatus(
                    discovered_path,
                    check_trust(discovered_path, data, store_path=trust_store_path()),
                )
                applied = project_config.applied
                note = TRUST_STATE_LABELS[project_config.trust]
                if applied:
                    local_config = parse_config_bytes(discovered_path, data)
                    merged = _deep_merge(merged, local_config)
                    merged = _narrow_allowlists(
                        merged,
                        global_config=global_config,
                        project_config=local_config,
                        project_path=discovered_path,
                    )
                # Listed even when skipped: a discovered-but-untrusted file
                # explains its own absence on the `Config:` line.
                sources.append(ConfigSource("project", str(discovered_path), note))
            except (json.JSONDecodeError, ValueError, OSError) as exc:
                logger.warning("Skipping malformed project config %s: %s", discovered_path, exc)

    # Environment variables always overlay on top
    merged = _apply_env_vars(merged)
    sources.extend(ConfigSource("env", name) for name in _applied_env_vars())
    nobody_chose_a_model = "default_model" not in merged
    if nobody_chose_a_model:
        merged["default_model"] = built_in_model

    found = replace(
        CircuitryConfig.from_dict(merged),
        default_model_is_built_in=nobody_chose_a_model,
        project_config=project_config,
        sources=tuple(sources),
    )
    _refuse_wrong_plugins(merged, config_files(found))
    return found
