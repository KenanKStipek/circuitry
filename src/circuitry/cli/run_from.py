"""``cof run``'s ``--from``, ``--set`` and ``--until`` (#1106), as they are
written on the command line and kept for the next ``--last``."""

from __future__ import annotations

import json
import os
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any

from .redaction import REDACTED, names_a_secret

__all__ = ["parse_set", "remembered_set", "source_file_error", "step_value"]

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
            file = text[1:]
            if not file:
                raise ValueError(f"--set {path}{_VALUE}: No file is named after the '@'.")
            try:
                text = Path(file).read_text(encoding="utf-8")
            except (OSError, UnicodeDecodeError) as exc:
                why = exc.strerror if isinstance(exc, OSError) else "It isn't UTF-8 text."
                if names_a_secret(path):
                    file = REDACTED  # It can be a secret that begins with an '@'.
                raise ValueError(f"--set {path}{_VALUE}: Could not read {file}: {why}") from exc
            text = text.removesuffix("\n")
        value: Any = text
        if not isinstance(step_value(state, path), str):
            try:
                value = json.loads(text)
            except ValueError:
                pass
        values[path] = value
    return values


def source_file_error(source: Path | None, written: Mapping[str, Path | None]) -> str | None:
    """Why a run that starts from the state in *source* can't write to one of the
    files in *written*, by what names each, or None."""
    for what, path in written.items():
        if source is None or path is None:
            continue
        try:
            same = os.path.samefile(source, path)
        except OSError:  # One that isn't there yet is another one.
            same = False
        if same:
            return (
                f"{what} names {path}, the file of the run that this one starts from, "
                "which is never changed. Name another file with "
                f"{'--live-state' if what == '--live-state' else '--out'}."
            )
    return None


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
