"""Environment and file diagnostics behind the Doctor, Settings and Validate views.

Pure data — nothing here imports Textual — so the logic is testable without a
terminal and the screens stay presentation-only. Every function drives the same
code path the matching `cof` subcommand uses, so the TUI can never disagree with
the CLI about whether a machine is healthy or a file is valid.

Three groups live here:

``check_targets`` / ``run_check``
    The preflight walk, split into "what is going to be checked" (instant, so a
    view can paint one row per extension immediately) and "check this one
    thing" (slow — some ``check()`` implementations probe the network — so the
    view runs it in a worker and fills the row in when it lands).
``settings_rows``
    :func:`~circuitry.cli.effective_settings.resolve_effective_settings`
    flattened to one row per value, each carrying the layer it came from and
    passed through :func:`~circuitry.cli.redaction.redact` first.
``validate_report``
    Every gate ``cof check`` runs, evaluated *independently*. The CLI returns at
    the first gate that trips; a person staring at a broken file wants the whole
    list, so schema, compile, cycle and preflight problems are all collected.
"""

from __future__ import annotations

import json
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal, Protocol

from ..adapters import build_adapter
from ..adapters.factory import ADAPTER_REGISTRY, alias_names
from ..cli import runtime_shim
from ..cli.allowlist import check_allowlist
from ..cli.config import CircuitryConfig, resolve_config
from ..cli.config_trust import TRUST_PROJECT_CONFIG_ENV
from ..cli.effective_settings import (
    EffectiveSettings,
    orchestration_host_setting_warnings,
    resolve_effective_settings,
)
from ..cli.library_sources import LibraryRegistry, LibrarySourceError
from ..cli.orchestration_loader import load_orchestration_file
from ..cli.redaction import redact
from ..core.compiler import compile_orchestration
from ..core.cycle_check import detect_cycles
from ..core.document_check import (
    schema_error_sort_key,
    unknown_key_errors,
    unknown_key_warnings,
)
from ..core.lint import lint_orchestration, prompt_file_warnings
from ..core.prompt_files import document_folder
from ..core.runtime_plugins import load_plugins
from ..core.tool_param_check import tool_param_findings
from ..plugins.factory import PLUGIN_REGISTRY, build_plugin
from ..preflight import CheckResult, call_check
from ..python_libraries import how_to_add
from ..recorders.kinds import is_enabled
from ..recorders.old_form import each_once
from ..recorders.record_to import check_recorder, not_enabled, read_record_to

__all__ = [
    "CATEGORIES",
    "ISSUE_KINDS",
    "CheckTarget",
    "Diagnostics",
    "DiagnosticsSource",
    "ExtensionCheck",
    "SettingRow",
    "ValidationIssue",
    "ValidationReport",
    "check_targets",
    "config_file_rows",
    "load_diagnostics",
    "next_step",
    "next_steps",
    "run_check",
    "run_checks",
    "settings_rows",
    "validate_report",
]

#: Extension categories, in the order the Doctor view lists them.
CATEGORIES: tuple[str, ...] = ("adapter", "tool", "recorder")

CATEGORY_LABELS: dict[str, str] = {
    "adapter": "Adapters",
    "tool": "Tools",
    "recorder": "Recorders",
}

CATEGORY_NOUNS: dict[str, tuple[str, str]] = {
    "adapter": ("adapter", "adapters"),
    "tool": ("tool", "tools"),
    "recorder": ("recorder", "recorders"),
}


def counted(count: int, category: str) -> str:
    """``1 adapter`` / ``3 adapters`` — counts read badly when pluralised wrong."""
    singular, plural = CATEGORY_NOUNS[category]
    return f"{count} {singular if count == 1 else plural}"

#: Outcome of one extension check. ``checking`` is the pre-result placeholder
#: the view paints while the worker is still running.
CheckState = Literal["checking", "ok", "deferred", "missing", "error"]

STATE_LABELS: dict[str, str] = {
    "checking": "checking…",
    "ok": "ok",
    "deferred": "deferred",
    "missing": "missing deps",
    "error": "error",
}


