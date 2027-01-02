"""A sentence of a check, with a code and the place it is about.

A :class:`Finding` is the sentence itself, a ``str`` that people see as it
always was, so it goes through every list and message a plain one goes
through. ``core.problems`` turns it into data for ``cof check --json``.
A check that raises puts one in its exception (:func:`mistake`).
"""

from __future__ import annotations

from collections.abc import Iterable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Any

__all__ = [
    "PROBLEM_CODES",
    "BareInput",
    "Finding",
    "RecordersOfToday",
    "Rename",
    "Replace",
    "Rewrite",
    "StateName",
    "ToolOfAKind",
    "in_field",
    "in_step",
    "mistake",
]

#: Every code a problem can have and what it means: the one list for both
#: engines. The tables in the documentation, ``cof``'s own problems and
#: electricity's ``Code`` are all compared with it.
PROBLEM_CODES: dict[str, str] = {
    "yaml-syntax": "the text isn't YAML",
    "json-syntax": "the text isn't JSON",
    "duplicate-key": "a mapping has the same key twice",
    "empty-document": "there is nothing in the file",
    "unsupported-format": "the file isn't YAML, JSON or TOON",
    "unknown-key": "nothing reads this key",
    "renamed-key": "the key has another name now",
    "misplaced-key": "the key is known, but not here",
    "missing-key": "something the step or the document needs isn't there",
    "conflicting-keys": "two keys that exclude each other, or neither of them",
    "wrong-type": "the value is of the wrong kind, such as a list for a text",
    "invalid-value": "the value isn't one of those allowed",
    "invalid-name": "a step can't have this name",
    "duplicate-name": "two steps of the same scope have this name",
    "unknown-type": "there is no such kind of step",
    "invalid-schema": "a prompt's `schema` is no JSON Schema",
    "invalid-params": "a tool's `params` are wrong",
    "unknown-tool": "there is no such tool",
    "template-syntax": "a template is malformed",
    "cel-syntax": "an expression is malformed",
    "unknown-state-path": "a path or a name that is nowhere in the state",
    "bare-input": "a template reads an input without `input.`",
    "prompt-reference": "`{{> name}}` or a declared prompt is wrong",
    "prompt-file": "the file of a prompt can't be used",
    "secret-reference": "a `{secret: ...}` is wrong, or in the wrong place",
    "secret-not-allowed": "this document may not name a secret",
    "unknown-step": "a rule names a step that isn't there",
    "broken-rule": "a run can break a rule of the document",
    "undecided-rule": "nobody can say before a run whether a rule of the document holds",
    "unknown-group": "a concurrency group that isn't configured",
    "invalid-config": "a setting is wrong, or the file it is in isn't used",
    "use-cycle": "documents use each other in a circle",
    "child-document": "a document that a `use` step runs has a problem",
    "ambiguous-path": "a `use` step's path leads to two files: beside the document, and where the run starts",
    "not-allowed": "the configuration doesn't allow a tool or an adapter",
    "not-ready": "something a run needs isn't there on this machine",
    "deprecated": "an old spelling that still works",
    "generic-name": "a step is named after a kind of step",
    "loop-reference": "a path into a loop that doesn't mean what it looks like",
    "sibling-reference": "a step reads another that runs at the same time",
    "whole-step": "a text takes a whole step, not its value",
    "asks-again": "a question in a loop without a name, which begins again after a restart",
    "no-effect": "the setting does nothing here",
    "not-a-string": "YAML reads an argument as something other than text",
    "missing-merge-template": "a prompt that may be split can't be merged",
    "image-not-sent": "the adapter can't send the picture",
    "host-setting": "the document changes, or tries to change, a host setting",
    "other": "every other problem",
}


@dataclass(frozen=True)
class Replace:
    """The whole value, written as ``text`` instead."""

    text: str


@dataclass(frozen=True)
class Rename:
    """The key, written as ``text`` instead."""

    text: str


@dataclass(frozen=True)
class StateName:
    """``written`` is where a name of the state should be. What it should be
    depends on the whole document, so ``core.problems`` decides.

    ``roots`` are the names an expression may start with; empty outside CEL.
    ``loop_names`` are what the loops around it bind."""

    written: str
    roots: frozenset[str] = frozenset()
    loop_names: frozenset[str] = frozenset()


