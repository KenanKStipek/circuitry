"""A tool's table (``tool_params``) as others read it: a page in Markdown for
people, JSON for programs, and a short text for a model that writes a step."""

from __future__ import annotations

import json
import re
from collections.abc import Iterable
from dataclasses import replace
from typing import Any

from ..python_libraries import command_to_add, how_to_add, libraries_of, without_version
from .tool_params import KINDS, NO_DEFAULT, OneOf, Param, Refusal, ToolParams, When


def _plain(value: Any) -> Any:
    return [_plain(item) for item in value] if isinstance(value, tuple) else value


def _when_json(when: When) -> dict[str, Any]:
    shown: dict[str, Any] = {"param": when.param}
    if when.values:
        shown["values"] = _plain(when.values)
    if when.refused:
        shown["refused"] = True
    return shown


def _param_json(param: Param) -> dict[str, Any]:
    shown: dict[str, Any] = {
        "name": param.name,
        "kinds": list(param.kinds),
        "about": param.about,
        "needed": _plain(param.needed),
    }
    if param.modes:
        shown["modes"] = list(param.modes)
    if param.default is not NO_DEFAULT:
        shown["default"] = _plain(param.default)
    if param.default_about:
        shown["default_about"] = param.default_about
    if param.values:
        shown["values"] = _plain(param.values)
        shown["any_case"] = param.any_case
    if not param.text_too:
        shown["text_too"] = False
    if param.also_takes:
        shown["takes_too"] = list(param.also_takes)
    if param.leaves_out:
        shown["leaves_out"] = True
    if param.strict:
        shown["strict"] = True
    if param.written:
        shown["written"] = param.written
    if param.or_json:
        shown["or_json"] = True
    if param.any_entries:
        shown["any_entries"] = True
    if param.only_with is not None:
        shown["only_with"] = _when_json(param.only_with)
    if param.needed_with is not None:
        shown["needed_with"] = _when_json(param.needed_with)
    if param.trusted_only:
        shown["trusted_only"] = param.trusted_only
    if param.each:
        shown["each"] = [_param_json(key) for key in param.each]
    return shown


def _one_of_json(group: OneOf) -> dict[str, Any]:
    shown: dict[str, Any] = {
        "names": list(group.names),
        "needed": group.needed,
        "more": group.more,
        "same": group.same,
    }
    if group.modes:
        shown["modes"] = list(group.modes)
    return shown


def _refusal_json(refusal: Refusal) -> dict[str, Any]:
    return {"when": [_when_json(when) for when in refusal.when], "says": refusal.says}


def tool_json(table: ToolParams) -> dict[str, Any]:
    """*table* for programs: one tool of ``schema/tool-params.json``."""
    shown: dict[str, Any] = {
        "group": table.group,
        "about": table.about,
        "electricity": table.electricity,
    }
    if table.old_name_of:
        shown["old_name_of"] = table.old_name_of
    if table.extra:
        shown["extra"] = table.extra
    if libraries := _named(table):
        shown["libraries"] = libraries
    if table.programs:
        shown["programs"] = list(table.programs)
    if table.keys:
        shown["keys"] = list(table.keys)
    if table.setup:
        shown["setup"] = table.setup
    if table.modes:
        shown["mode_param"] = table.mode_param
        shown["modes"] = [{"name": mode.name, "about": mode.about} for mode in table.modes]
    shown["params"] = [_param_json(param) for param in table.params]
    if table.one_of:
        shown["one_of"] = [_one_of_json(group) for group in table.one_of]
    if table.refusals:
        shown["refusals"] = [_refusal_json(refusal) for refusal in table.refusals]
    shown["example"] = table.example.strip("\n") + "\n"
    return shown


def _written(value: Any) -> str:
    """*value* as it stands in a document."""
    if value == "":
        return "an empty text"
    return f"`{value if isinstance(value, str) else json.dumps(value)}`"


def _listed(values: Iterable[Any], last: str = "and") -> str:
    *first, end = [_written(value) for value in values]
    return f"{', '.join(first)} {last} {end}" if first else end


def _with(when: When) -> str:
    if not when.values:
        return f"with `{when.param}`"
    if len(when.values) == 1 and when.values[0] != "":
        value = when.values[0]
        return f"with `{when.param}: {value if isinstance(value, str) else json.dumps(value)}`"
    return f"when `{when.param}` is {_listed(when.values, 'or')}"