def next_step(item: str) -> str:
    """Translate one ``missing`` item into a sentence telling you what to do.

    The grammar is the one :class:`~circuitry.preflight.CheckResult` documents
    (``env:``/``binary:``/``library:``/``host:``). Anything that does not match
    is echoed back rather than dropped — an unknown prefix is still information.
    """
    kind, separator, rest = item.partition(":")
    rest = rest.strip()
    if not separator or not rest:
        return f"Resolve: {item}"
    if kind == "env":
        return f"Set the {rest} environment variable, then re-run the check."
    if kind == "binary":
        return f"Install {rest} and make sure it is on your PATH."
    if kind == "library":
        return how_to_add(rest)
    if kind == "host":
        return f"Start the service at {rest}, or point the config at a host that is up."
    return f"Resolve: {item}"


def next_steps(missing: Sequence[str]) -> tuple[str, ...]:
    """:func:`next_step` of each, but one for all the libraries: one command adds them."""
    libraries = [item for item in missing if item.startswith("library:")]
    steps = [next_step(item) for item in missing if item not in libraries]
    if libraries:
        steps.insert(0, how_to_add(*(item.removeprefix("library:") for item in libraries)))
    return tuple(steps)


@dataclass(frozen=True)
class CheckTarget:
    """One extension that is going to be checked."""

    category: str
    name: str

    @property
    def label(self) -> str:
        """``adapter:ollama`` — the same label preflight uses in its errors."""
        return f"{self.category}:{self.name}"

    @property
    def slug(self) -> str:
        """DOM-id-safe form of :attr:`label`."""
        return "".join(c if c.isalnum() else "-" for c in self.label)


@dataclass(frozen=True)
class ExtensionCheck:
    """Result of checking one extension, plus what to do about it."""

    target: CheckTarget
    state: CheckState = "checking"
    missing: tuple[str, ...] = ()
    message: str | None = None

    @property
    def ok(self) -> bool:
        return self.state in ("ok", "deferred")

    @property
    def pending(self) -> bool:
        return self.state == "checking"

    @property
    def next_steps(self) -> tuple[str, ...]:
        """What to do about each missing dependency, in sentences."""
        return next_steps(self.missing)

    @property
    def detail(self) -> str:
        """One line of detail: the next steps if any, else the message."""
        steps = self.next_steps
        if steps:
            return " ".join(steps)
        return self.message or "—"

    def line(self) -> str:
        """Full row text: ``name  status — detail``."""
        return f"{self.target.name}  {STATE_LABELS[self.state]} — {self.detail}"


def _allowed_or_compiled(allowed: list[str] | None, compiled: Any) -> list[str]:
    """Allowlisted names when one is configured, else everything compiled in."""
    if allowed is None:
        return sorted(compiled)
    return sorted(allowed)


def check_targets(config: CircuitryConfig) -> tuple[CheckTarget, ...]:
    """Every extension ``cof doctor`` would check, in display order.

    Cheap by design: enumerating names touches no network and builds nothing,
    so a view can render the full row list before a single ``check()`` runs.
    """
    targets: list[CheckTarget] = [
        CheckTarget("adapter", name)
        for name in _allowed_or_compiled(
            config.enabled_adapters, [*ADAPTER_REGISTRY, *alias_names(config.runtime)]
        )
    ]
    targets += [
        CheckTarget("tool", name)
        for name in _allowed_or_compiled(config.enabled_tools, PLUGIN_REGISTRY.keys())
    ]
    record_to = read_record_to(config.runtime)
    targets += [CheckTarget("recorder", entry.label) for entry in record_to.entries]
    # (One that can't be read has no kind to call it by.)
    targets += [CheckTarget("recorder", str(error.path)) for error in record_to.errors]
    targets += [CheckTarget("recorder", name) for name in each_once(config.plugins, record_to)[0]]
    return tuple(targets)


