"""What is wrong with the ``params`` of a tool step, from the tool's table
(``circuitry.plugins.tool_params``), before the tool is called (#1179).

An error is what the tool refuses. What it only leaves out is a warning, and so
is an error where an ``on_error`` lets the run go on: a document that works goes
on working. A value that is filled in when the step runs is *open*: nothing is
said about it, nor about what depends on it.

electricity's ``tool_param_check`` says the same in the same words
(``electricity/scripts/generate_problem_corpus.py``).
"""

from __future__ import annotations

import re
from collections.abc import Callable, Iterable, Mapping
from contextlib import suppress
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, NamedTuple

from ..ask.step import known_when_it_runs
from ..generated_doc import _normalize_name
from ..secrets import is_secret_ref
from .document_check import near_miss, only_close_name
from .document_text import Document
from .finding import Finding, Rename, Replace
from .output_limit import MAX_OUTPUT_MB
from .provider_names import PlacedEffect, old_tool_names, placed_effects

if TYPE_CHECKING:
    from ..plugins.tool_params import OneOf, Param, ToolParams, When

__all__ = [
    "ParamProblem",
    "ToolParamFindings",
    "misspelled_params",
    "misspelled_params_of_used_documents",
    "param_problems",
    "tool_param_findings",
]

#: These look at all of their ``params`` themselves when a document is checked,
#: with sentences of their own.
_CHECK_THEMSELVES = frozenset({"ask", "cel"})

#: How a sentence says each kind of ``tool_params.KINDS``.
_A_KIND = {
    "text": "a text",
    "int": "a whole number",
    "number": "a number",
    "bool": "true or false",
    "ms": "a number of milliseconds",
    "mapping": "a mapping",
    "list": "a list",
    "list[text]": "a list of texts",
    "list[int]": "a list of whole numbers",
    "list[number]": "a list of numbers",
    "list[mapping]": "a list of mappings",
    "any": "a value",
}

#: The same for the kind of a value, :func:`_kind_of`.
_A_VALUE = {
    "text": "a text",
    "number": "a number",
    "bool": "true or false",
    "list": "a list",
    "mapping": "a mapping",
    "null": "empty",
    "date": "a date",
}

_NUMBERS = frozenset({"int", "number", "ms"})

#: A text that a tool can read as a number. What isn't ASCII is left to it.
_NUMBER_TEXT = re.compile(r"\s*[+-]?(?:[0-9][0-9_]*\.?[0-9_]*|\.[0-9][0-9_]*)(?:[eE][+-]?[0-9]+)?\s*")

_BOOL_TEXTS = {"true": True, "false": False}

#: The most characters of a value that a sentence shows.
_MAX_SHOWN = 60


@dataclass(frozen=True)
class ParamProblem:
    #: What is wrong, beginning with the tool or the parameter.
    sentence: str
    code: str
    is_error: bool
    #: The parameter it is about, if the step has it.
    key: Any = None
    #: Which entry of its list.
    entry: int | None = None
    #: What to write instead: the name of the parameter for ``unknown-key``,
    #: else its value.
    meant: str | None = None
    #: The step is refused for it whatever way the value came (``Param.strict``).
    is_strict: bool = False


class ToolParamFindings(NamedTuple):
    errors: list[Finding]
    warnings: list[Finding]


def tool_param_findings(
    document: Any, *, is_left_out: Callable[[PlacedEffect], bool] = lambda _: False
) -> ToolParamFindings:
    """What a check says of the ``params`` of each tool step of *document*, but
    not of those that *is_left_out*."""
    found = ToolParamFindings([], [])
    for placed in placed_effects(document):
        if is_left_out(placed):
            continue
        for problem in _problems_of_step(placed.effect):
            finding = _placed(problem, placed)
            is_error = problem.is_error and not placed.is_absorbed
            (found.errors if is_error else found.warnings).append(finding)
    return found


