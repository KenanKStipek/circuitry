from __future__ import annotations

import importlib
import logging
import traceback
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Protocol

from ..preflight import CheckResult
from ..recorders.address import as_name, is_no_name
from ..recorders.kinds import is_enabled

logger = logging.getLogger(__name__)

PLUGIN_CONTRACT_VERSION = "1"


@dataclass(frozen=True)
class PluginContext:
    run_id: str
    orchestration_path: Path
    dry_run: bool
    validate_only: bool
    runtime_config: dict[str, Any]
    #: CircuitryConfig.environment ("dev"/"prod"/"test") for this run — the
    #: config-level half of the store_raw cascade's environment default (see
    #: _sql_persistence.resolve_environment); env vars still win over it.
    environment: str = "dev"
    #: The run's label (``--label``, else the document's rendered ``name:``), or
    #: ``None`` when it has none.
    label: str | None = None


class RuntimePlugin(Protocol):
    @property
    def name(self) -> str: ...

    def on_run_start(self, *, state: dict[str, Any], context: PluginContext) -> None: ...

    def on_run_success(
        self, *, state: dict[str, Any], context: PluginContext
    ) -> None: ...

    def on_run_failure(
        self, *, state: dict[str, Any], context: PluginContext, error: str
    ) -> None: ...

    # Optional: implement check() to declare runtime dependencies. Plugins
    # that don't implement it default to ok=True (see core.preflight.call_check).
    def check(self) -> CheckResult: ...

    # Optional: fired immediately before each effect dispatches, carrying the
    # effect's state node as it stands at that moment (the complexity score
    # included, when scoring is enabled). The mirror of on_effect_complete —
    # same optionality guard, so a plugin may implement either, both, or
    # neither.
    def on_effect_start(
        self,
        *,
        state: dict[str, Any],
        context: PluginContext,
        effect_path: str,
        effect_node: dict[str, Any],
    ) -> None: ...

    # Optional (Story 2): fired after each effect's node["value"] is written.
    # Plugins missing this method are skipped via hasattr guard in
    # invoke_plugins so external plugins predating this hook keep working.
    def on_effect_complete(
        self,
        *,
        state: dict[str, Any],
        context: PluginContext,
        effect_path: str,
        effect_result: dict[str, Any],
    ) -> None: ...

    # Optional: fired by a ``report`` effect, never by any other hook -- a
    # report never fires on_effect_start/on_effect_complete, so it never
    # counts as work (#605, #615). ``report`` is a dict with the same
    # fields as the ``--events`` report line minus the envelope
    # (v/seq/ev): ``ts``, ``path``, ``level``, ``message``, then ``data``
    # or ``data_truncated``. Same optionality guard as on_effect_start: a
    # plugin missing this hook is skipped silently.
    def on_report(
        self,
        *,
        state: dict[str, Any],
        context: PluginContext,
        report: dict[str, Any],
    ) -> None: ...


@dataclass(frozen=True)
class PluginLoadResult:
    plugin_id: str
    plugin: RuntimePlugin | None
    error: str | None = None
    #: Whether ``error`` is a :class:`PluginNameError`'s: the setting is wrong,
    #: not the plugin's code.
    wrong_name: bool = False
    #: Whether the list ``enabled_plugins`` lets it be loaded.
    is_enabled: bool = True


class PluginNameError(ValueError):
    """What ``plugins`` names isn't a runtime plugin. The message is all that the
    user needs, so it is never logged with a traceback."""


def load_plugins(
    plugin_ids: list[str],
    *,
    allowed: list[str] | None = None,
) -> list[PluginLoadResult]:
    """Load runtime plugins by dotted-path identifier.

    When ``allowed`` is non-None, plugin IDs not in the list are skipped
    with a "not in enabled_plugins allowlist" error (the import is not
    attempted). A recorder that comes with Circuitry can be there by its
    module or its kind. ``allowed`` of ``[]`` locks down all runtime plugins;
    ``None`` is default-open.
    """
    results: list[PluginLoadResult] = []
    for plugin_id in map(as_name, plugin_ids):
        if not is_enabled(plugin_id, allowed):
            results.append(
                PluginLoadResult(
                    plugin_id=plugin_id,
                    plugin=None,
                    error=(
                        f"plugin '{plugin_id}' not in enabled_plugins "
                        f"allowlist (enabled: {[as_name(str(it)) for it in allowed or []]})"
                    ),
                    is_enabled=False,
                )
            )
            continue
        try:
            plugin = load_one_plugin(plugin_id)
            results.append(PluginLoadResult(plugin_id=plugin_id, plugin=plugin))
        except PluginNameError as e:
            results.append(
                PluginLoadResult(
                    plugin_id=plugin_id, plugin=None, error=str(e), wrong_name=True
                )
            )
        except Exception as e:
            logger.warning("Failed to load plugin %r: %s", plugin_id, e, exc_info=True)
            results.append(
                PluginLoadResult(plugin_id=plugin_id, plugin=None, error=str(e))
            )
    return results


