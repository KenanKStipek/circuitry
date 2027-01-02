"""The old form, in which ``plugins`` names the module of a recorder and
``runtime.runtime_plugins`` has its settings: it goes on working, and what to write in its
place is said once for each config or document."""

from __future__ import annotations

import json
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from typing import Any

from ..core.finding import Finding, RecordersOfToday
from ..secrets import has_secret_key, secret_ref
from . import address
from .kinds import KINDS, RecorderKind, Setting, kind_of_module
from .record_to import RECORD_TO, RecordTo, names_of_plain_secrets, secret_for
from .settings import as_bool, of_old_form, variable_with

#: What is in every sentence about the old form.
OLD_WAY = "the old way to say what writes a run down"


@dataclass(frozen=True)
class _InNewForm:
    entries: tuple[Any, ...]
    #: The secrets to define, each in place of a password or a key that stands there now.
    secrets: dict[str, Any]
    #: ``(variable, setting)`` where the environment has another value today.
    overruled: tuple[tuple[str, str], ...]
    #: What ``runtime.runtime_plugins`` has for none of them, by name.
    left: tuple[str, ...]
    has_settings: bool


def _in_new_form(plugins: Iterable[Any], runtime: Mapping[str, Any]) -> _InNewForm:
    old = runtime.get("runtime_plugins")
    old = old if isinstance(old, Mapping) else {}
    left = {address.as_name(str(name)) for name in old} - {kind.name_in_old_form for kind in KINDS.values()}
    entries: list[Any] = []
    secrets: dict[str, Any] = {}
    overruled = []
    has_settings = False
    for plugin in dict.fromkeys(str(it) for it in plugins):
        kind = kind_of_module(plugin)
        if kind is None:
            entries.append({"module": plugin})
            continue
        settings: dict[str, Any] = {}
        for name, value in of_old_form(kind, runtime).items():
            setting = kind.setting(name)
            assert setting is not None
            settings[name] = _typed(setting, value)
            is_login = setting.is_address and isinstance(value, str) and address.may_have_secret(value)
            inside = names_of_plain_secrets(setting, value)
            if is_login or inside == [""] or _is_wrong_secret(value):
                secret, variable = secret_for(kind, setting)
                secrets[secret] = {"env": variable}
                settings[name] = {"secret": secret}
            else:
                if isinstance(value, Mapping):
                    inside += [str(one) for one, item in value.items() if _is_wrong_secret(item)]
                for one in inside:
                    secret, variable = secret_for(kind, setting, one)
                    secrets[secret] = {"env": variable}
                    settings[name][one] = {"secret": secret}
            if (overrules := variable_with(setting)) is not None:
                overruled.append((overrules, name))
        has_settings = has_settings or bool(settings)
        entries.append({"kind": kind.name, **settings} if settings else kind.name)
    return _InNewForm(tuple(entries), secrets, tuple(overruled), tuple(sorted(left)), has_settings)


def _is_wrong_secret(value: Any) -> bool:
    """A ``{secret: ...}`` with anything but a name in it, which can be the password itself."""
    return has_secret_key(value) and secret_ref(value) is None


def _typed(setting: Setting, value: Any) -> Any:
    """*value* as the new form wants it: the old one takes ``"yes"`` and ``"5432"``, too."""
    if isinstance(value, Mapping):
        return dict(value)
    if setting.value == "bool":
        return as_bool(value)
    if setting.value == "int":
        try:
            return int(value)
        except (TypeError, ValueError):
            return value
    return str(value) if setting.value == "text" else value


def old_form_warning(
    file: str,
    plugins: list[Any],
    runtime: Mapping[str, Any] | None,
    *,
    record_to: RecordTo | None = None,
    own_runtime: Mapping[str, Any] | None = None,
) -> Finding | None:
    """What to write in place of *plugins*, which *file* has, with the settings that
    *runtime* has for them. *own_runtime* is given for a document: what of *runtime* is its
    own, and then there is a fix where it changes nothing else."""
    there = record_to or RecordTo()
    named = {entry.module for entry in there.entries}
    # (That there is no recorder with an address for a name is said where it is loaded.)
    new = [it for it in plugins if isinstance(it, str) and _module(it) not in named and not address.is_no_name(it)]
    if not new:
        return None
    form = _in_new_form(new, runtime or {})
    wanted: dict[str, Any] = {"record_to": list(form.entries)}
    if form.secrets:
        wanted["secrets"] = form.secrets
    old = "'plugins'" + (" and runtime.runtime_plugins are" if form.has_settings else " is")
    said = (
        f"{file}: {old} {OLD_WAY}. In its place, write "
        f'{json.dumps({"runtime": wanted}, ensure_ascii=False)}'
    )
    said += f", beside what {RECORD_TO} has already." if there.entries else "."
    for variable, name in form.overruled:
        said += f" The variable {variable} counts before `{name}` today; in the new form, what stands there does."
    if form.left and any(isinstance(it, dict) and "module" in it for it in form.entries):
        said += (
            f" The settings of your own recorder go beside its `module`: "
            f"runtime.runtime_plugins has {', '.join(form.left)}."
        )
    fix = None
    if own_runtime is not None and not (form.secrets or form.overruled or form.left or there.entries):
        # Settings that the config has would be lost, as an entry has all of its own.
        own = _in_new_form(new, own_runtime)
        unused = _kinds_with_settings(own_runtime) - {kind_of_module(it) for it in new}
        if own.entries == form.entries and len(new) == len(plugins) and not unused:
            fix = RecordersOfToday(form.entries)
    return Finding(f"{said} The old form goes on working.", "deprecated", "", key="plugins", fix=fix)


def _kinds_with_settings(runtime: Mapping[str, Any]) -> set[RecorderKind | None]:
    old = runtime.get("runtime_plugins")
    names = old if isinstance(old, Mapping) else {}
    return {kind for kind in KINDS.values() if kind.name_in_old_form in names}


def _module(plugin_id: str) -> str:
    kind = kind_of_module(plugin_id)
    return kind.module if kind is not None else plugin_id.strip()


def each_once(plugins: list[str], record_to: RecordTo) -> tuple[list[str], list[str]]:
    """*plugins* without those that ``runtime.record_to`` has as well, and a warning for
    those: each records once. What isn't text stays, for the error about it."""
    labels = {entry.module: entry.kind.name if entry.kind else entry.module for entry in record_to.entries}
    there = [(it, labels.get(_module(it)) if isinstance(it, str) else None) for it in plugins]
    twice = [label for _, label in there if label is not None]
    if not twice:
        return plugins, []
    names = " and ".join(dict.fromkeys(twice))
    said = (
        f"'plugins' and {RECORD_TO} both name {names}. What {RECORD_TO} says counts, and it "
        f"records once. Take {names} out of 'plugins'."
    )
    return [it for it, label in there if label is None], [said]