def misspelled_params(findings: Iterable[Finding]) -> list[Finding]:
    """Those of the warnings that a run says too, before its first step (#1267):
    of the names that no tool has."""
    return [finding for finding in findings if finding.code == "unknown-key"]


def misspelled_params_of_used_documents(
    document: Any,
    *,
    root_path: Document,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    file_cache: dict[Path, bytes] | None = None,
    is_left_out: Callable[[PlacedEffect], bool] = lambda _: False,
) -> list[Finding]:
    """The same of every document that *document* uses, itself or through
    another, and the tools there that have another name now, each once and with its path. The place is that of the step of
    *document* that leads there. What a template names isn't known yet. *came_in*
    as in :func:`circuitry.core.cycle_check.iter_use_children`."""
    from ..cli.library_sources import LibraryRegistry, LibrarySourceError
    from .cycle_check import _start, _text_in, follow_use, load_orch
    from .library_ref import build_registry

    registry: LibraryRegistry | None = None
    with suppress(LibrarySourceError):  # Not this check's to say.
        registry = build_registry(runtime)
    root_folder, came_in = _start(root_path, came_in, registry=registry, runtime=runtime)
    seen: set[tuple[Path, Path | None]] = set()
    found: list[Finding] = []

    def look_into(used: Any, folder: Path | None, came_in: Path | None, step: str | None) -> None:
        for placed in placed_effects(used):
            effect = placed.effect
            if _normalize_name(effect.get("type")) != "use":
                continue
            if step is None and is_left_out(placed):
                continue
            own_step = step if step is not None else placed.inline_in or placed.place
            named = ((kind, _text_in(effect, kind)) for kind in ("ref", "path", "orchestration"))
            kind, value = next((each for each in named if each[1]), ("", ""))
            there = value and follow_use(
                kind, value, parent_dir=folder, came_in=came_in, registry=registry,
                runtime=runtime,
            )  # fmt: skip
            if not there or (there.path, there.came_in) in seen:
                continue
            seen.add((there.path, there.came_in))
            child = load_orch(there.named, file_cache=file_cache)
            shown = there.path
            if root_folder is not None and shown.is_relative_to(root_folder):
                shown = shown.relative_to(root_folder)
            said = misspelled_params(tool_param_findings(child).warnings)
            for sentence in [*said, *old_tool_names(child)]:
                finding = Finding(f"{shown}: {sentence}", "child-document", own_step)
                if finding not in found:
                    found.append(finding)
            look_into(child, there.path.parent, there.came_in, own_step)

    look_into(document, root_folder, came_in, None)
    return found


def tool_param_errors(document: Any) -> list[str]:
    """The errors alone, each with the names on the way to its step: what a plan
    is refused with."""
    return [
        f"{placed.named_path}: {problem.sentence}"
        for placed in placed_effects(document)
        if not placed.is_absorbed
        for problem in _problems_of_step(placed.effect)
        if problem.is_error
    ]


def _problems_of_step(effect: Mapping[str, Any]) -> list[ParamProblem]:
    if _normalize_name(effect.get("type")) != "tool":
        return []
    params = effect.get("params")
    return param_problems(
        effect.get("provider"),
        params if isinstance(params, dict) else {},
        beside=[key for key in ("prompt", "model") if effect.get(key) is not None],
        has_params_json=effect.get("params_json") is not None,
    )


def _placed(problem: ParamProblem, placed: PlacedEffect) -> Finding:
    sentence = f"{placed.place}: {problem.sentence}"
    if placed.inline_in is not None:
        sentence = f"{placed.inline_in}.inline: {sentence}"
        return Finding(sentence, problem.code, placed.inline_in, key="inline")
    params = f"{placed.place}.params"
    if problem.key is None:
        return Finding(sentence, problem.code, params)
    if not isinstance(problem.key, str):
        return Finding(sentence, problem.code, params)
    if problem.code in ("unknown-key", "no-effect", "conflicting-keys"):
        fix = Rename(problem.meant) if problem.meant is not None else None
        return Finding(sentence, problem.code, params, key=problem.key, fix=fix)
    entry = "" if problem.entry is None else f"[{problem.entry}]"
    value_fix = Replace(problem.meant) if problem.meant is not None else None
    return Finding(sentence, problem.code, f"{params}.{problem.key}{entry}", fix=value_fix)