def _from_result(target: CheckTarget, result: CheckResult) -> ExtensionCheck:
    """Map a :class:`~circuitry.preflight.CheckResult` onto an ExtensionCheck."""
    if result.ok:
        return ExtensionCheck(target, "ok", (), result.message)
    return ExtensionCheck(
        target, "missing", tuple(result.missing or ()), result.message
    )


def run_check(target: CheckTarget, config: CircuitryConfig) -> ExtensionCheck:
    """Build ``target`` and call its ``check()``. Slow: may hit the network.

    Mirrors ``cof doctor``'s classification exactly: an adapter that can only be
    built with a runtime-injected handler is *deferred* rather than broken, an
    unknown or unloadable extension is an *error*, and everything else is
    whatever ``check()`` said.
    """
    runtime = config.runtime or {}
    if target.category == "adapter":
        try:
            adapter = build_adapter(adapter_name=target.name, runtime=runtime)
        except RuntimeError as exc:
            return ExtensionCheck(target, "deferred", (), f"runtime-injected: {exc}")
        except ValueError as exc:
            return ExtensionCheck(target, "error", (), str(exc))
        return _from_result(target, call_check(adapter))

    if target.category == "tool":
        try:
            tool = build_plugin(plugin_name=target.name, runtime=runtime)
        except (RuntimeError, ValueError) as exc:
            return ExtensionCheck(target, "error", (), str(exc))
        return _from_result(target, call_check(tool))

    record_to = read_record_to(runtime)
    wrong = [error for error in record_to.errors if error.path == target.name]
    if wrong:
        return ExtensionCheck(target, "error", (), " ".join(wrong))
    entry = next((it for it in record_to.entries if it.label == target.name), None)
    if entry is not None:
        if not is_enabled(entry.module, config.enabled_plugins):
            return ExtensionCheck(target, "error", (), not_enabled(entry))
        return _from_result(target, check_recorder(entry, runtime))
    for load_result in load_plugins([target.name], allowed=config.enabled_plugins):
        if load_result.plugin is None:
            return ExtensionCheck(target, "error", (), f"load failed: {load_result.error}")
        return _from_result(target, call_check(load_result.plugin))
    return ExtensionCheck(target, "error", (), "the recorder was not loaded")


def run_checks(config: CircuitryConfig) -> tuple[ExtensionCheck, ...]:
    """Check every target serially. Convenience for non-interactive callers."""
    return tuple(run_check(target, config) for target in check_targets(config))


@dataclass(frozen=True)
class SettingRow:
    """One effective setting: its value and the layer it came from."""

    key: str
    value: str
    source: str

    def line(self) -> str:
        return f"{self.key}  {self.value}  (from {self.source})"


def _format_value(value: Any) -> str:
    if value is None:
        return "—"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, str):
        return value or "—"
    if isinstance(value, (list, tuple)):
        return ", ".join(_format_value(item) for item in value) if value else "—"
    return json.dumps(value, sort_keys=True, default=str)


def _flatten(prefix: str, value: Any) -> list[tuple[str, Any]]:
    """Flatten nested dicts to dotted keys; anything else is a leaf."""
    if not isinstance(value, dict) or not value:
        return [(prefix, value)]
    rows: list[tuple[str, Any]] = []
    for key in sorted(value, key=str):
        rows.extend(_flatten(f"{prefix}.{key}", value[key]))
    return rows


def settings_rows(effective: EffectiveSettings) -> tuple[SettingRow, ...]:
    """One row per effective value, redacted, tagged with its source layer.

    ``runtime`` is flattened to dotted keys so a nested credential shows up as
    its own row — and, having gone through :func:`redact`, shows up as the
    redaction sentinel rather than the secret.
    """
    sources = effective.sources
    rows = [
        SettingRow("model", _format_value(redact(effective.model)), sources.get("model", "default")),
        SettingRow(
            "adapter",
            _format_value(redact(effective.adapter)),
            sources.get("adapter", "default"),
        ),
        SettingRow(
            "plugins",
            _format_value(redact(list(effective.plugins))),
            sources.get("plugins", "default"),
        ),
    ]
    runtime_source = sources.get("runtime", "default")
    safe_runtime = redact(effective.runtime or {})
    if not safe_runtime:
        rows.append(SettingRow("runtime", "—", runtime_source))
    else:
        rows += [
            SettingRow(key, _format_value(value), runtime_source)
            for key, value in _flatten("runtime", safe_runtime)
        ]
    return tuple(rows)


