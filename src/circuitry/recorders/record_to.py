"""``runtime.record_to``: what writes a run down, each with its settings beside it.

An entry is a kind (``jsonl``), a mapping with ``kind`` and its settings, or a mapping
with ``module``, for a recorder of somebody's own. :func:`read_record_to` says what is
wrong in the list itself, :func:`check_recorder` what this computer lacks, and
:func:`load_recorders` makes the recorders of a run.
"""

from __future__ import annotations

import importlib
import logging
import os
import re
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, replace
from difflib import get_close_matches
from typing import TYPE_CHECKING, Any

from ..core.document_check import close_names, near_miss
from ..core.finding import Finding, Rename, Replace
from ..preflight import CheckResult, call_check
from ..secrets import (
    PREFIX_KEY,
    SECRET_KEY,
    SecretValues,
    has_secret_key,
    secret_ref,
    secret_ref_error,
)
from . import address
from .kinds import (
    KINDS,
    RecorderKind,
    Setting,
    is_enabled,
    kind_called,
    kind_of_module,
    same_name,
)
from .settings import Recorder, is_given, problem_with, variable_with, with_secrets

if TYPE_CHECKING:
    from ..core.runtime_plugins import PluginLoadResult

logger = logging.getLogger(__name__)

RECORD_TO = "runtime.record_to"

#: What a run can be told of besides the three hooks that every recorder has.
_OPTIONAL_HOOKS = ("on_effect_start", "on_effect_complete", "on_report")


@dataclass(frozen=True)
class Entry:
    """One recorder that ``runtime.record_to`` names."""

    #: ``runtime.record_to[0]``.
    place: str
    #: What the state and the messages call it: its kind, and ``sqlite (2)`` for the
    #: second one.
    label: str
    module: str
    #: ``None`` for one of somebody's own.
    kind: RecorderKind | None
    #: By the names of today.
    settings: dict[str, Any]


@dataclass(frozen=True)
class RecordTo:
    entries: tuple[Entry, ...] = ()
    errors: tuple[Finding, ...] = ()
    warnings: tuple[Finding, ...] = ()


NO_RECORDERS = RecordTo()


def read_record_to(runtime: Mapping[str, Any] | None) -> RecordTo:
    """What the merged *runtime* of a run says. A mistake is a :class:`Finding` whose
    place is in ``runtime``; no sentence has the value of a setting in it."""
    wanted = (runtime or {}).get("record_to")
    if wanted is None:
        return NO_RECORDERS
    if not isinstance(wanted, list):
        said = f"{RECORD_TO}: it has to be a list, such as [\"jsonl\"]."
        return RecordTo(errors=(Finding(said, "invalid-config", "runtime", key="record_to"),))
    entries: list[Entry] = []
    errors: list[Finding] = []
    warnings: list[Finding] = []
    for index, written in enumerate(wanted):
        entry, wrong = _read_entry(written, f"{RECORD_TO}[{index}]")
        is_second = entry is not None and any(other.module == entry.module for other in entries)
        if entry is not None and entry.kind is not None and entry.kind.only_once and is_second:
            said = f"{entry.place}: {entry.label} can be there only once: {entry.kind.only_once}."
            wrong.append(Finding(said, "invalid-config", entry.place))
        errors += wrong
        if entry is None or wrong:
            continue
        same = sum(other.module == entry.module for other in entries)
        if same:
            entry = replace(entry, label=f"{entry.label} ({same + 1})")
        entries.append(entry)
        warnings += _in_plain_text(entry)
    return RecordTo(tuple(entries), tuple(errors), tuple(warnings))


