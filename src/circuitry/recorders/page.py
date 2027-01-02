"""The table of recorders (``recorders.kinds``) as others read it: a page in Markdown for
people, JSON for programs."""

from __future__ import annotations

import json
from typing import Any

from ..python_libraries import how_to_add, libraries_of, without_version
from .kinds import VALUES, RecorderKind, Setting


def recorder_json(kind: RecorderKind) -> dict[str, Any]:
    """*kind* for programs: one recorder of ``schema/recorders.json``."""
    shown: dict[str, Any] = {"group": kind.group, "about": kind.about, "module": kind.module}
    if libraries := _libraries(kind):
        shown["extra"] = kind.extra
        shown["libraries"] = libraries
    if kind.setup:
        shown["setup"] = kind.setup
    if kind.only_once:
        shown["only_once"] = kind.only_once
    shown["settings"] = [_setting_json(setting) for setting in kind.settings]
    if kind.one_of:
        shown["one_of"] = [list(names) for names in kind.one_of]
    shown["example"] = example(kind)
    return shown


def _setting_json(setting: Setting) -> dict[str, Any]:
    shown: dict[str, Any] = {
        "name": setting.name,
        "kind": setting.value,
        "about": setting.about,
        "needed": setting.needed,
    }
    if setting.default is not None:
        shown["default"] = setting.default
    if setting.default_about:
        shown["default_about"] = setting.default_about
    if setting.variables:
        shown["variables"] = list(setting.variables)
    if setting.is_secret:
        shown["secret"] = True
    if setting.example:
        shown["example"] = setting.example
    if setting.old_names:
        shown["old_names"] = list(setting.old_names)
    return shown


def _libraries(kind: RecorderKind) -> list[str]:
    return [without_version(it) for it in libraries_of(kind.extra, for_a_text=True)] if kind.extra else []


def example(kind: RecorderKind) -> str | dict[str, Any]:
    """An entry of ``runtime.record_to`` that has what *kind* needs."""
    wanted = [it.name for it in kind.settings if it.needed]
    wanted += [name for name in (kind.one_of[0] if kind.one_of else ()) if name not in wanted]
    path = kind.setting("path")
    if path is not None and kind.name != "jsonl":
        wanted.append("path")
    if kind.name == "postgres":
        wanted.append("url")
    if not wanted:
        return kind.name
    return {"kind": kind.name, **{name: _example_of(kind, name) for name in wanted}}


def _example_of(kind: RecorderKind, name: str) -> Any:
    setting = kind.setting(name)
    assert setting is not None
    if setting.is_secret and setting.name != "host" and ("password" in setting.example or not setting.example):
        return {"secret": f"{kind.name}_{name}"}
    if setting.example:
        return setting.example
    return {"path": f"runs.{'duckdb' if kind.name == 'duckdb' else 'db'}", "brokers": "localhost:9092"}.get(name, "runs")


def without_it(setting: Setting) -> str:
    """What a recorder does when nobody says *setting*."""
    if setting.needed:
        return "**an error**"
    if setting.default is not None:
        return f"`{setting.default if isinstance(setting.default, str) else json.dumps(setting.default)}`"
    return setting.default_about or "nothing"


def _what_it_does(setting: Setting) -> str:
    said = [setting.about]
    if setting.example:
        said.append(f"Such as `{setting.example}`.")
    if setting.old_names:
        said.append(f"It was called `{setting.old_names[0]}` before, which goes on working.")
    return " ".join(said)


def settings_table(kind: RecorderKind) -> str:
    rows = [("Setting", "Value", "Without it", "Variable", "What it does")]
    rows.append(("---",) * 5)
    rows += [
        (
            f"`{setting.name}`",
            VALUES[setting.value],
            without_it(setting),
            ", ".join(f"`{name}`" for name in setting.variables) or "none",
            _what_it_does(setting),
        )
        for setting in kind.settings
    ]
    return "".join("| " + " | ".join(cell.replace("|", "\\|") for cell in row) + " |\n" for row in rows)


def needs(kind: RecorderKind, where: str = "") -> list[str]:
    """Whole sentences. *where* leads to how to add a library."""
    libraries = [f"`{name}`" for name in _libraries(kind)]
    if libraries:
        *first, last = libraries
        named = f"{', '.join(first)} and {last}" if first else last
        said = [f"It needs the {'libraries' if first else 'library'} {named}{where}."]
    else:
        said = ["It needs nothing to be installed."]
    if kind.setup:
        said.append(kind.setup)
    if kind.one_of:
        ways = ", or ".join(" and ".join(f"`{name}`" for name in names) for names in kind.one_of)
        said.append(f"It has to have {ways}.")
    if kind.only_once:
        said.append(f"It can be there only once: {kind.only_once}.")
    return said


def recorder_markdown(kind: RecorderKind, *, level: int = 1, where: str = "") -> str:
    """The page of *kind*."""
    entry = json.dumps({"runtime": {"record_to": [example(kind)]}}, ensure_ascii=False)
    parts = [
        f"{'#' * level} {kind.name}",
        kind.about,
        " ".join(needs(kind, where)),
        f"```json\n{entry}\n```",
        settings_table(kind).rstrip("\n"),
    ]
    return "\n\n".join(parts) + "\n"


def adding(kind: RecorderKind) -> str | None:
    """How to add its libraries to the environment that this runs in."""
    libraries = libraries_of(kind.extra) if kind.extra else ()
    return how_to_add(*libraries) if libraries else None
