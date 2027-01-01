"""The settings of recorders as anybody may see them: in the state of a run, in a question,
on a screen."""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from ..secrets import has_secret_key
from . import address
from .kinds import KINDS, RecorderKind, Setting, kind_called, kind_of_module

HIDDEN = "***REDACTED***"


def without_secrets(entry: Any) -> Any:
    """One entry of ``runtime.record_to``. A ``{secret: <name>}`` only names one, and stays."""
    if not isinstance(entry, Mapping):
        return entry
    kind, module = entry.get("kind"), entry.get("module")
    known = kind_called(kind) if isinstance(kind, str) else None
    if known is None and isinstance(module, str):
        known = kind_of_module(module)
    return {
        name: value if name in ("kind", "module") else _shown(known, str(name), value)
        for name, value in entry.items()
    }


def old_form_without_secrets(plugins: Any) -> Any:
    """``runtime.runtime_plugins``, whose keys are the names of recorders."""
    if not isinstance(plugins, Mapping):
        return plugins
    by_name = {kind.name_in_old_form: kind for kind in KINDS.values()}
    return {
        plugin: {name: _shown(by_name.get(plugin), str(name), value) for name, value in settings.items()}
        if isinstance(settings, Mapping)
        else settings
        for plugin, settings in plugins.items()
    }


def _shown(kind: RecorderKind | None, name: str, value: Any) -> Any:
    setting: Setting | None = kind.setting(name) if kind is not None else None
    if has_secret_key(value):
        return dict(value)
    if isinstance(value, Mapping):
        return {key: _shown(None, str(key), item) for key, item in value.items()}
    if isinstance(value, list):
        return [_shown(None, name, item) for item in value]
    if not isinstance(value, str) or not value:
        return HIDDEN if value and setting is not None and setting.is_secret else value
    if setting is not None and setting.is_secret:
        return address.without_login(value, HIDDEN) if setting.is_address else HIDDEN
    # Of one's own, or a name that no recorder has.
    if setting is None and address.is_secret_name(name):
        return HIDDEN
    if setting is None and ("://" in value or address.has_password(value)):
        return address.without_login(value, HIDDEN)
    return value