def invoke_plugins(
    *,
    plugins: list[RuntimePlugin],
    hook_name: str,
    state: dict[str, Any],
    context: PluginContext,
    error: str | None = None,
    effect_path: str | None = None,
    effect_result: dict[str, Any] | None = None,
    effect_node: dict[str, Any] | None = None,
    report: dict[str, Any] | None = None,
) -> list[dict[str, Any]]:
    events: list[dict[str, Any]] = []

    for plugin in plugins:
        plugin_name = _plugin_name(plugin)
        try:
            if hook_name == "on_run_start":
                plugin.on_run_start(state=state, context=context)
            elif hook_name == "on_run_success":
                plugin.on_run_success(state=state, context=context)
            elif hook_name == "on_run_failure":
                plugin.on_run_failure(
                    state=state, context=context, error=error or "unknown error"
                )
            elif hook_name == "on_effect_start":
                # Optional hook, same guard as on_effect_complete — a plugin
                # that only implements the completion half is untouched.
                start_handler = getattr(plugin, "on_effect_start", None)
                if start_handler is None or not callable(start_handler):
                    continue
                start_handler(
                    state=state,
                    context=context,
                    effect_path=effect_path or "",
                    effect_node=effect_node or {},
                )
            elif hook_name == "on_effect_complete":
                # Optional hook — plugins that predate Story 2 are skipped
                # silently. effect_path / effect_result must be supplied.
                handler = getattr(plugin, "on_effect_complete", None)
                if handler is None or not callable(handler):
                    continue
                handler(
                    state=state,
                    context=context,
                    effect_path=effect_path or "",
                    effect_result=effect_result or {},
                )
            elif hook_name == "on_report":
                # Optional hook, same guard as on_effect_start/complete --
                # a plugin predating #615 is skipped silently.
                report_handler = getattr(plugin, "on_report", None)
                if report_handler is None or not callable(report_handler):
                    continue
                report_handler(
                    state=state,
                    context=context,
                    report=report or {},
                )
            else:
                raise ValueError(f"Unknown plugin hook: {hook_name}")

            events.append(
                {
                    "plugin": plugin_name,
                    "hook": hook_name,
                    "ok": True,
                    "error": None,
                }
            )
        except Exception as e:
            said = _without_secrets(plugin, str(e))
            logger.warning(
                "Recorder %r hook %r failed: %s\n%s",
                plugin_name, hook_name, said, _without_secrets(plugin, traceback.format_exc()),
            )
            events.append(
                {
                    "plugin": plugin_name,
                    "hook": hook_name,
                    "ok": False,
                    "error": said,
                }
            )

    return events


def load_one_plugin(plugin_id: str) -> RuntimePlugin:
    plugin_id = plugin_id.strip()
    if not plugin_id:
        raise PluginNameError("Plugin identifier cannot be empty")
    if is_no_name(plugin_id) or plugin_id == "?":
        raise PluginNameError("An address or a setting stands where the name of a recorder has to be.")

    module_name, _, attr_name = plugin_id.partition(":")
    try:
        module = importlib.import_module(module_name)
    except ModuleNotFoundError as e:
        # One that the plugin itself imports is missing in its code, not here.
        if e.name is None or not f"{module_name}.".startswith(f"{e.name}."):
            raise
        raise PluginNameError(
            f"There is no recorder {plugin_id!r}: Python finds no module {e.name!r}."
        ) from e
    except (TypeError, ValueError) as e:
        if module_name and not module_name.startswith("."):
            raise
        raise PluginNameError(
            f"There is no recorder {plugin_id!r}: it has to be the name of a module."
        ) from e
    if attr_name:
        attr = getattr(module, attr_name, None)
        if attr is None:
            raise PluginNameError(
                f"There is no recorder {plugin_id!r}: the module has no {attr_name!r}."
            )
    else:
        attr = getattr(module, "plugin", None)
        if attr is None:
            raise PluginNameError(
                f"{plugin_id!r} is no recorder: "
                "Plugin module must expose a 'plugin' symbol or use module:attr"
            )

    instance = attr() if callable(attr) else attr

    _validate_plugin(instance, plugin_id)
    return instance


def _validate_plugin(instance: Any, plugin_id: str) -> None:
    for required in ("on_run_start", "on_run_success", "on_run_failure"):
        if not hasattr(instance, required) or not callable(getattr(instance, required)):
            raise PluginNameError(
                f"Plugin '{plugin_id}' does not implement required hook: {required}"
            )


def _without_secrets(plugin: RuntimePlugin, text: str) -> str:
    """*text* as the recorder lets others see it: what a library says can have an address
    with a password in it."""
    clean = getattr(plugin, "without_secrets", None)
    return str(clean(text)) if callable(clean) else text


def _plugin_name(plugin: RuntimePlugin) -> str:
    name = getattr(plugin, "name", None)
    if isinstance(name, str) and name:
        return name
    return type(plugin).__name__
