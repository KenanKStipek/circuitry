from __future__ import annotations

import stat
from pathlib import Path
from typing import TYPE_CHECKING

import typer
from rich.markup import escape
from rich.table import Table

if TYPE_CHECKING:
    from ..adapters import build_adapter
    from ..adapters.factory import ADAPTER_REGISTRY
    from ..core.runtime_plugins import load_plugins
    from ..plugins.factory import PLUGIN_REGISTRY, build_plugin
    from ..preflight import CheckResult, call_check
from ..allowlist_gate import require_adapter
from ..default_models import UNCHOSEN_MODEL_KEY, model_argument
from ..output import ResilientConsole
from ..python_libraries import has_command
from ..recorders.kinds import is_enabled
from ..recorders.record_to import check_recorder, not_enabled
from .config import (
    GLOBAL_CONFIG_DIR,
    GLOBAL_CONFIG_PATH,
    UserEnvResult,
    describe_config_sources,
    find_config_path,
    last_user_env_result,
    resolve_config,
    trust_store_path,
    where_a_plugin_is_configured,
)
from .detect import detect_all
from .document_consent import enforce_consent
from .effective_settings import (
    old_form_warnings,
    recorders_of_a_run,
    resolve_effective_settings,
)
from .orchestration_loader import load_orchestration_file

console = ResilientConsole()

#: The effective model of an adapter that picks one itself.
_NO_MODEL = "— (the adapter's own)"


def _load_extension_registries() -> None:
    """Bind this module's adapter/plugin-registry names on first use.

    `register_doctor` runs at `cli.app` import time, but `cof doctor` is the
    only command that needs the full adapter/plugin registry (every adapter
    SDK, every tool) — real cost for diagnostics, wasted on `--help`/
    every other command. See the `TYPE_CHECKING` imports above for the
    static types.
    """
    if "build_adapter" in globals():
        return
    from ..adapters import build_adapter
    from ..adapters.factory import ADAPTER_REGISTRY
    from ..core.runtime_plugins import load_plugins
    from ..plugins.factory import PLUGIN_REGISTRY, build_plugin
    from ..preflight import call_check

    globals().update(
        build_adapter=build_adapter,
        ADAPTER_REGISTRY=ADAPTER_REGISTRY,
        load_plugins=load_plugins,
        PLUGIN_REGISTRY=PLUGIN_REGISTRY,
        build_plugin=build_plugin,
        call_check=call_check,
    )