def config_file_rows(config: CircuitryConfig) -> tuple[SettingRow, ...]:
    """The project config discovered in cwd and its trust state, if there was one.

    A skipped file names the command that applies it, so the Doctor and
    Settings views explain why none of its values show up below.
    """
    project_config = config.project_config
    if project_config is None:
        return ()
    source = TRUST_PROJECT_CONFIG_ENV if project_config.trust == "env" else "trust store"
    return (SettingRow("project config", project_config.report(), source),)


#: Validation gates, in the order they run. ``load`` is a hard stop: nothing
#: else can be evaluated when the file will not parse.
ISSUE_KINDS: tuple[str, ...] = ("load", "schema", "allowlist", "compile", "cycle", "rules", "preflight")

KIND_LABELS: dict[str, str] = {
    "load": "Load",
    "schema": "Schema",
    "allowlist": "Allowlist",
    "compile": "Compile",
    "cycle": "Cycle",
    "rules": "Rules",
    "preflight": "Preflight",
}


@dataclass(frozen=True)
class ValidationIssue:
    """One problem found in an orchestration file."""

    kind: str
    message: str
    location: str | None = None
    hints: tuple[str, ...] = ()

    def line(self) -> str:
        where = f"{self.location}: " if self.location else ""
        return f"{where}{self.message}"


@dataclass(frozen=True)
class ValidationReport:
    """Result of validating one file: every gate's findings, not just the first."""

    path: Path
    issues: tuple[ValidationIssue, ...] = ()
    #: Gates that could not run (no config supplied, jsonschema absent, ...).
    skipped: tuple[str, ...] = ()
    #: Advisory lint (deprecated aliases, type-keyword names). Deliberately
    #: outside :attr:`issues` — a warned-about file is still a valid file.
    warnings: tuple[str, ...] = ()

    @property
    def ok(self) -> bool:
        return not self.issues

    def of_kind(self, kind: str) -> tuple[ValidationIssue, ...]:
        return tuple(issue for issue in self.issues if issue.kind == kind)

    def kinds(self) -> tuple[str, ...]:
        """Kinds that produced at least one issue, in pipeline order."""
        return tuple(kind for kind in ISSUE_KINDS if self.of_kind(kind))


def _preflight_message(result: CheckResult) -> str:
    """Human phrasing of a failed preflight check (the raw list is for hints)."""
    parts = []
    if result.missing:
        parts.append("missing " + ", ".join(result.missing))
    if result.message:
        parts.append(result.message)
    return " — ".join(parts) or "not ready"


def _schema_location(error: Any) -> str | None:
    path = getattr(error, "absolute_path", None)
    if not path:
        return None
    return "/" + "/".join(str(part) for part in path)