def _read_entry(written: Any, place: str) -> tuple[Entry | None, list[Finding]]:
    def wrong(said: str, key: str | None = None, fix: Rename | None = None) -> Finding:
        return Finding(f"{place}: {said}", "invalid-config", place, key=key or None, fix=fix)

    place_of_kind = place if isinstance(written, str) else f"{place}.kind"
    if isinstance(written, str):
        written = {"kind": written}
    if not isinstance(written, Mapping):
        return None, [wrong("it has to be a kind, such as jsonl, or a mapping with `kind` and its settings.")]
    settings = {str(name): value for name, value in written.items() if name not in ("kind", "module")}
    if "module" in written:
        module = written["module"]
        if "kind" in written:
            return None, [wrong("it has a `kind` and a `module`. Only one of them can be there.", "module")]
        if not isinstance(module, str) or not module.strip():
            return None, [wrong("`module` has to be a text, such as my_package.recorder:Recorder.", "module")]
        if address.is_no_name(module):
            return None, [wrong(_an_address(module), "module")]
        kind = kind_of_module(module)
        if kind is None:
            # What its settings are is between it and whoever wrote it.
            return Entry(place, module.strip(), module.strip(), None, settings), [
                wrong(f"`{name}`: {said}", name) for name, said in _wrong_secrets(settings)
            ]
    else:
        name = written.get("kind")
        if not isinstance(name, str) or not name.strip():
            return None, [wrong("it has no `kind`, such as sqlite.", "kind" if "kind" in written else None)]
        kind = kind_called(name)
        if kind is None:
            said, meant = _no_such_kind(name)
            fix = Replace(meant) if meant is not None else None
            return None, [Finding(f"{place}: {said}", "invalid-config", place_of_kind, fix=fix)]
    found, mistakes = _read_settings(kind, settings)
    return Entry(place, kind.name, kind.module, kind, found), [
        wrong(said, name, fix) for name, said, fix in mistakes
    ]


def _is_secret(name: str) -> bool:
    """Whether *name*, which is none that the table has, can't be repeated."""
    return address.is_no_name(name) or address.looks_like_a_key(name)


def _an_address(text: str) -> str:
    """What to say of an address in place of a name, without it: a password can be in it."""
    scheme = text.strip().partition("://")[0].lower()
    with_url = [it for it in KINDS.values() if it.setting("url") is not None]
    meant = next((it for it in with_url if scheme.startswith(it.name)), KINDS["postgres"])
    return (
        "this is an address, a key or a setting, where the name of a recorder has to be. Write the "
        f"kind, and its settings beside it, such as {{kind: {meant.name}, url: ...}}."
    )


def _no_such_kind(name: str) -> tuple[str, str | None]:
    if _is_secret(name):
        return _an_address(name), None
    said = f"there is no recorder {name.strip()!r}."
    by_module = next(
        (it.name for it in KINDS.values() if it.old_name == name.strip() or name.strip() == it.file), None
    )
    close = [by_module] if by_module else close_names(name, KINDS)
    if close:
        meant = close[0] if len(close) == 1 else None
        return f"{said} Did you mean {' or '.join(repr(it) for it in close)}?", meant
    # Not close enough to change a document by itself.
    if nearest := get_close_matches(same_name(name), KINDS, n=1, cutoff=0.7):
        return f"{said} Did you mean {nearest[0]!r}?", None
    if "." in name or ":" in name:
        return f"{said} For one of your own, write {{module: {name.strip()}}}.", None
    return f"{said} There are: {', '.join(KINDS)}.", None


def _read_settings(
    kind: RecorderKind, given: Mapping[str, Any]
) -> tuple[dict[str, Any], list[tuple[str, str, Rename | None]]]:
    found: dict[str, Any] = {}
    named: dict[str, str] = {}
    mistakes: list[tuple[str, str, Rename | None]] = []
    wrong_secrets = dict(_wrong_secrets(given))
    for name, value in given.items():
        setting = kind.setting(name)
        if setting is None:
            mistakes.append(_no_such_setting(kind, name))
            continue
        if setting.name in found:
            both = f"`{named[setting.name]}` and `{name}` are the same setting. Only one of them can be there."
            mistakes.append((name, both, None))
            continue
        if not is_given(value):
            continue
        found[setting.name], named[setting.name] = value, name
        said = wrong_secrets.get(name) or problem_with(setting, value)
        if said:
            mistakes.append((name, f"`{name}` {said}", None))
    return found, mistakes


def _no_such_setting(kind: RecorderKind, name: str) -> tuple[str, str, Rename | None]:
    if _is_secret(name):
        said = f"{kind.name} has no such setting: an address, a key or a value stands where a name has to be."
        return "", f"{said} It has: {', '.join(setting.name for setting in kind.settings)}.", None
    names = frozenset(it for setting in kind.settings for it in (setting.name, *setting.old_names))
    close = near_miss(name, names)
    said = f"{kind.name} has no setting `{name}`."
    if close is not None and (meant := kind.setting(close)) is not None:
        return name, f"{said} Did you mean `{meant.name}`?", Rename(meant.name)
    return name, f"{said} It has: {', '.join(setting.name for setting in kind.settings)}.", None


def _wrong_secrets(settings: Mapping[str, Any]) -> Iterable[tuple[str, str]]:
    for name, value in settings.items():
        inside = value.values() if isinstance(value, Mapping) and not has_secret_key(value) else [value]
        for item in inside:
            if has_secret_key(item) and secret_ref_error(item) is not None:
                yield name, _wrong_secret(item)
                break


