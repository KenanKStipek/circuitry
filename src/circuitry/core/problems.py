"""What a check says, as data: ``cof check --json``'s ``problems``.

:func:`problems` finds the place of each :class:`~.finding.Finding` in the
document's text, and the edit that puts it right where there is a single clear
one. electricity's ``inspect`` follows the same rules; both are compared over
the same documents (``electricity/scripts/generate_problem_corpus.py``).
"""

from __future__ import annotations

import json
import re
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass, replace
from typing import Any

import yaml  # type: ignore[import-untyped]

from .document_check import near_miss
from .finding import (
    BareInput,
    Finding,
    RecordersOfToday,
    Rename,
    Replace,
    Rewrite,
    StateName,
    ToolOfAKind,
)
from .positions import (
    Document,
    Node,
    Position,
    Span,
    compose_json_with_positions,
    compose_with_positions,
)
from .prompt_compose import all_effect_names
from .state_ns import NAMESPACES, declared_input_names, root_effect_names
from .yaml_load import read_yaml

__all__ = ["finding_of", "lines_at", "problems"]

#: The most mappings that ``<<`` brings into one, and how deep it is followed.
_MAX_MERGED = 1000
_MAX_MERGE_DEPTH = 64

_PLAIN_KEY = re.compile(r"[A-Za-z][A-Za-z0-9_]*\Z")


def finding_of(exc: BaseException) -> Finding:
    """What *exc* says, with the code and the place that came with it."""
    first = exc.args[0] if exc.args else None
    if isinstance(first, Finding):
        return first
    message = str(exc)
    if isinstance(exc, json.JSONDecodeError):
        return Finding(message, "json-syntax", mark=(exc.lineno - 1, exc.colno - 1))
    if isinstance(exc, yaml.reader.ReaderError):
        # A character of the whole text, not of a line.
        return Finding(message, "yaml-syntax", mark=(0, exc.position))
    if isinstance(exc, yaml.MarkedYAMLError):
        # A tag that nobody knows is YAML, but nothing a document can say.
        syntax = not isinstance(exc, yaml.constructor.ConstructorError)
        mark = exc.problem_mark or exc.context_mark
        return Finding(
            message,
            "yaml-syntax" if syntax else "other",
            mark=(mark.line, mark.column) if mark is not None else None,
        )
    return Finding(message, "other")


def problems(
    text: str,
    suffix: str,
    errors: Iterable[str],
    warnings: Iterable[str],
    read: Callable[[], Any],
) -> list[dict[str, Any]]:
    """One problem for each of *errors* and then of *warnings*, in their
    order. *text* is the file as it is, *suffix* its format; *read* gives the
    document it holds, for the few fixes that depend on all of it."""
    errors, warnings = list(errors), list(warnings)
    if not errors and not warnings:
        return []
    document = _compose(text, suffix)
    marked = document or Document(text)
    result = []
    for severity, sentences in (("error", errors), ("warning", warnings)):
        for sentence in sentences:
            found = (
                sentence
                if isinstance(sentence, Finding)
                else Finding(sentence, "other")
            )
            path, span, fix = "", None, None
            if found.mark is not None:
                at = marked.position_of_mark(*found.mark)
                span = Span(at, at)
            elif document is not None:
                path, span, fix = _placed(document, found, read)
            result.append(
                {
                    "code": found.code,
                    "severity": severity,
                    "message": str(found),
                    "document_path": path,
                    "span": _span_json(span),
                    "fix": fix and {"span": _span_json(fix[0]), "text": fix[1]},
                    **({"way": [{"step": s, "what": w} for s, w in found.way]} if found.way else {}),
                }
            )
    return result


def lines_at(text: str, suffix: str, places: Iterable[str]) -> list[int | None]:
    """The line, from 1, in which each of *places* (``rules[0]``) is in the document
    *text*."""
    document = _compose(text, suffix)
    if document is None:
        return [None for _ in places]
    spans = [_placed(document, Finding("", "other", place), dict)[1] for place in places]
    return [None if span is None else span.start.line + 1 for span in spans]


def _compose(text: str, suffix: str) -> Document | None:
    try:
        if suffix == ".json":
            return compose_json_with_positions(text)
        if suffix in (".yml", ".yaml"):
            return compose_with_positions(text)
    except (yaml.YAMLError, RecursionError, ValueError):
        pass
    return None


def _span_json(span: Span | None) -> dict[str, dict[str, int]] | None:
    if span is None:
        return None

    def at(position: Position) -> dict[str, int]:
        return {
            "line": position.line,
            "column": position.column,
            "offset": position.offset,
        }

    return {"start": at(span.start), "end": at(span.end)}