def validate_report(
    path: Path,
    *,
    config: CircuitryConfig | None = None,
    skip_preflight: bool = False,
    trust_document: bool = False,
) -> ValidationReport:
    """Run every validation gate against ``path`` and collect all findings.

    ``cof check`` short-circuits at the first failing gate because it only needs
    an exit code. The view needs the whole picture, so each gate runs in its own
    ``try`` and a gate blowing up is reported as that gate's failure instead of
    aborting the rest.

    *trust_document* is ``cof check``'s: the file was named by path, so its
    warnings carry the notice naming the host settings a run would apply
    rather than the ones it would ignore.
    """
    # Same cache-path override `runtime_shim.validate()` applies (#343): a
    # path inside a library source's own cache directory is fetched content,
    # so this view must not report "Applied host settings" for a document a
    # real run would limit.
    try:
        library_registry = LibraryRegistry.from_runtime(
            config.runtime if config is not None else None
        )
    except LibrarySourceError:
        library_registry = LibraryRegistry.default()
    trust_document = runtime_shim.effective_document_trust(
        trust_document, path, library_registry
    )

    issues: list[ValidationIssue] = []
    skipped: list[str] = []

    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        return ValidationReport(path, (ValidationIssue("load", str(exc)),))
    if not text.strip():
        return ValidationReport(path, (ValidationIssue("load", "Orchestration file is empty."),))

    try:
        orch = load_orchestration_file(path)
    except Exception as exc:
        return ValidationReport(path, (ValidationIssue("load", str(exc)),))
    if not isinstance(orch, dict):
        return ValidationReport(
            path,
            (ValidationIssue("load", f"Expected a mapping at the top level, got {type(orch).__name__}."),),
        )

    warnings = (
        tuple(config.resolution_warnings() if config is not None else ())
        + tuple(lint_orchestration(orch))
        + tuple(unknown_key_warnings(orch))
        + tuple(
            orchestration_host_setting_warnings(
                orch,
                config or CircuitryConfig(),
                trust_document=trust_document,
                document_name=path.name,
            )
        )
    )

    # A near-miss key is the likelier cause of whatever the schema says next.
    issues += [ValidationIssue("schema", message) for message in unknown_key_errors(orch)]

    schema = runtime_shim.load_schema()
    if schema is None:
        skipped.append("schema")
    else:
        # Only reachable when the schema loaded, which means jsonschema imported.
        import jsonschema

        validator = jsonschema.Draft7Validator(schema)
        issues += [
            ValidationIssue("schema", error.message, _schema_location(error))
            for error in sorted(
                validator.iter_errors(orch), key=lambda err: schema_error_sort_key(orch, err)
            )
        ]

    if config is None:
        skipped.append("allowlist")
    else:
        try:
            issues += [
                ValidationIssue("allowlist", message)
                for message in check_allowlist(orch=orch, config=config, root_path=path)
            ]
        except Exception as exc:
            issues.append(ValidationIssue("allowlist", str(exc)))

    _root_def = None
    try:
        from ..cli.library_sources import confinement_root_for_document

        _document_dir = document_folder(path)
        _confinement_root = confinement_root_for_document(
            path,
            _document_dir,
            library_registry=library_registry,
            is_cache_path=library_registry.is_cache_path(path),
        )
        _root_def = compile_orchestration(
            orch=orch,
            root_name="prime",
            document_dir=_document_dir,
            confinement_root=_confinement_root,
            trusted=trust_document or (config is not None and config.trust_orchestration_runtime),
        )
    except Exception as exc:
        issues.append(ValidationIssue("compile", str(exc)))
    else:
        from ..core.prompt_compose import tree_sibling_warnings

        warnings = warnings + tuple(
            tree_sibling_warnings(
                orch,
                document_dir=_document_dir,
                confinement_root=_confinement_root,
                declared=_root_def.prompts,
            )
        )
        warnings += tuple(
            prompt_file_warnings(
                orch, document_dir=_document_dir, confinement_root=_confinement_root
            )
        )
        param_findings = tool_param_findings(orch)
        issues += [ValidationIssue("compile", error) for error in param_findings.errors]
        warnings += tuple(param_findings.warnings)

    try:
        cycle = detect_cycles(
            orch,
            root_path=path,
            runtime=(config.runtime if config is not None else None),
        )
    except Exception as exc:
        issues.append(ValidationIssue("cycle", str(exc)))
    else:
        if cycle is not None:
            issues.append(ValidationIssue("cycle", " → ".join(cycle)))

    if orch.get("rules") and _root_def is not None and not issues:
        from ..core.document_rules import prove_rules, rule_errors

        where: dict[str, Any] = {
            "root_path": path,
            "runtime": config.runtime if config is not None else None,
        }
        try:
            errors = rule_errors(orch, **where)
            issues += [ValidationIssue("rules", error) for error in errors]
            if not errors:
                proven = prove_rules(orch, _root_def, **where)
                issues += [
                    ValidationIssue("rules", each.sentence, each.place) for each in proven.broken
                ]
                warnings += tuple(each.finding(path.name) for each in proven.undecided)
        except Exception as exc:
            issues.append(ValidationIssue("rules", str(exc)))

    if config is None or skip_preflight:
        skipped.append("preflight")
    else:
        try:
            of_a_run, _own = runtime_shim.runtime_of_a_run(
                orch,
                config,
                trusted=trust_document or config.trust_orchestration_runtime,
                document_name=path.name,
            )
            runtime = runtime_shim.preflight_runtime(config.runtime, of_a_run)
            results = runtime_shim.preflight(path, config, runtime=runtime)
        except Exception as exc:
            issues.append(ValidationIssue("preflight", str(exc)))
        else:
            document_adapter = orch.get("adapter")
            hard_results, soft_results = runtime_shim.classify_preflight_results(
                path,
                results,
                runtime,
                run_adapter=(
                    document_adapter.strip()
                    if isinstance(document_adapter, str) and document_adapter.strip()
                    else config.default_adapter
                ),
            )
            issues += [
                ValidationIssue(
                    "preflight",
                    _preflight_message(result),
                    label,
                    next_steps(result.missing or ()),
                )
                for label, result in hard_results
                if not result.ok
            ]
            warnings = warnings + tuple(
                _preflight_message(result) for _label, result in soft_results
            )

    return ValidationReport(path, tuple(issues), tuple(skipped), warnings)