def param_problems(
    provider: Any,
    params: Mapping[Any, Any],
    *,
    beside: Iterable[str] = (),
    has_params_json: bool = False,
    is_open: Callable[[Any], bool] = known_when_it_runs,
) -> list[ParamProblem]:
    """What is wrong with *params* for the tool *provider*; nothing for one that
    isn't Circuitry's own. *beside* are the parameters that the step gives beside
    its ``params``. With *has_params_json* more can come when the step runs."""
    from ..plugins.factory import PLUGIN_REGISTRY
    from ..plugins.tool_params import params_of

    tool = _normalize_name(provider)
    if tool is None or tool not in PLUGIN_REGISTRY or tool in _CHECK_THEMSELVES:
        return []
    try:
        table = params_of(tool)
    except ImportError:  # One that somebody else has put into the registry.
        return []
    return _Step(tool, table, params, set(beside), has_params_json, is_open).problems()


class _Step:
    def __init__(
        self,
        tool: str,
        table: ToolParams,
        params: Mapping[Any, Any],
        beside: set[str],
        has_params_json: bool,
        is_open: Callable[[Any], bool],
    ) -> None:
        self.tool = tool
        self.table = table
        self.params = params
        self.beside = beside
        self.has_params_json = has_params_json
        self._is_open = is_open
        self.known = {param.name: param for param in table.params}
        #: Its name is a template: it can be any of them.
        self.has_open_name = any(isinstance(key, str) and "{{" in key for key in params)
        self.found: list[ParamProblem] = []

    def is_open(self, value: Any) -> bool:
        return self._is_open(value) or is_secret_ref(value)

    def _is_open_for(self, param: Param, value: Any) -> bool:
        # A secret isn't filled in where only a text will do.
        return self._is_open(value) if param.strict else self.is_open(value)

    def is_given(self, name: str) -> bool:
        return name in self.beside or self.params.get(name) is not None

    def problems(self) -> list[ParamProblem]:
        mode = self._mode()
        meant: set[str] = set()
        for key, value in self.params.items():
            param = self.known.get(key) if isinstance(key, str) else None
            if param is None:
                self._unknown(key, mode, meant)
            elif value is None or self._is_open_for(param, value) or self.has_params_json:
                continue
            elif param.name == self.table.mode_param and self.table.modes:
                if not _is_nothing(value):
                    self._value(param, value)
            elif param.modes and mode.name is None:
                continue
            elif not param.counts_in(mode.name):
                self._not_in_this_mode(param, mode)
            elif _counts_as_nothing(param, value) or not self._is_beside_what_it_needs(
                param, value
            ):
                continue
            else:
                self._value(param, value)
        if not self.has_params_json and not self.has_open_name:
            self._missing(mode, meant)
        for group in self.table.one_of:
            if not self.has_params_json and group.counts_in(mode.name):
                self._more_than_one(group)
        if not self.has_params_json:
            self._not_together(mode)
        return self.found

    # The mode

    def _mode(self) -> _Mode:
        """What is known of the mode of the step."""
        table = self.table
        if not table.modes:
            return _Mode(None, is_known=True)
        written = self.params.get(table.mode_param)
        if self.has_params_json or self.has_open_name or self.is_open(written):
            return _Mode(None)
        if written is None or written == "":
            return _Mode(table.default_mode, is_known=table.default_mode is not None)
        name = written.lower() if isinstance(written, str) else None
        return _Mode(name, is_known=True) if name in table.mode_names else _Mode(None)

    def _in_mode(self, mode: _Mode) -> str:
        return f" in {self.table.mode_param} {mode.name!r}" if mode.name is not None else ""

    # Names

    def _unknown(self, key: Any, mode: _Mode, meant: set[str]) -> None:
        if (isinstance(key, str) and "{{" in key) or key == MAX_OUTPUT_MB:
            return
        if self.tool == "systemone":
            from ..plugins.systemone import HOST_SETTING_NAMES

            # It refuses them itself, and says why.
            if key in HOST_SETTING_NAMES:
                return
        takes = [
            param.name
            for param in self.table.params
            if param.counts_in(mode.name) or not mode.is_known
        ]
        free = [name for name in (*takes, MAX_OUTPUT_MB) if not self.is_given(name)]
        close = near_miss(key, frozenset(free)) if isinstance(key, str) else None
        sentence = f"the tool {self.tool!r} has no parameter {key!r}"
        if close is None:
            where = f"In {self.table.mode_param} {mode.name!r} it" if mode.name else "It"
            sentence += f": it is ignored. {where} takes {_listed(takes, 'and')}."
            self._add(sentence, "unknown-key", False, key)
            return
        is_needed = not self.has_params_json and self._needs(close, mode)
        meant.add(close)
        sentence += f" — did you mean {close!r}"
        sentence += ", which it needs?" if is_needed else "? As written it is ignored."
        self._add(sentence, "unknown-key", is_needed, key, meant=close)

    def _needs(self, name: str, mode: _Mode) -> bool:
        """Whether the step can't work without *name*, which it doesn't have."""
        param = self.known.get(name)
        if param is None:
            return False
        return self._is_needed(param, mode) or any(
            name in group.names for group in self._groups_without_one(mode)
        )

    def _is_needed(self, param: Param, mode: _Mode) -> bool:
        if param.needed_with is not None and self._holds(param.needed_with):
            return True
        if not mode.is_known:
            return param.needed is True and not param.modes
        return param.needed_in(mode.name)

    def _groups_without_one(self, mode: _Mode) -> list[OneOf]:
        return [
            group
            for group in self.table.one_of
            if group.needed
            and (group.counts_in(mode.name) if mode.is_known else not group.modes)
            and not any(self.is_given(name) for name in group.names)
        ]

    def _missing(self, mode: _Mode, meant: set[str]) -> None:
        for param in self.table.params:
            if self.is_given(param.name) or param.name in meant:
                continue
            if not self._is_needed(param, mode):
                continue
            when = param.needed_with
            where = (
                self._with(when)
                if when is not None and self._holds(when) and not param.needed_in(mode.name)
                else self._in_mode(mode)
                if param.modes or isinstance(param.needed, tuple)
                else ""
            )
            comma = "," if where else ""
            self._add(
                f"the tool {self.tool!r} needs {param.name!r}, {_a_kind(param)}{comma}{where}.",
                "missing-key",
                True,
            )
        for group in self._groups_without_one(mode):
            if meant.isdisjoint(group.names):
                where = self._in_mode(mode) if group.modes else ""
                names = _listed(group.names, "or")
                self._add(f"the tool {self.tool!r} needs {names}{where}.", "missing-key", True)

    # What doesn't count here

    def _not_in_this_mode(self, param: Param, mode: _Mode) -> None:
        self._add(
            f"the tool {self.tool!r} doesn't use {param.name!r}{self._in_mode(mode)}, "
            f"only in {_listed(param.modes, 'and')}: it is ignored.",
            "no-effect",
            False,
            param.name,
        )

    def _is_beside_what_it_needs(self, param: Param, value: Any) -> bool:
        when = param.only_with
        if when is None or self._holds(when) is not False:
            return True
        if _is_nothing(value):
            return False
        ignored = "" if when.refused else ": it is ignored"
        self._add(
            f"the tool {self.tool!r} takes {param.name!r} only{self._with(when)}{ignored}.",
            "no-effect",
            when.refused,
            param.name,
        )
        return False

    def _holds(self, when: When) -> bool | None:
        """Whether *when* is so; ``None`` where only the run, a setting, or the
        tool says it."""
        from ..plugins.tool_params import NO_DEFAULT

        other = self.known[when.param]
        value = self.params.get(when.param)
        if self.has_open_name:
            return None
        if value is not None and _is_nothing(value) and other.kind != "bool":
            return None
        if not when.values:
            # What the run fills in can turn out to be nothing.
            return None if self.is_open(value) else self.is_given(when.param)
        if value is None:
            value = None if other.default is NO_DEFAULT else other.default
        if value is None or self.is_open(value):
            return None
        value = _as_written(value, other)
        return None if value is None else value in when.values

    def _with(self, when: When) -> str:
        if not when.values:
            return f" with {when.param!r}"
        return f" when {when.param!r} is {_listed(when.values, 'or')}"

    def _more_than_one(self, group: OneOf) -> None:
        # One that is true or false only counts when it is true, and one that the
        # run fills in can turn out to be nothing.
        given = [
            name
            for name in group.names
            if not _is_nothing(self.params.get(name))
            and not self.is_open(self.params[name])
            and (self.known[name].kind != "bool" or self.params[name] is True)
        ]
        if len(given) < 2 or group.more == "all":
            return
        if group.more == "refused":
            not_all = "both" if len(given) == 2 else "more than one of them"
            sentence = f"the tool {self.tool!r} takes {_listed(given, 'or')}, not {not_all}."
            self._add(sentence, "conflicting-keys", True, given[1])
            return
        for name in given[1:]:
            self._add(
                f"the tool {self.tool!r} takes {given[0]!r} and then doesn't use {name!r}: "
                "it is ignored.",
                "no-effect",
                False,
                name,
            )

    def _not_together(self, mode: _Mode) -> None:
        for refusal in self.table.refusals:
            if all(
                mode.name in when.values
                if when.param == self.table.mode_param
                else self._holds(when)
                for when in refusal.when
            ):
                last = refusal.when[-1].param
                self._add(f"the tool {self.tool!r}: {refusal.says}", "conflicting-keys", True, last)

    # Values

    def _value(self, param: Param, value: Any) -> None:
        name = f"{param.name!r} of the tool {self.tool!r}"
        kind = _kind_of(value)
        if not _fits(param, value, kind):
            if "any" in param.also_takes or kind in param.also_takes:
                return
            ignored = ": it is ignored" if param.leaves_out else ""
            self._add(
                f"{name} has to be {_a_kind(param)}, not {_A_VALUE[kind]}{ignored}."
                f"{_how_to_write_it(param, kind)}",
                "wrong-type",
                not param.leaves_out,
                param.name,
                is_strict=param.strict,
            )
            return
        for index, entry in enumerate(value) if isinstance(value, list) else ():
            if self.is_open(entry):
                continue
            wanted = next((k[5:-1] for k in param.kinds if k.startswith("list[")), "any")
            if not param.any_entries and not _is_a(wanted, entry, True):
                self._add(
                    f"{name} has to be {_a_kind(param)}, and entry {index + 1} is "
                    f"{_A_VALUE[_kind_of(entry)]}.",
                    "wrong-type",
                    True,
                    param.name,
                    entry=index,
                )
                return
            if param.values and not self._is_possible(param, entry, index):
                return
        if param.values and not isinstance(value, list):
            self._is_possible(param, value, None)

    def _is_possible(self, param: Param, value: Any, entry: int | None) -> bool:
        written = _as_written(value, param)
        possible = param.values
        if isinstance(written, str) and param.any_case:
            possible = tuple(each.lower() for each in possible)
        if written is None or written in possible or written == "":
            return True
        texts = [each for each in param.values if isinstance(each, str)]
        close = only_close_name(value, texts) if isinstance(value, str) else None
        hint = f" — did you mean {close!r}?" if close is not None else "."
        self._add(
            f"{param.name!r} of the tool {self.tool!r} can't be {_shown(value)}{hint} "
            f"It can be {_listed(param.values, 'or')}.",
            "invalid-value",
            True,
            param.name,
            entry=entry,
            meant=close,
        )
        return False

    def _add(
        self,
        sentence: str,
        code: str,
        is_error: bool,
        key: Any = None,
        *,
        entry: int | None = None,
        meant: str | None = None,
        is_strict: bool = False,
    ) -> None:
        self.found.append(ParamProblem(sentence, code, is_error, key, entry, meant, is_strict))