@dataclass(frozen=True)
class _At:
    """A node (never an alias itself), the path that leads to it, and the
    characters to show for it: its own, or those of the alias or merge key it
    was reached through."""

    node: Node
    start: int
    end: int
    path: str = ""
    through_alias: bool = False

    def child(self, node: Node, path: str) -> _At:
        start, end = (
            (self.start, self.end) if self.through_alias else (node.start, node.end)
        )
        aliased = self.through_alias or node.kind == "alias"
        return _At(node.resolved, start, end, path, aliased)

    def items(self) -> list[_At]:
        return [
            self.child(item, f"{self.path}[{index}]")
            for index, item in enumerate(self.node.items)
        ]

    def pairs(self) -> list[tuple[_At, _At]]:
        """The keys and values a reader of this mapping sees: its own, the
        last of a repeated key, then those a ``<<`` brings in."""
        found: dict[str, tuple[_At, _At]] = {}
        self._collect(found, 0, [_MAX_MERGED])
        return list(found.values())

    def _collect(
        self, found: dict[str, tuple[_At, _At]], depth: int, budget: list[int]
    ) -> None:
        known = set(found)
        for key, value in self.node.pairs:
            name = key.resolved
            if key.is_merge_key or name.kind != "scalar" or name.text in known:
                continue
            path = self.path + _segment(name.text, self.path)
            found[name.text] = (self.child(key, ""), self.child(value, path))
        if depth == _MAX_MERGE_DEPTH:
            return
        for key, value in self.node.pairs:
            if not key.is_merge_key:
                continue
            for source in (value, *value.items):
                if not budget[0]:
                    return
                budget[0] -= 1
                merged = self.child(source, self.path)
                if not self.through_alias:
                    merged = replace(
                        merged, start=key.start, end=value.end, through_alias=True
                    )
                merged._collect(found, depth + 1, budget)

    def get(self, name: str) -> tuple[_At, _At] | None:
        return next((pair for pair in self.pairs() if pair[0].node.text == name), None)


def _quoted(name: str) -> str:
    return "['" + name.replace("\\", "\\\\").replace("'", "\\'") + "']"


def _segment(name: str, path: str) -> str:
    if not _PLAIN_KEY.match(name):
        return _quoted(name)
    return f".{name}" if path else name


def _ends(rest: str) -> bool:
    return not rest or rest[0] in ".["


def _step_into(at: _At, rest: str) -> tuple[_At, str] | None:
    """The child of *at* that *rest* starts with, and what is left of it."""
    if at.node.kind == "sequence":
        match = re.match(r"\[(\d+)\]", rest)
        items = at.items()
        if match is None or int(match[1]) >= len(items):
            return None
        return items[int(match[1])], rest[match.end() :]
    rest = rest.removeprefix(".")
    if not rest:
        return None
    best: tuple[_At, str] | None = None
    for key, value in at.pairs():
        name = key.node.text
        for spelled in (name, _quoted(name), f"[{name}]"):
            after = rest[len(spelled) :]
            if rest.startswith(spelled) and _ends(after):
                # A key may have a dot of its own: the longest wins.
                if best is None or len(after) < len(best[1]):
                    best = value, after
                break
    if best is None and rest.startswith("effects") and _ends(rest[len("effects") :]):
        # The checks say `effects` for a document that writes `steps`.
        steps = at.get("steps")
        return (steps[1], rest[len("effects") :]) if steps else None
    return best


_Edit = tuple[Span, str]


def _placed(
    document: Document, found: Finding, read: Callable[[], Any]
) -> tuple[str, Span | None, _Edit | None]:
    root = document.root
    if root is None:
        return "", None, None
    at = _At(root.resolved, root.start, root.end)
    rest = found.place.removeprefix("prime.")
    while (step := _step_into(at, rest)) is not None:
        at, rest = step
    pair = at.get(found.key) if found.key is not None else None
    if pair is not None:
        key, value = pair
        if isinstance(found.fix, ToolOfAKind):
            return value.path, document.span_of(key.start, key.end), _kind_fix(document, at, found.fix)
        if isinstance(found.fix, RecordersOfToday):
            fix = _recorders_fix(document, at, found.fix, read)
            return value.path, document.span_of(key.start, key.end), fix
        fix = _key_fix(document, at, key, found)
        if fix is None and not isinstance(found.fix, Rename):
            fix = _value_fix(document, value, found, read)
        return value.path, document.span_of(key.start, key.end), fix
    # The document as a whole has no place.
    span = document.span_of(at.start, at.end) if at.path else None
    fix = (
        None if rest or found.key is not None else _value_fix(document, at, found, read)
    )
    return at.path, span, fix