def _without_it(param: Param, one_of: Iterable[OneOf]) -> str:
    """What a step without *param* gets."""
    if param.needed is True:
        return "**an error**"
    default = param.default_about
    if not default:
        chosen = any(group.needed and param.name in group.names for group in one_of)
        default = "see below" if chosen else "nothing"
    if param.default is not NO_DEFAULT:
        default = (
            _listed(param.default) if isinstance(param.default, tuple) else _written(param.default)
        )
    errors = ""
    if param.needed:
        errors = f"**an error** in {_listed(param.needed)}"
    elif param.needed_with is not None:
        errors = f"**an error** {_with(param.needed_with)}"
    if errors:
        return errors if default == "nothing" else f"{errors}, otherwise {default}"
    return default


def _what_it_does(param: Param) -> str:
    said = [param.about]
    if len(param.values) > 1:
        said.append(f"One of {_listed(param.values, 'or')}.")
    if not param.text_too:
        said.append("It can't be a text, so a template can't give it.")
    if param.only_with is not None:
        said.append(f"Only {_with(param.only_with)}.")
    if param.trusted_only:
        said.append(param.trusted_only)
    return " ".join(said)


def _table(head: tuple[str, ...], rows: list[tuple[str, ...]]) -> str:
    lines = [head, tuple("---" for _ in head)]
    lines += [tuple(cell.replace("|", "\\|") for cell in row) for row in rows]
    return "".join("| " + " | ".join(line) + " |\n" for line in lines)


def params_table(table: ToolParams, mode: str | None = None) -> str:
    """The parameters of *table* as a table in Markdown, or those that count
    in *mode* only."""
    params = [
        param
        for param in table.params
        if mode is None or (param.counts_in(mode) and param.name != table.mode_param)
    ]
    some_modes = mode is None and any(param.modes for param in params)
    return _rows(params, table.one_of, some_modes)


def _rows(params: Iterable[Param], one_of: Iterable[OneOf], some_modes: bool = False) -> str:
    rows: list[tuple[str, ...]] = []
    for param in params:
        row = (
            f"`{param.name}`",
            " or ".join(KINDS[kind] for kind in param.kinds),
            *((", ".join(f"`{name}`" for name in param.modes) or "all",) if some_modes else ()),
            _without_it(param, one_of),
            _what_it_does(param),
        )
        rows.append(row)
    head = ("Parameter", "Value", *(("Mode",) if some_modes else ()), "Without it", "What it does")
    return _table(head, rows)


def entries(table: ToolParams) -> list[str]:
    """What an entry of a parameter can have, for those that have entries with
    keys of their own: a sentence and a table for each."""
    said: list[str] = []
    done: list[tuple[str, tuple[Param, ...]]] = []
    left = [*table.params]
    while left:
        param = left.pop(0)
        if not param.each or (param.name, param.each) in done:
            continue
        done.append((param.name, param.each))
        left += param.each
        said.append(
            f"You choose the names in `{param.name}`. Under each name there can be:"
            if param.kind == "mapping"
            else f"An entry of `{param.name}` can be a mapping, with:"
        )
        said.append(_rows(param.each, ()).rstrip("\n"))
    return said


def together(table: ToolParams) -> list[str]:
    """What there is to know about the parameters that belong together."""
    said = []
    bools = {param.name for param in table.params if param.kind == "bool"}
    for group in table.one_of:
        where = f"In {_listed(group.modes)}, " if group.modes else ""
        names = _listed(
            (f"{name}: true" if name in bools else name for name in group.names),
            "or" if group.needed else "and",
        )
        if group.same:
            text = (
                f"{names} has to be there. They are names for the same thing, "
                "and the first one that is there counts."
            )
        elif group.needed:
            text = {
                "refused": f"exactly one of {names} has to be there.",
                "first": f"{names} has to be there. The first one that is there counts.",
                "all": f"{names} has to be there, or both.",
            }[group.more]
        else:
            text = {
                "refused": f"{names} can't stand in the same step.",
                "first": f"only the first one of {names} that is there counts.",
                "all": f"{names} can stand in the same step.",
            }[group.more]
        said.append(where + (text if where else text[0].upper() + text[1:]))
    # Each sentence says itself what it is about.
    said += [refusal.says for refusal in table.refusals]
    return said


def _libraries(table: ToolParams) -> tuple[str, ...]:
    """Those that this Python needs for the tool."""
    return table.libraries or libraries_of(table.extra)


def _named(table: ToolParams) -> list[str]:
    """The same for a text or a file, which any Python may write."""
    return [without_version(it) for it in table.libraries or libraries_of(table.extra, for_a_text=True)]