def _wrong_secret(ref: Mapping[str, Any]) -> str:
    """What is wrong with this ``{secret: ...}``, without what it has in it: the password itself
    can stand where the name of the secret belongs."""
    if set(ref) - {SECRET_KEY, PREFIX_KEY}:
        return "can have only `secret` and `prefix` in its mapping, as `secret` is there."
    if secret_ref_error({SECRET_KEY: ref[SECRET_KEY]}) is not None:
        return (
            "needs the name of a secret after `secret`, not the value itself. It is a name under "
            "runtime.secrets: letters, digits, `_` and `-`, and no digit or `-` at its beginning."
        )
    return "needs a text without a line break after `prefix`."


def _in_plain_text(entry: Entry) -> Iterable[Finding]:
    if entry.kind is None:
        return
    plain = [
        setting
        for setting in entry.kind.settings
        if is_plain_secret(setting, entry.settings.get(setting.name))
    ]
    if not plain:
        return
    inside = names_of_plain_secrets(plain[0], entry.settings[plain[0].name])[0]
    secret, variable = secret_for(entry.kind, plain[0], inside)
    names = " and ".join(f"`{setting.name}`" for setting in plain)
    said = (
        f"{entry.place}: {names} {'has' if len(plain) == 1 else 'have'} a password or a key in plain text. "
        f"Better: put it into the environment variable {variable}, write "
        f"{secret}: {{env: {variable}}} under runtime.secrets, and here "
        f"{inside or plain[0].name}: {{secret: {secret}}}."
    )
    yield Finding(said, "invalid-config", entry.place)


def is_plain_secret(setting: Setting, value: Any) -> bool:
    """Whether *value* shows somebody who reads it a password or a key."""
    return bool(names_of_plain_secrets(setting, value))


def names_of_plain_secrets(setting: Setting, value: Any) -> list[str]:
    """What of *value* is a password or a key in plain text: the names in a mapping, and ``""``
    for all of it."""
    if not setting.is_secret or not is_given(value) or has_secret_key(value):
        return []
    if isinstance(value, Mapping):
        return [
            str(name)
            for name, item in value.items()
            if is_given(item)
            and not has_secret_key(item)
            and (address.is_secret_name(str(name)) or (isinstance(item, str) and address.has_password(item)))
        ]
    if setting.is_address and isinstance(value, str) and not address.has_password(value):
        return []
    return [""]


def secret_for(kind: RecorderKind, setting: Setting, inside: str = "") -> tuple[str, str]:
    """What to call the secret in place of *setting*, or of what is called *inside* in it, and
    the environment variable that it can come from."""
    name = re.sub(r"\W+", "_", f"{kind.name}_{inside or setting.name}").lower()
    return name, name.upper() if inside or not setting.variables else setting.variables[0]


def check_recorder(entry: Entry, runtime: Mapping[str, Any] | None) -> CheckResult:
    """Whether *entry* can write here: its library is there, and so is what it needs."""
    result = load_recorders([entry], None)[0]
    if result.plugin is None:
        return CheckResult(ok=False, message=f"{entry.place}: {result.error}")
    ready = call_check(result.plugin)
    secrets = (runtime or {}).get("secrets") or {}
    said = [
        f"{entry.place}: the secret {name!r} isn't in runtime.secrets."
        for name in _secrets_named(entry.settings)
        if name not in secrets
    ]
    missing = [*ready.missing]
    if entry.kind is not None:
        lacks, why = _lacks(entry.kind, entry)
        missing += [it for it in lacks if it not in missing]
        said += why
    if not said and missing == ready.missing:
        return ready
    # (A command stands last, where nobody takes what follows for a part of it.)
    said += [ready.message] if ready.message else []
    return CheckResult(ok=False, missing=missing, message=" ".join(said).removesuffix("."))


def not_enabled(entry: Entry) -> str:
    """What to say of an *entry* that the list ``enabled_plugins`` doesn't let be loaded."""
    return (
        f"{entry.place}: 'enabled_plugins' doesn't have {entry.label}, so it writes nothing down. "
        f'Add "{entry.kind.name if entry.kind else entry.module}" to that list.'
    )


