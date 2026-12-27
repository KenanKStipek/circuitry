"""``cof run``'s ``--from``, ``--set`` and ``--until`` (#1106), as they are
written on the command line and kept for the next ``--last``."""

from __future__ import annotations

import json
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any

__all__ = ["parse_set", "remembered_set", "step_value"]

_VALUE = ".value"


def _split(pair: str) -> tuple[str, str]:
    path, equals, value = pair.partition("=")
    step = path[: -len(_VALUE)] if path.endswith(_VALUE) else ""
    if not (equals and step):
        raise ValueError(
            f"Invalid --set {path!r}: expected PATH.value=VALUE or PATH.value=@FILE, "
            "with the path of a step, as in prime.draft.value=@reply.txt."
        )
    return step, value


def step_value(state: Any, path: str) -> Any:
    """The value of the step at *path*, or None."""
    node = state
    for part in path.split("."):
        node = node.get(part) if isinstance(node, Mapping) else None
    return node.get("value") if isinstance(node, Mapping) else None


def parse_set(pairs: Sequence[str] | None, state: Mapping[str, Any]) -> dict[str, Any]:
    """The value for each step that ``--set`` names, by the step's path.

    A step whose value in *state* is text gets text. For any other, JSON is
    read as what it says, like the value of an ``-e``. The newline that ends a
    file isn't part of the value.
    """
    values: dict[str, Any] = {}
    for pair in pairs or ():
        path, text = _split(pair)
        if text.startswith("@"):
            try:
                text = Path(text[1:]).read_text(encoding="utf-8")
            except (OSError, UnicodeDecodeError) as exc:
                why = exc.strerror if isinstance(exc, OSError) else "It isn't UTF-8 text."
                raise ValueError(f"--set {path}{_VALUE}: Could not read {text[1:]}: {why}") from exc
            text = text.removesuffix("\n")
        value: Any = text
        if not isinstance(step_value(state, path), str):
            try:
                value = json.loads(text)
            except ValueError:
                pass
        values[path] = value
    return values


def remembered_set(pairs: Sequence[str] | None) -> list[str] | None:
    """*pairs* for ``--last``, which may run in another folder."""
    if not pairs:
        return None
    kept = []
    for pair in pairs:
        path, _, text = pair.partition("=")
        if text.startswith("@"):
            text = f"@{Path(text[1:]).absolute()}"
        kept.append(f"{path}={text}")
    return kept