def adding(table: ToolParams) -> list[str]:
    """The lines that say how to add the libraries of *table* to the environment
    that this runs in."""
    if not _libraries(table):
        return []
    lines = ["", how_to_add(*_libraries(table))]
    if table.library_for and command_to_add(*_libraries(table)) is not None:
        lines += ["", "Or only what one of them needs:", ""]
        lines += [f"{one}: {command_to_add(library)}" for one, library in table.library_for]
    return lines


def needs(table: ToolParams, where: str = "") -> list[str]:
    """What the tool needs on the computer that it runs on, and which of the
    two runners has it: whole sentences. *where* leads to how to add a library."""
    said = []
    if table.library_for:
        each = [f"`{one}` needs `{library}`" for one, library in table.library_for]
        said.append(f"{', '.join(each[:-1])} and {each[-1]}{where}.")
    elif libraries := _named(table):
        noun = "library" if len(libraries) == 1 else "libraries"
        said.append(f"It needs the {noun} {_listed(libraries)}{where}.")
    if len(table.programs) == 1:
        said.append(f"It runs the program `{table.programs[0]}`, which has to be on your computer.")
    elif table.programs:
        said.append(
            f"It runs {_listed(table.programs, 'or')}: the first one that is on your computer."
        )
    if table.keys:
        said.append(f"It reads {_listed(table.keys)} from the environment.")
    if table.setup:
        said.append(table.setup)
    said.append(
        "Both `cof` and electricity run it."
        if table.electricity
        else "Only `cof` runs it: electricity doesn't have it yet."
    )
    return said


def tool_markdown(
    tool: str, table: ToolParams, *, level: int = 1, more: str = "", where: str = ""
) -> str:
    """The page of *tool*. *more* is a sentence that says where there is more, and
    *where* as for :func:`needs`."""
    parts = [f"{'#' * level} {tool}", table.about, " ".join([*needs(table, where), *filter(None, [more])])]
    if table.modes:
        rows: list[tuple[str, ...]] = [(f"`{mode.name}`", mode.about) for mode in table.modes]
        parts.append(_table((f"`{table.mode_param}`", "What it does"), rows).rstrip("\n"))
    parts.append(params_table(table).rstrip("\n"))
    parts += together(table)
    parts += entries(table)
    parts.append(f"```yaml\n{table.example.strip()}\n```")
    return "\n\n".join(parts) + "\n"


#: A value of an example that is nothing but a reference.
_REFERENCE = re.compile(r'"\{\{\{([\w.]+)\}\}\}"')


def _brief_param(param: Param, table: ToolParams) -> list[str]:
    kinds = " or ".join(KINDS[kind] for kind in param.kinds)
    if len(param.values) > 1:
        kinds = " | ".join(
            '""' if value == "" else value if isinstance(value, str) else json.dumps(value)
            for value in param.values
        )
    rest = "".join(f"; {fact}" for fact in _brief_facts(param, table))
    lines = [f"  {param.name}: {kinds}{rest}"]
    if param.name != table.mode_param or not table.modes:
        lines[0] += f". {param.about}"
    if not param.text_too:
        lines[0] += " Not a text or a template."
    if param.trusted_only:
        lines[0] += f" {param.trusted_only}"
    for key in param.each:
        lines += [f"  {line}" for line in _brief_param(key, table)]
    return lines


def _brief_facts(param: Param, table: ToolParams) -> Iterable[str]:
    if param.needed is True:
        yield "NEEDED"
    elif param.needed:
        yield f"NEEDED in {', '.join(param.needed)}"
    if param.needed_with is not None:
        yield f"NEEDED {_with(param.needed_with)}"
    if param.modes and param.modes != param.needed:
        yield f"only in {', '.join(param.modes)}"
    if param.only_with is not None:
        yield f"only {_with(param.only_with)}"
    if param.default is not NO_DEFAULT or param.default_about:
        yield f"without it {_without_it(replace(param, needed=False, needed_with=None), ())}"


def tool_brief(tool: str, table: ToolParams) -> str:
    """*table* in few words, for a model that writes a step with *tool*. It can
    stand in a template: a reference in the example is ``{from: ...}``."""
    lines = [f"{tool}: {table.about}"]
    lines += [line for param in table.params for line in _brief_param(param, table)]
    lines += [f"  {sentence}" for sentence in together(table)]
    if table.setup:
        lines.append(f"  {table.setup}")
    lines.append("  Example:")
    example = _REFERENCE.sub(r"{from: \1}", table.example.strip())
    lines += [f"    {line}" for line in example.splitlines()]
    return "\n".join(lines).replace("`", "") + "\n"
