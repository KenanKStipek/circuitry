"""The first of the two renderings that a child's templates go through.

A reflector's plan and the child of ``use: {inline: ...}`` are rendered against
the document around them before they start, and each of their templates again
when its step runs. So the first rendering has to leave two things alone
(#1096):

* A tag that names a step of the child stays as it is written. Its step hasn't
  run yet; the second rendering has its value.
* A ``{{`` in a value that it puts in stays text. The value may be a model's
  answer or a page from the web, and as a tag it would read the child's state.
  In a field that is rendered again it is quoted (:mod:`core.template_quote`).

A value can also write a brace so that only YAML reads it as one (``\\x7b``). So
what is marked are the ``{{`` of the document's own, before it is parsed: any
other that is there afterwards is text.

The value of a tag can also be the child itself, or steps of it
(``inline: "{{{prime.plan.value}}}"``). The tags in that are the child's own.
"""

from __future__ import annotations

import re
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from itertools import zip_longest
from typing import Any

from .prompt_compose import expand_partials, inline_as_written
from .template_quote import as_template, quoted_at, without_quotes
from .templates import TemplateError, render_template
from .yaml_load import load_yaml

__all__ = ["ChildDocument", "render_child_document", "render_child_text"]

#: What a path that starts at the top of the state starts with.
_ROOTS = frozenset({"prime", "input", "runtime"})

_EFFECT_LISTS = ("effects", "steps", "body", "then", "else", "finally")

#: The fields of an effect that are rendered when it runs. In one that isn't
#: listed a value is put in as it is.
_TEMPLATE_FIELDS = frozenset(
    {
        "assets",
        "criteria",
        "data",
        "inline",
        "label",
        "message",
        "messages",
        "params_json",
        "prime_template",
        "prompt",
        "template",
    }
)
#: The keys of a ``{from: <path>}``, which isn't rendered (``core.tool``).
_REFERENCE_KEYS = frozenset({"from", "default", "as"})
_CONDITION_FIELDS = frozenset({"if", "while", "expect"})
_CONDITION_TEMPLATES = frozenset({"template", "question", "criteria", "state"})

#: How many places for values on lines of their own are tried
#: (:func:`_own_values`); each takes up to three readings of the whole text.
_MOST_PLACES_TRIED = 50


@dataclass(frozen=True)
class _Names:
    """The names of a child that its tags can start with."""

    #: ``prime.<name>``: the steps, but not those that stand in a group, which
    #: have its name before theirs.
    at_prime: frozenset[str] = frozenset()
    #: ``<name>``: every step, and what a loop calls its item.
    short: frozenset[str] = frozenset()

    def __or__(self, other: _Names) -> _Names:
        return _Names(self.at_prime | other.at_prime, self.short | other.short)


def _names(document: Any, ctx: Mapping[str, Any]) -> _Names:
    at_prime: set[str] = set()
    short: set[str] = set()
    inner = _Names()

    def walk(effects: Any, *, in_group: bool) -> None:
        nonlocal inner
        for effect in effects if isinstance(effects, list) else ():
            if not isinstance(effect, dict):
                continue
            name = effect.get("name")
            if isinstance(name, str) and name:
                short.add(name)
                if not in_group:
                    at_prime.add(name)
            etype = _type_of(effect)
            if etype == "loop":
                each = effect.get("each")
                if isinstance(each, dict):
                    short.add(str(each.get("as") or "item"))
                if "iter" not in ctx:
                    short.add("iter")
            elif etype == "use" and isinstance(effect.get("inline"), str):
                inner |= _names(inline_as_written(effect["inline"]), ctx)
            for key in _EFFECT_LISTS:
                walk(effect.get(key), in_group=etype == "dynamic")

    if isinstance(document, dict):
        for key in ("effects", "steps", "finally"):
            walk(document.get(key), in_group=False)
    return _Names(frozenset(at_prime), frozenset(short)) | inner


def _type_of(effect: dict[str, Any]) -> str:
    return str(effect.get("type") or "").strip().lower()


def _is_cel(effect: dict[str, Any]) -> bool:
    return str(effect.get("provider") or "").strip().lower() == "cel"


def _parsed(text: str) -> Any:
    try:
        return load_yaml(text)
    except Exception:  # not a document yet; the caller says so when it has to
        return None


@dataclass(frozen=True)
class _Piece:
    """A stretch of a template: ``text``, text that is ``quoted``, a ``value``
    that the first rendering puts in, or a tag that is ``kept``."""

    kind: str
    source: str