class _Mode(NamedTuple):
    #: ``None`` for a tool without modes, and where it isn't known.
    name: str | None
    is_known: bool = False


def _listed(names: Iterable[Any], last: str) -> str:
    *first, end = [_shown(name) for name in names]
    return f"{', '.join(first)} {last} {end}" if first else end


def _shown(value: Any) -> str:
    if isinstance(value, bool):
        return str(value).lower()
    if isinstance(value, str) and len(value) > _MAX_SHOWN:
        value = f"{value[:_MAX_SHOWN]}..."
    return repr(value)


def _a_kind(param: Param) -> str:
    return " or ".join(_A_KIND[kind] for kind in param.kinds)


def _how_to_write_it(param: Param, kind: str) -> str:
    """What makes a text of a value of *kind*, for a *param* that takes nothing else;
    or how *param* is written, where its table says it."""
    if param.written:
        return f" Write it as {param.written}."
    if kind in ("list", "mapping"):
        return " {from: <path>, as: json} passes it as JSON text." if param.or_json else ""
    if param.takes_only_text:
        return ' Put it in quotes, or write "{{prime.<step>.value}}" for the value of a step.'
    return ""


def _is_nothing(value: Any) -> bool:
    """Whether *value* is empty, false or 0. Many tools take that as if it weren't
    there, and a template can render to it; one that refuses it says so itself."""
    return not (value.strip() if isinstance(value, str) else value)