def register_doctor(app: typer.Typer) -> None:
    @app.command("doctor", help="System diagnostics — check backends, config, and connectivity.")
    def doctor_cmd(
        config: Path | None = typer.Option(
            None,
            "--config",
            "-c",
            help="Path to config JSON (or use CIRCUITRY_CONFIG).",
        ),
        orchestration: Path | None = typer.Option(
            None,
            "--orch",
            help="Optional orchestration file to include in effective settings.",
        ),
        generate: bool = typer.Option(
            False, "--generate", help="Also run a tiny generate call to test the adapter."
        ),
    ) -> None:
        _load_extension_registries()
        cfg_path = find_config_path(explicit_path=config)
        # Layered the same way `cof run` resolves config (SANE_DEFAULTS under
        # whatever config file exists), not the bare `load_config` — otherwise
        # `doctor` reports `None`/`None` for a fresh install where `run` would
        # actually dispatch to the `ollama`/`llama3.1:8b` defaults (#265).
        resolved_cfg = resolve_config(explicit_path=config)

        orch_obj = {}
        trust_document = orchestration is not None
        of_library = False
        if orchestration:
            orch_obj = load_orchestration_file(orchestration)
            # A path inside a library source's own cache directory names the
            # same fetched content a library-name run already limits, so
            # `doctor --orch <cache-path> --generate` must not take that
            # document's own `runtime.adapters.<x>.base_url`/API-key settings
            # any more than `cof run` does (#343).
            from .library_sources import (
                LibraryRegistry,
                LibrarySourceError,
                build_registry,
            )
            from .runtime_shim import effective_document_trust

            try:
                library_registry = build_registry(cfg=resolved_cfg)
            except LibrarySourceError:
                library_registry = LibraryRegistry.default()
            trust_document = effective_document_trust(
                trust_document, orchestration, library_registry
            )
            of_library = library_registry.is_cache_path(orchestration)

        # `--orch` names a file by path: resolved as `cof run` would run it.
        effective = resolve_effective_settings(
            cfg=resolved_cfg, orch=orch_obj, trust_document=trust_document
        )

        table = Table(title="Circuitry · Doctor", show_lines=True)
        table.add_column("Check")
        table.add_column("Result", overflow="fold")

        # Config
        table.add_row("Config path", escape(str(cfg_path)) if cfg_path else "— (defaults)")
        # A discovered project source is listed here even when skipped for
        # lack of trust, with its trust state as part of the entry — see
        # ConfigSource.note — so there is one row for this, not two.
        table.add_row("Config sources", escape(describe_config_sources(resolved_cfg.sources)))
        for config_warning in resolved_cfg.resolution_warnings():
            table.add_row("Config warning", f"[yellow]WARN[/yellow] {escape(str(config_warning))}")
        table.add_row(
            "Effective adapter",
            f"{escape(str(effective.adapter))} (source: {escape(str(effective.sources.get('adapter')))})",
        )
        table.add_row(
            "Effective model",
            f"{escape(str(effective.model or _NO_MODEL))} (source: {escape(str(effective.sources.get('model')))})",
        )
        for secret_path in (GLOBAL_CONFIG_PATH, GLOBAL_CONFIG_DIR / ".env"):
            warning = _insecure_mode_warning(secret_path)
            if warning:
                table.add_row("Secrets file mode", f"[yellow]WARN[/yellow] {escape(str(warning))}")
        table.add_row("User .env", _describe_user_env(last_user_env_result()))

        # Backend detection
        ollama_url = resolved_cfg.runtime.get("adapters", {}).get("ollama", {}).get("base_url", "http://localhost:11434")
        comfyui_url = resolved_cfg.runtime.get("plugins", {}).get("comfyui", {}).get("base_url", "http://localhost:8188")

        llamacpp_url = resolved_cfg.runtime.get("adapters", {}).get("llamacpp", {}).get("base_url") or ""

        result = detect_all(
            ollama_url=ollama_url, comfyui_url=comfyui_url, llamacpp_url=llamacpp_url
        )

        for backend in result.backends:
            status = f"OK ({backend.detail})" if backend.available else f"NOT FOUND ({backend.detail})"
            table.add_row(escape(backend.name), escape(status))

        # Model check, when Ollama is where the effective model runs
        ollama = result.get("ollama")
        if (
            ollama
            and ollama.available
            and effective.model
            and (effective.adapter or "").strip().lower() == "ollama"
        ):
            if effective.model in ollama.models:
                table.add_row("Model present", "YES")
            else:
                table.add_row("Model present", f"NO (missing: {escape(str(effective.model))})")

        # Generate test
        if generate:
            try:
                # The document chose the adapter and the model, which can be the
                # address of a server: a library's gets no more than in a run.
                if orchestration is not None and of_library:
                    require_adapter(effective.adapter or "", resolved_cfg.enabled_adapters)
                    enforce_consent(
                        orch=orch_obj,
                        orchestration_path=orchestration,
                        gate_whole_document=True,
                        runtime=resolved_cfg.runtime,
                        store_path=trust_store_path(),
                        allow_capabilities=None,
                        prompt=None,
                    )
                adapter = build_adapter(
                    adapter_name=effective.adapter or "", runtime=effective.runtime or {}
                )
                if not effective.model and effective.unchosen_model is None:
                    raise RuntimeError(
                        "No model resolved (set default_model or model in orchestration)."
                    )
                res = adapter.generate(
                    model=(
                        effective.model or ""
                        if effective.unchosen_model is None
                        else model_argument(
                            adapter,
                            effective.model or "",
                            {**(effective.runtime or {}), UNCHOSEN_MODEL_KEY: effective.unchosen_model},
                        )
                    ),
                    prompt="Say hello in 5 words.",
                    timeout_seconds=15,
                )
                table.add_row("Generate test", f"OK ({escape(str(res.text))})")
            except Exception as e:
                table.add_row("Generate test", f"FAIL ({escape(str(e))})")
                console.print(table)
                raise typer.Exit(code=1) from e

        console.print(table)

        # Allowlist + preflight: walk every enabled (or compiled-in, when
        # no allowlist is set) extension, call check(), report per-item.
        any_failed = _check_extensions(resolved_cfg)
        if any_failed:
            raise typer.Exit(code=1)


def _render_names(names: tuple[str, ...]) -> str:
    """Render key names for Rich markup, safe against any key content."""
    if not names:
        return "(none)"
    return ", ".join(escape(repr(name)) for name in names)


def _describe_user_env(result: UserEnvResult | None) -> str:
    """Render :func:`load_user_env`'s result — names only, never a value."""
    if result is None:
        return "— (not loaded this run)"
    if not result.loaded:
        if result.warning:
            return f"[yellow]WARN[/yellow] {escape(str(result.warning))}"
        return f"— (no file at {escape(str(result.path))})"
    parts = [f"loaded {escape(str(result.path))}"]
    parts.append(f"supplied: {_render_names(result.supplied)}")
    if result.skipped:
        parts.append(f"already set in environment: {_render_names(result.skipped)}")
    if result.invalid:
        parts.append(f"invalid (skipped): {_render_names(result.invalid)}")
    if result.warning:
        parts.append(f"[yellow]WARN[/yellow] {escape(str(result.warning))}")
    return "; ".join(parts)


def _insecure_mode_warning(path: Path) -> str | None:
    """A warning if *path* exists and is group/world-readable, else None."""
    try:
        mode = stat.S_IMODE(path.stat().st_mode)
    except OSError:
        return None
    if mode & 0o077:
        return f"{path} is mode {oct(mode)} (group/world-readable); run 'chmod 600 {path}'."
    return None