def _lacks(kind: RecorderKind, entry: Entry) -> tuple[list[str], list[str]]:
    """What *entry* needs and nothing says, and the addresses in the environment that
    nobody can read."""
    missing, said = [], []

    def is_there(name: str) -> bool:
        setting = kind.setting(name)
        assert setting is not None
        return is_given(entry.settings.get(name)) or variable_with(setting, entry.settings) is not None

    for setting in kind.settings:
        if setting.needed and not is_there(setting.name):
            missing.append(f"env:{setting.variables[0]}")
            said.append(f"{entry.place}: {kind.name} needs `{setting.name}`, or the variable {setting.variables[0]}.")
        variable = variable_with(setting, entry.settings)
        if variable is not None and not is_given(entry.settings.get(setting.name)) and setting.is_address:
            try:
                address.read_address(setting, os.environ[variable])
            except ValueError as exc:
                said.append(f"{entry.place}: the variable {variable} {exc}")
    if kind.one_of and not any(all(map(is_there, names)) for names in kind.one_of):
        ways = ", or ".join(" and ".join(f"`{name}`" for name in names) for names in kind.one_of)
        said.append(f"{entry.place}: {kind.name} needs {ways}.")
    return missing, said


def _secrets_named(value: Any) -> Iterable[str]:
    if (ref := secret_ref(value)) is not None:
        yield ref.name
    elif isinstance(value, Mapping):
        for item in value.values():
            yield from _secrets_named(item)
    elif isinstance(value, list):
        for item in value:
            yield from _secrets_named(item)


def load_recorders(entries: Iterable[Entry], allowed: list[str] | None) -> list[PluginLoadResult]:
    """The recorders of a run, as :func:`core.runtime_plugins.load_plugins` gives them."""
    from ..core.runtime_plugins import (
        PluginLoadResult,
        PluginNameError,
        load_one_plugin,
    )

    results = []
    for entry in entries:
        if not is_enabled(entry.module, allowed):
            results.append(PluginLoadResult(entry.label, None, not_enabled(entry), is_enabled=False))
            continue
        try:
            if entry.kind is None:
                plugin: Any = OwnRecorder(load_one_plugin(entry.module), entry)
            else:
                plugin = importlib.import_module(entry.module).plugin()
                assert isinstance(plugin, Recorder)
                plugin.entry, plugin.name = entry.settings, entry.label
        except PluginNameError as exc:
            results.append(PluginLoadResult(entry.label, None, str(exc), wrong_name=True))
        except Exception as exc:
            logger.warning("Failed to load recorder %r: %s", entry.label, exc, exc_info=True)
            results.append(PluginLoadResult(entry.label, None, str(exc)))
        else:
            results.append(PluginLoadResult(entry.label, plugin))
    return results


class OwnRecorder:
    """A recorder of somebody's own, in ``runtime.record_to``.

    It finds its settings where it found them in the old form, in
    ``context.runtime_config["runtime_plugins"][<its name>]``. With two of the same one, each
    has its own there."""

    def __init__(self, plugin: Any, entry: Entry) -> None:
        own = getattr(plugin, "name", None)
        self._key = own if isinstance(own, str) and own else type(plugin).__name__
        self.name = entry.label.replace(entry.module, self._key)
        self._plugin = plugin
        self._entry = entry
        self._hidden = SecretValues()
        self._settings: Mapping[str, Any] | None = None
        for hook in _OPTIONAL_HOOKS:
            if callable(getattr(plugin, hook, None)):
                setattr(self, hook, self._told_by(hook))

    def _told_by(self, hook: str) -> Any:
        def tell(*, context: Any, **said: Any) -> None:
            getattr(self._plugin, hook)(context=self._with_settings(context), **said)

        return tell

    def _with_settings(self, context: Any) -> Any:
        runtime = context.runtime_config or {}
        if self._settings is None:
            self._settings = with_secrets(self._entry.settings, runtime, self._hidden)
        others = runtime.get("runtime_plugins")
        plugins = {**(others if isinstance(others, Mapping) else {}), self._key: self._settings}
        return replace(context, runtime_config={**runtime, "runtime_plugins": plugins})

    def on_run_start(self, *, context: Any, **said: Any) -> None:
        self._told_by("on_run_start")(context=context, **said)

    def on_run_success(self, *, context: Any, **said: Any) -> None:
        self._told_by("on_run_success")(context=context, **said)

    def on_run_failure(self, *, context: Any, **said: Any) -> None:
        self._told_by("on_run_failure")(context=context, **said)

    def check(self) -> CheckResult:
        return call_check(self._plugin)

    def without_secrets(self, text: str) -> str:
        return str(self._hidden.scrub(text))