def _counts_as_nothing(param: Param, value: Any) -> bool:
    """Whether the tool takes *value* as if *param* weren't there. For a strict
    text, only an empty text can be that."""
    is_strict_text = param.strict and param.kind == "text"
    return _is_nothing(value) and (isinstance(value, str) or not is_strict_text)


def _kind_of(value: Any) -> str:
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, (int, float)):
        return "number"
    if isinstance(value, str):
        return "text"
    if isinstance(value, list):
        return "list"
    return "mapping" if isinstance(value, dict) else "date"


def _fits(param: Param, value: Any, kind: str) -> bool:
    return any(_is_a(wanted, value, param.text_too) for wanted in param.kinds)


def _is_a(wanted: str, value: Any, text_too: bool) -> bool:
    """Whether a tool can take *value* where it wants the kind *wanted*. For a
    number, true or false is 1 or 0, and a whole number loses its fraction."""
    kind = _kind_of(value)
    if wanted == "any":
        return True
    if wanted in _NUMBERS:
        if kind == "text":
            return text_too and (not value.isascii() or _NUMBER_TEXT.fullmatch(value) is not None)
        return kind in ("number", "bool")
    if wanted == "bool":
        return kind == "bool" or (
            kind == "text" and text_too and value.strip().lower() in _BOOL_TEXTS
        )
    return kind == ("list" if wanted.startswith("list") else wanted)


def _as_written(value: Any, param: Param) -> Any:
    """*value* as the table writes one of *param*'s; ``None`` where only the tool
    can say what it is."""
    if param.kind == "bool":
        if isinstance(value, str):
            return _BOOL_TEXTS.get(value.strip().lower())
        return value if isinstance(value, bool) else None
    if param.kind in _NUMBERS:
        if isinstance(value, str):
            return int(value) if value.isascii() and value.isdigit() else None
        return value if isinstance(value, int) and not isinstance(value, bool) else None
    if not isinstance(value, str):
        return None
    # The tool may take away the spaces around it.
    value = value.strip()
    return value.lower() if param.any_case else value
