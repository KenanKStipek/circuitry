"""The settings that a recorder runs with, and what nobody may see of them.

A recorder gets them through :class:`Recorder`, which all that come with Circuitry
begin with. Where they come from depends on who named the recorder:

- ``runtime.record_to``: what stands in the entry, else the environment variable,
  else the default. Two recorders of a kind can differ that way.
- the old lists (``plugins``): the environment variable, else
  ``runtime.runtime_plugins.<name>``, else the default.
"""

from __future__ import annotations

import os
from collections.abc import Callable, Mapping
from typing import Any, ClassVar

from ..secrets import SecretValues, is_secret_ref, secret_ref
from . import address
from .kinds import KINDS, VALUES, RecorderKind, Setting

_TRUE = ("1", "true", "yes", "y", "on")


def is_given(value: Any) -> bool:
    """An empty text and ``null`` are as if the setting weren't there."""
    return value is not None and value != ""


def as_bool(value: Any) -> bool:
    return value.strip().lower() in _TRUE if isinstance(value, str) else bool(value)


def variable_with(setting: Setting, entry: Mapping[str, Any] | None = None) -> str | None:
    """The environment variable that has *setting*, for a recorder with this *entry* in
    ``runtime.record_to``."""
    if entry is not None and any(is_given(entry.get(name)) for name in setting.or_else):
        return None
    return next((name for name in setting.variables if os.environ.get(name)), None)


def of_old_form(kind: RecorderKind, runtime_config: Mapping[str, Any]) -> dict[str, Any]:
    """What ``runtime.runtime_plugins`` has for *kind*, by the names of today."""
    plugins = runtime_config.get("runtime_plugins")
    given = plugins.get(kind.name_in_old_form) if isinstance(plugins, Mapping) else None
    if not isinstance(given, Mapping):
        return {}
    found = {}
    for setting in kind.settings:
        for name in (setting.name, *setting.old_names):
            if is_given(given.get(name)):
                found[setting.name] = given[name]
                break
    return found


def settings_of(
    kind: RecorderKind,
    runtime_config: Mapping[str, Any],
    *,
    entry: Mapping[str, Any] | None = None,
    secrets: SecretValues | None = None,
) -> dict[str, Any]:
    """Every setting of *kind*, with ``None`` for one that nothing says. *entry* is what
    ``runtime.record_to`` has for this recorder; without it, it is one of the old lists.
    What must not be seen goes into *secrets*. A message never has a value in it."""
    secrets = secrets if secrets is not None else SecretValues()
    given = of_old_form(kind, runtime_config) if entry is None else entry
    found: dict[str, Any] = {}
    for setting in kind.settings:
        variable = variable_with(setting, entry)
        # (The table has the address before its login.)
        place = setting.or_login_in
        if entry is not None and is_given(entry.get(place)) and address.has_login(found[place]):
            variable = None
        value = given.get(setting.name)
        if variable is not None and (entry is None or not is_given(value)):
            value = os.environ[variable]
        if not is_given(value):
            value = setting.default
        value = with_secrets(value, runtime_config, secrets)
        hide(setting, value, secrets)
        found[setting.name] = _converted(kind, setting, value)
    return found


def _converted(kind: RecorderKind, setting: Setting, value: Any) -> Any:
    if value is None:
        return None
    if setting.value == "bool":
        return as_bool(value)
    if setting.value == "int":
        try:
            return int(value)
        except (TypeError, ValueError):
            raise ValueError(f"{kind.name}: `{setting.name}` has to be a whole number") from None
    if setting.value == "mapping":
        return dict(value) if isinstance(value, Mapping) else None
    if isinstance(value, Mapping):
        raise ValueError(f"{kind.name}: `{setting.name}` has to be a text, or {{secret: <name>}}")
    return str(value)


def with_secrets(value: Any, runtime_config: Mapping[str, Any], secrets: SecretValues) -> Any:
    """*value* with each ``{secret: <name>}`` in it filled in."""
    if is_secret_ref(value) and (ref := secret_ref(value)) is not None:
        return secrets.resolve(ref, runtime_config)
    if isinstance(value, Mapping):
        return {key: with_secrets(item, runtime_config, secrets) for key, item in value.items()}
    if isinstance(value, list):
        return [with_secrets(item, runtime_config, secrets) for item in value]
    return value


def hide(setting: Setting, value: Any, secrets: SecretValues) -> None:
    """Tell *secrets* what nobody may see of *value*."""
    if not setting.is_secret or not is_given(value):
        return
    if setting.is_address and isinstance(value, str):
        for text, shown in address.secrets_in(value):
            secrets.add(text, shown)
    elif isinstance(value, Mapping):
        for name, item in value.items():
            if isinstance(item, str) and item and address.is_secret_name(str(name)):
                secrets.add(item, "***")
    else:
        secrets.add(str(value), "***")


class Recorder:
    """What the recorders that come with Circuitry begin with."""

    name: str = ""
    #: Its kind in ``recorders.kinds``.
    kind: ClassVar[str]
    #: What ``runtime.record_to`` has for it; ``None`` for one of the old lists.
    entry: Mapping[str, Any] | None = None
    #: What a run says once of this recorder, when it has begun. It works all the same.
    notice: str | None = None
    _hidden: SecretValues | None = None

    def settings(self, runtime_config: Mapping[str, Any] | None) -> dict[str, Any]:
        self._hidden = SecretValues()
        return settings_of(
            KINDS[self.kind], runtime_config or {}, entry=self.entry, secrets=self._hidden
        )

    def has_setting(self, name: str) -> bool:
        """Whether its entry or the environment says it, as far as that can be known
        without the config."""
        setting = KINDS[self.kind].setting(name)
        assert setting is not None
        return is_given((self.entry or {}).get(name)) or variable_with(setting, self.entry) is not None

    def without_secrets(self, text: str) -> str:
        """*text* as it can be shown, such as what a library says of an address."""
        return self._hidden.scrub(text) if self._hidden is not None else text


def address_in(kind: str, name: str, text: str) -> address.Address | None:
    """What a library gets is read first: see ``recorders.address``."""
    setting = KINDS[kind].setting(name)
    assert setting is not None
    try:
        return address.read_address(setting, text)
    except ValueError as exc:
        raise ValueError(f"{kind}: `{name}` {exc}") from None


#: What a value of another kind is called.
_IS = {str: "a text", bool: "true or false", int: "a number", float: "a number", list: "a list"}

_FITS: dict[str, Callable[[Any], bool]] = {
    "text": lambda value: isinstance(value, str),
    "int": lambda value: isinstance(value, int) and not isinstance(value, bool),
    "bool": lambda value: isinstance(value, bool),
    "mapping": lambda value: isinstance(value, Mapping),
}


def problem_with(setting: Setting, value: Any) -> str | None:
    """Why *value* is none that *setting* can have, without the value."""
    if is_secret_ref(value):
        return None
    if not _FITS[setting.value](value):
        wanted = {"text": "a text", "int": "a whole number", "bool": "true or false", "mapping": "a mapping"}
        is_now = "a mapping" if isinstance(value, Mapping) else _IS.get(type(value), "something else")
        quoted = " Put it in quotes." if setting.value == "text" and isinstance(value, (int, float)) else ""
        return f"has to be {wanted[setting.value]}, not {is_now}.{quoted}"
    if setting.is_address:
        try:
            address.read_address(setting, value)
        except ValueError as exc:
            return str(exc)
    return None


assert set(_FITS) == set(VALUES)
