"""Notes which parameters a tool's code reads, to hold them against the tool's
table (``circuitry.plugins.tool_params``)."""

from __future__ import annotations

import functools
import importlib
import inspect
import pkgutil
from collections.abc import Iterator
from typing import Any

import pytest

import circuitry.plugins as plugins
from circuitry.plugins.factory import PLUGIN_REGISTRY
from circuitry.plugins.systemone import HOST_SETTING_NAMES
from circuitry.plugins.tool_params import params_of

#: What a plugin's class has for a step: ``cel`` has the second one, and
#: ``ask`` the third.
_ENTRANCES = ("execute", "evaluate", "answer")

#: Names that a tool only asks for to refuse them.
REFUSED: dict[str, frozenset[str]] = {"systemone": frozenset(HOST_SETTING_NAMES)}


class NotedParams(dict[str, Any]):
    """A step's ``params`` that notes each name that is asked for."""

    def __init__(self, params: dict[str, Any], read: set[str]) -> None:
        super().__init__(params)
        self.read = read

    def get(self, key: str, default: Any = None) -> Any:
        self.read.add(key)
        return super().get(key, default)

    def __getitem__(self, key: str) -> Any:
        self.read.add(key)
        return super().__getitem__(key)

    def __contains__(self, key: object) -> bool:
        self.read.add(str(key))
        return super().__contains__(key)

    def pop(self, key: str, *default: Any) -> Any:
        self.read.add(key)
        return super().pop(key, *default)


def _plugin_classes() -> Iterator[type]:
    for info in pkgutil.iter_modules(plugins.__path__):
        module = importlib.import_module(f"{plugins.__name__}.{info.name}")
        for value in vars(module).values():
            if (
                inspect.isclass(value)
                and value.__module__ == module.__name__
                and not getattr(value, "_is_protocol", False)
                and any(entrance in vars(value) for entrance in _ENTRANCES)
            ):
                yield value


def note_reads(monkeypatch: pytest.MonkeyPatch, reads: dict[str, set[str]]) -> None:
    """From here on, each tool that runs notes in *reads*, under its name, the
    parameters that its code asks for."""

    def noting(original: Any) -> Any:
        @functools.wraps(original)
        def run(self: Any, *args: Any, params: Any, **kwargs: Any) -> Any:
            if type(params) is dict:
                params = NotedParams(params, reads.setdefault(self.name, set()))
            return original(self, *args, params=params, **kwargs)

        return run

    for plugin in _plugin_classes():
        for entrance in _ENTRANCES:
            if entrance in vars(plugin):
                monkeypatch.setattr(plugin, entrance, noting(vars(plugin)[entrance]))


def reads_beyond_the_table(reads: dict[str, set[str]]) -> dict[str, list[str]]:
    """What was read and isn't a parameter in the tool's table."""
    beyond = {
        tool: sorted(
            names - {param.name for param in params_of(tool).params} - REFUSED.get(tool, set())
        )
        for tool, names in reads.items()
        if tool in PLUGIN_REGISTRY
    }
    return {tool: names for tool, names in beyond.items() if names}