@dataclass
class _Template:
    """A template, read once for its first rendering."""

    names: _Names
    ctx: Mapping[str, Any]
    #: Tags that name a step of the child and one of the document around it.
    clashes: list[str]
    #: A reflector's plan is rendered against the node that has the reflector in
    #: it. That node has the steps of the document without a ``prime`` around.
    is_plan: bool = False
    kept_partials: list[str] = field(default_factory=list)

    def keep_partial(self, tag: str, name: str, declared: bool) -> str | None:
        """What stands for a ``{{> name}}`` of the child until the end."""
        head = name.split(".", 1)[0]
        if head not in self.names.short:
            return None
        if declared or self._is_step_around(head):
            self.clashes.append(tag)
        self.kept_partials.append(tag)
        return "{{{" + _KEPT_PARTIAL + str(len(self.kept_partials) - 1) + "}}}"

    def _around(self, *path: str) -> bool:
        node: Any = self.ctx
        for name in path:
            if not isinstance(node, Mapping) or name not in node:
                return False
            node = node[name]
        return True

    def _is_step_around(self, name: str) -> bool:
        return self._around("prime", name) or (self.is_plan and self._around(name))

    def _is_kept(self, key: str, tag: str, sections: list[bool]) -> bool:
        """Whether the tag is the child's. *sections*: those that it stands in,
        True for one of the child's. The short names in a section belong to it."""
        head, _, rest = key.partition(".")
        if head in _ROOTS and rest:
            name = rest.split(".", 1)[0]
            if head != "prime" or name not in self.names.at_prime:
                return False
            if self._is_step_around(name):
                self.clashes.append(tag)
            return True
        if sections and sections[-1]:
            return True
        if head not in self.names.short or (sections and not rest):
            return False
        if self._around(head):
            self.clashes.append(tag)
        return True

    def pieces(self, template: str) -> list[_Piece]:
        """*template* in pieces, read like chevron reads it. One that is
        malformed ends as text, for the rendering to refuse it."""
        pieces: list[_Piece] = []
        left, right = "{{", "}}"
        sections: list[bool] = []
        at = 0
        while left:
            start = template.find(left, at)
            if start < 0:
                break
            if quoted := quoted_at(template, start) if left == "{{" else None:
                pieces.append(_Piece("text", template[at:start]))
                at = quoted[1]
                pieces.append(_Piece("quoted", template[start:at]))
                continue
            inside = start + len(left)
            stop = template.find(right, inside)
            if stop <= inside:
                break
            kind, key = template[inside], template[inside:stop].strip()
            end = stop + len(right)
            if kind in "!#^/>=&{":
                key = template[inside + 1 : stop].strip()
            if kind == "{" and left == "{{" and right == "}}" and template[end : end + 1] == "}":
                end += 1
                kind = "&"
            piece = "text"
            if kind == "=":
                delimiters = key.removesuffix("=").strip().split(" ")
                if not key.endswith("="):
                    break
            elif kind == "/":
                if not sections:
                    break
                piece = "kept" if sections.pop() else "text"
            elif kind not in "!>{":
                partial = key.startswith(_KEPT_PARTIAL) and key[len(_KEPT_PARTIAL) :]
                if partial and partial.isdecimal() and int(partial) < len(self.kept_partials):
                    pieces.append(_Piece("text", template[at:start]))
                    pieces.append(_Piece("kept", self.kept_partials[int(partial)]))
                    at = end
                    continue
                kept = self._is_kept(key, template[start:end], sections)
                if kind in "#^":
                    sections.append(kept)
                    piece = "kept" if kept else "text"
                else:
                    piece = "kept" if kept else "value"
            source = template[start:end]
            if piece == "kept" and (left, right) != ("{{", "}}"):
                source = "{{" + (kind if kind in "#^/&" else "") + key + "}}"
            pieces.append(_Piece("text", template[at:start]))
            pieces.append(_Piece(piece, source))
            at = end
            if kind == "=":
                left, right = delimiters[0], delimiters[-1]
        pieces.append(_Piece("text", template[at:]))
        return pieces


#: The name of the variable that stands for a kept ``{{> name}}``.
_KEPT_PARTIAL = "__circuitry_kept_partial_"