def _key_fix(
    document: Document, mapping: _At, key: _At, found: Finding
) -> _Edit | None:
    # The new name may be there already: only its author knows which is meant.
    if not isinstance(found.fix, Rename) or mapping.get(found.fix.text) is not None:
        return None
    return _edit(document, key, 0, len(key.node.text), found.fix.text)


def _kind_fix(document: Document, step: _At, fix: ToolOfAKind) -> _Edit | None:
    """One edit for both places, with all that is between them."""
    provider, params = step.get("provider"), step.get("params")
    if provider is None or params is None or params[1].node.kind != "mapping":
        return None
    name, given = provider[1], params[1].node
    written = _written_at(document, name, 0, len(name.node.text))
    if written is None or params[1].through_alias or not given.pairs or params[1].get("kind"):
        return None
    first = given.pairs[0][0].start
    before = document.text[document.text.rfind("\n", 0, first) + 1 : first]
    if document.text[given.start] == "{":
        quote = '"' if document.text[first] == '"' else ""
        kind = f"{quote}kind{quote}: {quote}{fix.kind}{quote}, "
    elif not before.strip():
        kind = f"kind: {fix.kind}\n{before}"
    else:
        return None
    (start, end, text), (again, last, more) = sorted(
        [(*written, fix.tool), (first, first, kind)]
    )
    between = document.text[end:again]
    return document.span_of(start, last), text + between + more


def _recorders_fix(
    document: Document, root: _At, fix: RecordersOfToday, read: Callable[[], Any]
) -> _Edit | None:
    """One edit for ``plugins``, for ``runtime.runtime_plugins`` and for all between them.
    ``None`` where it would take a comment away, or the document that it makes isn't the
    one that is meant."""
    pairs = {key.node.text: (key, value) for key, value in root.pairs()}
    runtime = pairs.get("runtime")
    old = runtime[1].get("runtime_plugins") if runtime is not None else None
    taken_out = [pairs["plugins"], *([old] if old is not None else [])]
    if any(at.through_alias for pair in (*taken_out, *filter(None, [runtime])) for at in pair):
        return None
    text = document.text

    def span(pair: tuple[_At, _At]) -> tuple[int, int]:
        start, end = pair[0].start, pair[1].end
        return start, start + len(text[start:end].rstrip())

    if any("#" in text[start:end] for start, end in map(span, taken_out)):
        return None
    edits = []
    if runtime is None:
        edits.append((*span(pairs["plugins"]), _record_to(document, root, fix, in_runtime=True)))
    else:
        edits.append(_without(text, root, span(pairs["plugins"])))
        if old is not None:
            edits.append((*span(old), _record_to(document, runtime[1], fix)))
        elif runtime[1].node.pairs:
            first = runtime[1].node.pairs[0][0].start
            between = ", " if _is_flow(text, runtime[1]) else "\n" + _indent(text, first)
            edits.append((first, first, _record_to(document, runtime[1], fix) + between))
        else:
            return None
    edits.sort()
    start, end = edits[0][0], edits[-1][1]
    new, at = "", start
    for first, last, written in edits:
        new, at = new + text[at:first] + written, last
    wanted = read()
    wanted = {key: value for key, value in wanted.items() if key != "plugins"}
    settings = {k: v for k, v in (wanted.get("runtime") or {}).items() if k != "runtime_plugins"}
    wanted["runtime"] = {**settings, "record_to": list(fix.entries)}
    try:
        made = read_yaml(text[:start] + new + text[end:])
    except yaml.YAMLError:
        return None
    return (document.span_of(start, end), new) if made == wanted else None


def _is_flow(text: str, mapping: _At) -> bool:
    return text[mapping.node.start] == "{"


def _indent(text: str, at: int) -> str:
    return " " * (at - text.rfind("\n", 0, at) - 1)


def _without(text: str, mapping: _At, pair: tuple[int, int]) -> tuple[int, int, str]:
    """The edit that takes *pair* out of *mapping*: with its comma, or with its lines."""
    start, end = pair
    if _is_flow(text, mapping):
        if after := re.match(r"\s*,\s*", text[end:]):
            return start, end + after.end(), ""
        before = re.search(r"\s*,\s*\Z", text[:start])
        return before.start() if before else start, end, ""
    line = text.find("\n", end)
    return text.rfind("\n", 0, start) + 1, len(text) if line < 0 else line + 1, ""


