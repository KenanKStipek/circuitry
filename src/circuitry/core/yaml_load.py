"""YAML loading for orchestration documents: ``safe_load`` minus silent duplicates.

``yaml.safe_load`` keeps the last of two identical keys in one mapping and
says nothing, so a duplicated ``template:`` or ``effects:`` quietly drops the
first. Every orchestration the runtime loads — a file, a library ref, a
``use: inline`` child — goes through :func:`load_yaml` instead, which rejects
the mapping and names both lines.

Whatever else looks at a document reads it with :func:`read_yaml` or
:func:`yaml_events`, never with PyYAML's own loader: a check that can't read
what the run can read would let it pass (:class:`DocumentLoader`).

A ``<<:`` merge key is not a duplicate: keys it brings in are overridden by
the mapping's own keys, which is what YAML merge means.
"""

from __future__ import annotations

from collections.abc import Iterator
from typing import Any

import yaml  # type: ignore[import-untyped]

from .finding import Finding

__all__ = ["DuplicateKeyError", "load_yaml", "read_yaml", "yaml_events"]

_MERGE_TAG = "tag:yaml.org,2002:merge"
#: White space, a line break, or the end of the document.
_BLANK = "\0 \t\r\n\x85\u2028\u2029"
_FLOW_SIGNS = ",[]{}"


class DuplicateKeyError(yaml.YAMLError):
    """A mapping in the document defines the same key twice."""


class DocumentLoader(yaml.SafeLoader):
    """``yaml.SafeLoader`` that reads a ``?`` inside ``{...}`` and ``[...]`` as YAML
    does, and as electricity does.

    There PyYAML takes every ``?`` for the sign of a key, so ``{question: Publish
    this?, options: [publish, stop]}`` and ``{url: http://x/y?z=1}`` are errors. In
    YAML it is one only with a space after it, and else a character like any other.
    (A ``?`` alone, as in ``[?]``, is a text here as in electricity; YAML 1.2 has no
    meaning for it.)
    """

    def check_key(self) -> bool:
        return self.peek(1) in _BLANK

    def check_plain(self) -> bool:
        return super().check_plain() or (self.peek() == "?" and self.peek(1) not in _BLANK)

    def scan_plain(self) -> Any:
        if not self.flow_level:
            return super().scan_plain()
        chunks: list[str] = []
        spaces: list[str] | None = []
        start = end = self.get_mark()
        while self.peek() != "#" and (length := self._flow_text_length()):
            self.allow_simple_key = False
            chunks.extend(spaces or [])
            chunks.append(self.prefix(length))
            self.forward(length)
            end = self.get_mark()
            spaces = self.scan_plain_spaces(self.indent + 1, start)
            if not spaces:
                break
        return yaml.ScalarToken("".join(chunks), True, start, end)

    def _flow_text_length(self) -> int:
        """How many characters there are before a space or a sign."""
        length = 0
        while True:
            char = self.peek(length)
            if char in _BLANK or char in _FLOW_SIGNS:
                return length
            if char == ":" and self.peek(length + 1) in _BLANK + _FLOW_SIGNS:
                return length
            length += 1


class _UniqueKeyLoader(DocumentLoader):
    """Checks each mapping's own keys for duplicates before ``<<`` merging flattens them.

    ``flatten_mapping`` mutates a merged-from node's ``value`` in place, and
    breadth-first construction can run that mutation on a mapping before the
    mapping's own ``construct_mapping`` call ever sees it. Caching each node's
    pristine pairs the first time ``flatten_mapping`` touches it lets the
    duplicate check always look at the mapping's own, unmerged keys.
    """

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        super().__init__(*args, **kwargs)
        self._own_pairs: dict[Any, list[Any]] = {}

    def flatten_mapping(self, node: Any) -> None:
        if isinstance(node, yaml.MappingNode) and node not in self._own_pairs:
            self._own_pairs[node] = list(node.value)
        super().flatten_mapping(node)

    def construct_mapping(self, node: Any, deep: bool = False) -> Any:
        if isinstance(node, yaml.MappingNode):
            own_pairs = self._own_pairs.get(node, node.value)
            first_seen: dict[Any, str] = {}
            for key_node, _ in own_pairs:
                if key_node.tag == _MERGE_TAG:
                    continue
                key = self.construct_object(key_node, deep=deep)
                try:
                    hash(key)
                except TypeError:
                    continue  # SafeLoader reports unhashable keys itself
                mark = key_node.start_mark
                where = f"line {mark.line + 1}, column {mark.column + 1}"
                if key in first_seen:
                    raise DuplicateKeyError(
                        Finding(
                            f"duplicate key {key!r} at {where} "
                            f"(first defined at {first_seen[key]}); "
                            "YAML would silently keep only the last one",
                            "duplicate-key",
                            mark=(mark.line, mark.column),
                        )
                    )
                first_seen[key] = where
        return super().construct_mapping(node, deep=deep)


def load_yaml(text: str) -> Any:
    """``yaml.safe_load`` that raises :class:`DuplicateKeyError` on a repeated key."""
    return yaml.load(text, Loader=_UniqueKeyLoader)


def read_yaml(text: str) -> Any:
    """As ``yaml.safe_load``, with :class:`DocumentLoader`: of a repeated key the last one counts."""
    return yaml.load(text, Loader=DocumentLoader)


def yaml_events(text: str) -> Iterator[Any]:
    """As ``yaml.parse``, with :class:`DocumentLoader`: the parts of a document, each with its place."""
    return yaml.parse(text, Loader=DocumentLoader)  # type: ignore[no-any-return]