@dataclass(frozen=True)
class _Marks:
    """Five characters that the rendered text has nowhere, to mark in it what
    came from where until it is a document."""

    first: int

    @classmethod
    def for_text(cls, *texts: str) -> _Marks:
        lowered = [text.lower() for text in texts]
        for first in range(0xE000, 0xF8FB, 5):
            codes = range(first, first + 5)
            # Nor written as an escape, which YAML reads as the character.
            if not any(
                chr(code) in text or f"{code:x}" in text for code in codes for text in lowered
            ):
                return cls(first)
        raise TemplateError("inline: the text uses every character for private use.")

    @property
    def opening(self) -> str:
        return chr(self.first)

    @property
    def closing(self) -> str:
        return chr(self.first + 1)

    @property
    def tag(self) -> str:
        return chr(self.first + 2)

    @property
    def brace(self) -> str:
        """Stands for a brace of a value, which YAML then reads as text."""
        return chr(self.first + 3)

    @property
    def own(self) -> str:
        """Stands between the braces of a ``{{`` of the document's own."""
        return chr(self.first + 4)


@dataclass(frozen=True)
class _Rendered:
    """A text after the first rendering. Without *marks* it has nothing in it
    that the second one could mistake."""

    text: str
    marks: _Marks | None = None
    kept: tuple[str, ...] = ()

    def values(self) -> list[tuple[bool, str]]:
        """The text in turns, and whether a tag put that part in."""
        assert self.marks is not None
        either = f"[{self.marks.opening}{self.marks.closing}]"
        return [(index % 2 == 1, part) for index, part in enumerate(re.split(either, self.text))]

    def with_marked_braces(self, is_data: Callable[[int], bool]) -> str:
        """The text with its marks for braces: those that could open a tag are
        the document's own, or came with a value that is data."""
        marks = self.marks
        assert marks is not None
        parts, data = [], bytearray()
        for index, (put_in, part) in enumerate(self.values()):
            parts.append(part)
            data += bytes([put_in and is_data(index // 2)]) * len(part)

        def mark(match: re.Match[str]) -> str:
            run, tag = match.groups()
            if len(run) == 1 and not tag:
                return "{"
            if marks.brace in run or any(data[match.start(1) : match.end(1)]):
                return marks.brace * len(run) + tag
            return marks.own.join(run) + tag

        return re.sub(rf"([{{{marks.brace}]+)({marks.tag}?)", mark, "".join(parts))

    def unmarked(self, text: str, *, is_template: bool) -> str:
        """*text* as it reads, or the template for it: there each ``{{`` that
        isn't the document's own is quoted."""
        marks = self.marks
        if marks is None:
            return text
        own_tag = rf"(\{{(?:{marks.own}\{{)+|{marks.tag}\d+{marks.tag})"
        parts = re.split(own_tag, text)
        result = ""
        for part, tag in zip_longest(parts[::2], parts[1::2]):
            read = part.replace(marks.brace, "{")
            result += as_template(read, before_a_tag=tag is not None) if is_template else read
            if tag and tag[0] == marks.tag:
                result += self.kept[int(tag[1:-1])]
            elif tag:
                result += tag.replace(marks.own, "")
        return result

    def without_own_marks(self, document: Any) -> Any:
        if self.marks is None:
            return document
        own = self.marks.own
        return _map_strings(document, lambda text, _: text.replace(own, ""))


def _render(
    template: str,
    ctx: Mapping[str, Any],
    *,
    names: _Names,
    declared: Mapping[str, str],
    known_effect_names: frozenset[str],
    clashes: list[str],
    is_plan: bool = False,
) -> _Rendered:
    reader = _Template(names, ctx, clashes, is_plan)
    expanded, extra = expand_partials(
        template,
        ctx,
        declared=declared,
        known_effect_names=known_effect_names,
        label="inline",
        keep=reader.keep_partial,
    )
    ctx = {**ctx, **extra} if extra else ctx
    pieces = reader.pieces(expanded)
    kept = tuple(piece.source for piece in pieces if piece.kind == "kept")
    plain_template = "".join(piece.source for piece in pieces if piece.kind != "kept")
    plain = render_template(plain_template, ctx, label="inline")
    if not kept and "{{" not in plain:
        # In quotes, YAML makes a brace of `\x7b`.
        return _Rendered(plain, _Marks.for_text(plain) if "\\" in plain else None)
    marks = _Marks.for_text(plain_template, plain)
    marked, count = "", 0
    for piece in pieces:
        if piece.kind == "value":
            marked += marks.opening + piece.source + marks.closing
        elif piece.kind == "quoted":
            marked += without_quotes(piece.source, marks.brace)
        elif piece.kind == "kept":
            marked += f"{marks.tag}{count}{marks.tag}"
            count += 1
        else:
            marked += piece.source
    return _Rendered(render_template(marked, ctx, label="inline"), marks, kept)


def _is_reference(node: dict[Any, Any]) -> bool:
    """Whether a tool's ``params`` take *node* for a ``{from: <path>}``
    (``core.tool.param_reference``)."""
    return isinstance(node.get("from"), str) and node.keys() <= _REFERENCE_KEYS


def _map_strings(
    document: Any,
    change: Callable[[str, bool], Any],
    change_key: Callable[[Any], Any] = lambda key: key,
) -> Any:
    """*document* with every string in it changed; *change* also gets whether
    the string is a template that is rendered again when its step runs. A key
    never is."""

    def fields(node: dict[Any, Any], is_template: bool) -> dict[Any, Any]:
        return {change_key(key): strings(value, is_template) for key, value in node.items()}

    def strings(node: Any, is_template: bool) -> Any:
        if isinstance(node, str):
            return change(node, is_template)
        if isinstance(node, dict):
            return fields(node, is_template and not _is_reference(node))
        if isinstance(node, list):
            return [strings(value, is_template) for value in node]
        return node

    def effect_list(node: Any) -> Any:
        if not isinstance(node, list):
            return strings(node, False)
        return [effect(one) if isinstance(one, dict) else strings(one, False) for one in node]

    def effect(node: dict[str, Any]) -> dict[str, Any]:
        # What is rendered again depends on these two, and they can be tags.
        kind: dict[str, Any] = {
            key: strings(node[key], False) for key in ("type", "provider") if key in node
        }
        is_use, is_tool = _type_of(kind) == "use", _type_of(kind) == "tool"
        result: dict[str, Any] = {}
        for key, value in node.items():
            if key in kind:
                result[key] = kind[key]
            elif key in _EFFECT_LISTS:
                result[key] = effect_list(value)
            elif key in _CONDITION_FIELDS and isinstance(value, dict):
                result[key] = {
                    change_key(name): strings(one, name in _CONDITION_TEMPLATES)
                    for name, one in value.items()
                }
            elif key == "inputs" and isinstance(value, dict):
                result[key] = {
                    change_key(name): strings(one, is_use and isinstance(one, str))
                    for name, one in value.items()
                }
            elif key == "params" and isinstance(value, dict):
                # A param can be called `from`. Those of `cel` and of a prompt
                # are never rendered.
                result[key] = fields(value, is_tool and not _is_cel(kind))
            elif key == "split" and isinstance(value, dict):
                result[key] = {
                    change_key(name): strings(one, name == "merge") for name, one in value.items()
                }
            else:
                result[change_key(key)] = strings(value, key in _TEMPLATE_FIELDS)
        return result

    if not isinstance(document, dict):
        return strings(document, False)
    return {
        change_key(key): effect_list(value)
        if key in _EFFECT_LISTS
        else strings(value, key in ("name", "prompts"))
        for key, value in document.items()
    }


def render_child_document(
    document: Any,
    ctx: Mapping[str, Any],
    *,
    declared: Mapping[str, str],
    known_effect_names: frozenset[str],
    clashes: list[str],
) -> Any:
    """A plan that is a document already, each string in it rendered by itself.
    Its keys and its structure are the model's and stay as they are.

    *clashes* gets the tags that name a step of the plan as well as one of the
    document around it: the plan's counts."""
    names = _names(document, ctx)

    def render(text: str, is_template: bool) -> str:
        rendered = _render(
            text,
            ctx,
            names=names,
            declared=declared,
            known_effect_names=known_effect_names,
            clashes=clashes,
            is_plan=True,
        )
        if rendered.marks is None:
            return rendered.text
        marked = rendered.with_marked_braces(lambda _: True)
        return rendered.unmarked(marked, is_template=is_template)

    return _map_strings(document, render)


@dataclass(frozen=True)
class ChildDocument:
    """An ``inline:`` text after its first rendering."""

    #: As it reads, the tags of the child in it.
    text: str
    #: The document, or None when the text has nothing in it that a second
    #: rendering could mistake: then it can be parsed as it is.
    document: Any = None


def render_child_text(
    template: str,
    ctx: Mapping[str, Any],
    *,
    declared: Mapping[str, str],
    known_effect_names: frozenset[str],
    clean: Callable[[str], str],
    clashes: list[str],
) -> ChildDocument:
    """An ``inline:`` text, rendered as a whole. *clean* takes the fences off
    that a model writes around a document. Raises what the parser raises.

    The child's names are needed to render it, and it takes a rendering to know
    them. So they come from the text as it is written, and once more from the
    result when that has other names."""

    def attempt(names: _Names) -> tuple[_Rendered, str, Any]:
        clashes.clear()
        rendered = _render(
            template,
            ctx,
            names=names,
            declared=declared,
            known_effect_names=known_effect_names,
            clashes=clashes,
        )
        if rendered.marks is None:
            text = clean(rendered.text)
            return rendered, text, _parsed(text)
        own = _own_values(rendered, clean)
        text = clean(rendered.with_marked_braces(lambda number: number not in own))
        return rendered, text, _parsed(text)

    names = _names(inline_as_written(template), ctx)
    rendered, text, document = attempt(names)
    if document is not None:
        found = _names(rendered.without_own_marks(document), ctx)
        if found != names:
            rendered, text, document = attempt(found)
    if rendered.marks is None:
        return ChildDocument(text)
    readable = rendered.unmarked(text, is_template=False)
    if document is None:
        load_yaml(readable)  # says what is wrong in the words of the text
        document = load_yaml(text)
    return ChildDocument(
        readable,
        _map_strings(
            document,
            lambda one, is_template: rendered.unmarked(one, is_template=is_template),
            lambda key: rendered.unmarked(key, is_template=False) if isinstance(key, str) else key,
        ),
    )


def _own_values(rendered: _Rendered, clean: Callable[[str], str]) -> set[int]:
    """Which of the values that were put into a text are the document, or steps
    or fields of a step in it, by their number. Where a value stands tells it,
    not what is in it: this looks at the text with only a mark for each value.
    A value whose place can't be told is data, like all the others."""
    marks = rendered.marks
    assert marks is not None
    values = rendered.values()
    if len(values) == 1:
        return set()
    text = clean(
        "".join(
            f"{marks.opening}{index // 2}{marks.closing}" if put_in else part
            for index, (put_in, part) in enumerate(values)
        )
    )
    own, data = _places(_parsed(text), marks)
    if len(own | data) == len(values) // 2:
        return own

    # Where a value brings lines of the document, a mark alone doesn't have to
    # be YAML: "{{{prime.plan.value}}}", and below it one more step. So each
    # value that has its line to itself is tried as a text, as an entry of a
    # list and as a field. Those that weren't tried yet are comments, and all
    # of them stay it when there are too many: each try reads the whole text.
    lines = text.split("\n")
    whole_line = re.compile(rf"([ \t]*)({marks.opening}(\d+){marks.closing})[ \t]*")
    found = [whole_line.fullmatch(line) for line in lines]
    groups: list[list[tuple[int, re.Match[str]]]] = []
    for at, match in enumerate(found):
        if match is None:
            continue
        before = found[at - 1] if at else None
        if before is None or before.group(1) != match.group(1):
            groups.append([])
        groups[-1].append((at, match))
        lines[at] = match.group(1) + "#"
    own, _ = _places(_parsed("\n".join(lines)), marks)
    if len(groups) > _MOST_PLACES_TRIED:
        return own
    for group in groups:
        for start, end in (("", ""), ("- ", ""), ("", f"{marks.own}:")):
            attempt = lines.copy()
            for at, match in group:
                attempt[at] = match.group(1) + start + match.group(2) + end
            tried, data = _places(_parsed("\n".join(attempt)), marks)
            if all(int(match.group(3)) in tried | data for _, match in group):
                lines, own = attempt, tried
                break
    return own


def _places(document: Any, marks: _Marks) -> tuple[set[int], set[int]]:
    """The numbers of the marked values that stand in *document* where a step or
    a field of one belongs, and of those that stand in its data."""
    mark = re.compile(f"{marks.opening}(\\d+){marks.closing}")
    own: set[int] = set()
    data: set[int] = set()

    def only_values(node: Any) -> set[int]:
        if not isinstance(node, str) or mark.sub("", node).strip():
            return set()
        return {int(number) for number in mark.findall(node)}

    def steps(node: Any) -> None:
        for one in node if isinstance(node, list) else [node]:
            if isinstance(one, dict) and isinstance(node, list):
                step(one)
            else:
                own.update(only_values(one))

    def step(node: dict[Any, Any]) -> None:
        for key, value in node.items():
            if isinstance(key, str) and key.endswith(marks.own):
                # Tried as a field. Below it can be more steps of its last list.
                # Values with nothing else there can as well be its text.
                text = only_values(value)
                data.update(text)
                if text or value is None or isinstance(value, list):
                    own.update(only_values(key[:-1]))
                if isinstance(value, list):
                    steps(value)
            elif value is None and only_values(key):
                own.update(only_values(key))
            elif key in _EFFECT_LISTS:
                steps(value)
            else:
                note(key)
                note(value)

    def note(node: Any) -> None:
        if isinstance(node, str):
            data.update(int(number) for number in mark.findall(node))
        elif isinstance(node, dict):
            for key, value in node.items():
                note(key)
                note(value)
        elif isinstance(node, list):
            for value in node:
                note(value)

    if isinstance(document, dict):
        step(document)
    else:
        steps(document)
    return own, data