def _record_to(
    document: Document, mapping: _At, fix: RecordersOfToday, *, in_runtime: bool = False
) -> str:
    """``record_to`` with its entries as it is written in *mapping*, or the whole of a
    ``runtime`` with nothing else in it."""
    if _is_flow(document.text, mapping):
        written = f'"record_to": {json.dumps(list(fix.entries), ensure_ascii=False)}'
        return f'"runtime": {{{written}}}' if in_runtime else written
    indent = _indent(document.text, mapping.node.pairs[0][0].start)
    if in_runtime:
        indent += "  "
    lines = ["record_to:"]
    for entry in fix.entries:
        flow = yaml.safe_dump(
            entry, default_flow_style=True, allow_unicode=True, sort_keys=False, width=float("inf")
        )
        lines.append(f"{indent}  - {flow.removesuffix(chr(10)).removesuffix(chr(10) + '...')}")
    return ("runtime:\n" + indent if in_runtime else "") + "\n".join(lines)


def _value_fix(
    document: Document, at: _At, found: Finding, read: Callable[[], Any]
) -> _Edit | None:
    text = at.node.text
    if at.node.kind != "scalar":
        return None
    if isinstance(found.fix, Replace):
        return _edit(document, at, 0, len(text), found.fix.text)
    if isinstance(found.fix, Rewrite):
        return _edit(document, at, found.fix.start, found.fix.end, found.fix.text)
    if isinstance(found.fix, BareInput):
        start, end = found.fix.start, found.fix.end
        return _edit(document, at, start, end, f"input.{text[start:end]}")
    if isinstance(found.fix, StateName):
        place = _only_place_of(found.fix, text)
        if place is None:
            return None
        end = place + len(found.fix.written)
        name = _state_name(found.fix, text[end:], read())
        return _edit(document, at, place, end, name) if name is not None else None
    return None


def _edit(document: Document, at: _At, start: int, end: int, text: str) -> _Edit | None:
    """*text* in place of the scalar's characters ``start:end``, if they are
    written in the file as they are read, at this place alone."""
    written = _written_at(document, at, start, end)
    return (document.span_of(*written), text) if written is not None else None


def _written_at(document: Document, at: _At, start: int, end: int) -> tuple[int, int] | None:
    if at.through_alias or start >= end:
        return None
    first, last = document.text_map(at.node).source(start, end)
    return (first, last) if document.text[first:last] == at.node.text[start:end] else None


_CEL_WORD = re.compile(
    r"""'[^'\n]*' | "[^"\n]*" | (?P<dot>\.\s*)? (?P<path>[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)""",
    re.VERBOSE | re.ASCII,
)


def _only_place_of(name: StateName, text: str) -> int | None:
    """Where ``name.written`` is in *text*, if that is one place and certain."""
    written = name.written
    if not name.roots:
        start = len(text) - len(text.lstrip())
        return start if text.startswith(written, start) else None
    if any(sign in text for sign in ("\\", "//", "'''", '"""')):
        return None
    found = [
        match.start("path")
        for match in _CEL_WORD.finditer(text)
        if match["path"] is not None
        and match["dot"] is None
        and (match["path"] == written or match["path"].startswith(f"{written}."))
    ]
    return found[0] if len(found) == 1 else None


def _state_name(fix: StateName, rest: str, orch: Mapping[str, Any]) -> str | None:
    """What should be there instead of ``fix.written``, which *rest* follows:
    ``None`` unless the document leaves only one answer."""
    name = fix.written.rpartition(".")[2]
    prefix = "state." if fix.roots else ""
    if name in fix.loop_names or name in NAMESPACES:
        return prefix + name
    declared = name in declared_input_names(orch)
    if name in all_effect_names(orch):
        read = re.match(r"\.(value|meta)\b", rest, re.ASCII)
        at_the_root = name in root_effect_names(orch)
        return (
            f"{prefix}prime.{name}" if read and at_the_root and not declared else None
        )
    if declared:
        return f"{prefix}input.{name}"
    # Never one of a loop's names or `value`: `items` in a loop over `item` is
    # more likely an input that isn't declared than a slip.
    own_root = {"state"} & fix.roots if fix.written == name else frozenset()
    match = near_miss(name, frozenset(NAMESPACES) | own_root)
    # None of these is ever read as a whole.
    if match is None or not rest.startswith("."):
        return None
    return match if match in own_root else prefix + match