class DiagnosticsSource(Protocol):
    """What the Doctor and Settings views need from an environment.

    A Protocol rather than a concrete class so a test can hand a screen a
    fixture machine — a handful of canned results — instead of whatever the
    machine running the suite happens to have installed.
    """

    def targets(self) -> tuple[CheckTarget, ...]:
        """Everything that will be checked, known without checking anything."""
        ...

    def check(self, target: CheckTarget) -> ExtensionCheck:
        """Check one target. May be slow; callers run it off the UI thread."""
        ...

    def rows(self) -> tuple[SettingRow, ...]:
        """The effective settings, redacted, with source attribution."""
        ...

    def warnings(self) -> tuple[str, ...]:
        """Non-fatal problems resolving the environment itself — an untrusted
        discovered project config — for an on-screen notice distinct from a
        per-extension check result (#259)."""
        ...


@dataclass(frozen=True)
class Diagnostics:
    """The live environment: the real config, the real ``check()`` calls."""

    config: CircuitryConfig
    settings: EffectiveSettings

    def targets(self) -> tuple[CheckTarget, ...]:
        return check_targets(self.config)

    def check(self, target: CheckTarget) -> ExtensionCheck:
        return run_check(target, self.config)

    def rows(self) -> tuple[SettingRow, ...]:
        return config_file_rows(self.config) + settings_rows(self.settings)

    def warnings(self) -> tuple[str, ...]:
        return tuple(self.config.resolution_warnings())


def load_diagnostics(
    *,
    config_path: Path | None = None,
    orchestration_path: Path | None = None,
) -> Diagnostics:
    """Resolve the machine's config the way ``cof doctor`` resolves it
    (``resolve_config()``, the same layered SANE_DEFAULTS + global + project +
    env resolution every other surface uses — not the bare ``load_config()``
    that leaves ``None``/``None`` with no config file at all, #265 part 1).

    A *discovered* config that is missing or malformed degrades gracefully
    (``resolve_config`` logs and skips it, same as ``cof run``); an
    *explicitly* named ``config_path`` that is missing or malformed raises
    :class:`~circuitry.cli.config.ConfigError`, left to the caller to catch
    and show as an error in the view rather than letting it crash the whole
    app (#259).
    """
    resolved_cfg = resolve_config(explicit_path=config_path)
    orch: dict[str, Any] = {}
    if orchestration_path is not None:
        try:
            orch = load_orchestration_file(orchestration_path)
        except Exception:
            orch = {}
    return Diagnostics(
        config=resolved_cfg,
        settings=resolve_effective_settings(
            cfg=resolved_cfg, orch=orch, trust_document=orchestration_path is not None
        ),
    )