def _add_result(table: Table, name: str, result: CheckResult, below: list[str]) -> None:
    """One row. A message with a command goes to *below*: a cell would break it up,
    and nobody could copy it."""
    message = result.message
    if message and has_command(message):
        below.append(f"{name}: {message}")
        message = "see below"
    if result.ok:
        table.add_row(escape(name), "[green]ok[/green]", escape(message or "—"))
        return
    said = " — ".join([str(result.missing), *([message] if message else [])])
    table.add_row(escape(name), "[red]missing deps[/red]", escape(said))


def _print_with_commands(table: Table, below: list[str]) -> None:
    console.print(table)
    for line in below:
        console.print(line, markup=False, highlight=False)


def _check_extensions(cfg) -> bool:  # type: ignore[no-untyped-def]
    """Render the check() results of adapters, tools and recorders.

    Returns True if any check failed. Used to set the doctor exit code.
    """
    runtime_cfg = cfg.runtime or {}
    any_failed = False
    below: list[str]

    def select(allowed, compiled):  # type: ignore[no-untyped-def]
        if allowed is None:
            return list(compiled), "compiled-in (default-open)"
        return list(allowed), "allowlisted"

    # Adapters: the compiled-in ones plus the aliases config defines
    from ..adapters.factory import alias_names

    adapter_names, adapter_mode = select(
        cfg.enabled_adapters, [*ADAPTER_REGISTRY, *alias_names(runtime_cfg)]
    )
    if adapter_names:
        table = Table(
            title=f"Adapters ({adapter_mode})", show_header=True, header_style="bold cyan"
        )
        below = []
        table.add_column("Name")
        table.add_column("Status")
        table.add_column("Missing / message")
        for name in sorted(adapter_names):
            try:
                adapter = build_adapter(adapter_name=name, runtime=runtime_cfg)
            except RuntimeError as exc:
                table.add_row(escape(name), "[yellow]deferred[/yellow]", escape(str(exc)))
                continue
            except ValueError as exc:
                table.add_row(escape(name), "[red]unknown[/red]", escape(str(exc)))
                any_failed = True
                continue
            r = call_check(adapter)
            _add_result(table, name, r, below)
            any_failed = any_failed or not r.ok
        _print_with_commands(table, below)

    # Tools
    tool_names, tool_mode = select(cfg.enabled_tools, PLUGIN_REGISTRY.keys())
    if tool_names:
        table = Table(
            title=f"Tools ({tool_mode})", show_header=True, header_style="bold cyan"
        )
        below = []
        table.add_column("Name")
        table.add_column("Status")
        table.add_column("Missing / message")
        for name in sorted(tool_names):
            try:
                tool = build_plugin(plugin_name=name, runtime=runtime_cfg)
            except (RuntimeError, ValueError) as exc:
                table.add_row(escape(name), "[red]unknown[/red]", escape(str(exc)))
                any_failed = True
                continue
            r = call_check(tool)
            _add_result(table, name, r, below)
            any_failed = any_failed or not r.ok
        _print_with_commands(table, below)

    # Recorders (only those that the config has)
    plugins, record_to = recorders_of_a_run(
        runtime_cfg, list(cfg.plugins), cfg=cfg, orch_runtime={}, document_name=None
    )
    old_form = old_form_warnings([], {}, runtime_cfg, cfg=cfg, trusted=False, document_name=None)
    if plugins or record_to.entries:
        table = Table(
            title="Recorders (configured)",
            show_header=True, header_style="bold cyan",
        )
        below = []
        table.add_column("Name")
        table.add_column("Status")
        table.add_column("Missing / message")
        for entry in record_to.entries:
            if not is_enabled(entry.module, cfg.enabled_plugins):
                table.add_row(escape(entry.label), "[yellow]not enabled[/yellow]", escape(not_enabled(entry)))
                continue
            r = check_recorder(entry, runtime_cfg)
            _add_result(table, entry.label, r, below)
            any_failed = any_failed or not r.ok
        for load_result in load_plugins(plugins, allowed=cfg.enabled_plugins):
            display = load_result.plugin_id
            if load_result.plugin is None:
                message = str(load_result.error)
                if load_result.wrong_name:
                    place = where_a_plugin_is_configured(load_result.plugin_id, cfg)
                    message += f" It is in 'plugins' in {place}."
                table.add_row(escape(display), "[red]load failed[/red]", escape(message))
                any_failed = True
                continue
            r = call_check(load_result.plugin)
            display = getattr(load_result.plugin, "name", display)
            _add_result(table, display, r, below)
            any_failed = any_failed or not r.ok
        _print_with_commands(table, below)
    for warning in (*record_to.warnings, *old_form):
        console.print(f"[yellow]Warning:[/yellow] {escape(warning)}", soft_wrap=True)

    return any_failed