@dataclass(frozen=True)
class BareInput:
    """The Mustache tag at characters ``start:end`` lacks ``input.``."""

    start: int
    end: int


@dataclass(frozen=True)
class Rewrite:
    """The characters ``start:end`` of the value, written as ``text`` instead."""

    start: int
    end: int
    text: str


@dataclass(frozen=True)
class ToolOfAKind:
    """The tool of the step, written as ``tool``, with ``kind`` as the first of its
    ``params``."""

    tool: str
    kind: str


@dataclass(frozen=True)
class RecordersOfToday:
    """The document's ``plugins`` and ``runtime.runtime_plugins``, written as these
    *entries* of ``runtime.record_to``: each is a kind, or a mapping."""

    entries: tuple[Any, ...]


Fix = Replace | Rename | StateName | BareInput | Rewrite | ToolOfAKind | RecordersOfToday


class Finding(str):
    """*path* is spelled the way the sentences spell one
    (``effects[0].then[1].name``), and empty for the document itself; *key* is
    the key of the mapping there that the sentence is about. ``None`` for a
    *path* that whoever knows the step has still to complete
    (:func:`in_step`), with *at* the part inside of it."""

    code: str
    path: str | None
    at: str
    key: str | None
    fix: Fix | None
    #: ``(line, column)``, from 0, where a parser stopped.
    mark: tuple[int, int] | None
    #: The mistakes that the sentence puts together, each with its own place.
    #: Empty for one mistake.
    parts: tuple[Finding, ...]
    #: For a rule that a run can break: how, as steps and what happens there.
    way: tuple[tuple[str, str], ...]

    def __new__(
        cls,
        message: str,
        code: str,
        path: str | None = "",
        *,
        at: str = "",
        key: str | None = None,
        fix: Fix | None = None,
        mark: tuple[int, int] | None = None,
        parts: Iterable[Finding] = (),
        way: Iterable[tuple[str, str]] = (),
    ) -> Finding:
        finding = super().__new__(cls, message)
        finding.code = code
        finding.path = path
        finding.at = at
        finding.key = key
        finding.fix = fix
        finding.mark = mark
        finding.parts = tuple(parts)
        finding.way = tuple(way)
        return finding

    def __reduce__(self) -> tuple[type[str], tuple[str]]:
        """A copy, such as the one a run keeps in its state, is plain text."""
        return str, (str(self),)

    def saying(self, message: str) -> Finding:
        """The same code and place with another sentence."""
        return Finding(
            message,
            self.code,
            self.path,
            at=self.at,
            key=self.key,
            fix=self.fix,
            mark=self.mark,
        )

    def by_place(self) -> list[Finding]:
        """One for each place that something is wrong at."""
        return list(self.parts) or [self]

    @property
    def place(self) -> str:
        path = self.path or ""
        if path and self.at and not self.at.startswith("["):
            return f"{path}.{self.at}"
        return path + self.at


def mistake(
    message: str,
    code: str,
    at: str = "",
    *,
    key: str | None = None,
    fix: Fix | None = None,
) -> ValueError:
    """The error to raise for a mistake in the step being compiled, *at* the
    field with this name (``params.url``). The type stays ``ValueError``: a
    run records it."""
    return ValueError(Finding(message, code, None, at=at, key=key, fix=fix))


@contextmanager
def in_step(path: str, code: str = "other") -> Iterator[None]:
    """An error raised in here is about the step (or the field) at *path*,
    unless it says where it is itself, and has *code* unless it has its own."""
    try:
        yield
    except ValueError as exc:
        _complete(exc, path, "", code)
        raise


@contextmanager
def in_field(at: str) -> Iterator[None]:
    """An error raised in here is about the field *at* of a step, unless it
    names one itself."""
    try:
        yield
    except ValueError as exc:
        _complete(exc, None, at, "other")
        raise


def _complete(exc: ValueError, path: str | None, at: str, code: str) -> None:
    if len(exc.args) != 1 or not isinstance(exc.args[0], str):
        return
    found = exc.args[0]
    if not isinstance(found, Finding):
        found = Finding(found, code, None)
        exc.args = (found,)
    for one in (found, *found.parts):
        if one.path is None:
            one.path = path
            one.at = one.at or at
