"""What a run that goes on with a saved state (``--resume``, ``--from``) says about the
steps that it keeps: that there was nothing left to do, and that the document of a
finished ``use`` has changed since; and, before a run goes on after a restart, which
documents that it had begun have changed. electricity has a port in ``electricity/src/kept_steps.rs``.
"""

from __future__ import annotations

from collections.abc import Collection, Iterator, Mapping
from datetime import datetime
from pathlib import Path
from typing import Any

from ..core.disabled import is_disabled_node
from ..core.prompt_compose import document_content_digest
from ..core.prompt_files import document_folder
from .library_sources import cached_library_root, child_confinement_root, library_root
from .orchestration_loader import load_orchestration_file

__all__ = ["begun_and_changed", "changed_documents", "nothing_to_do"]


def nothing_to_do(root: Any, *, began: str, runs_always: Collection[str]) -> list[str]:
    """What a resumed run says that *began* then, if all the steps in *root* had ended
    before: that none was left, and when the last one ended. (The ``completed_at`` of the
    run itself can be that of another one that found nothing to do.) The steps of the
    root's ``finally:``, *runs_always*, don't count."""
    ended = max(_ends_of_steps(root, runs_always), default=None)
    if ended is None or ended >= began:
        return []
    try:
        then = datetime.fromisoformat(ended).astimezone()
    except (ValueError, OverflowError, OSError):
        return ["Nothing to do: this run had finished."]
    day = "" if then.date() == datetime.now().astimezone().date() else f"on {then:%Y-%m-%d} "
    return [f"Nothing to do: this run had finished {day}at {then:%H:%M}."]


def _ends_of_steps(root: Any, runs_always: Collection[str]) -> Iterator[str]:
    """When each effect in *root* itself ended, without those of *runs_always*. If one
    inside of them ran, so did the one around it. A disabled one ends in every run anew."""
    if not isinstance(root, Mapping):
        return
    meta = root.get("meta")
    records = meta.get("unnamed") if isinstance(meta, Mapping) else None
    ended = list(records.values()) if isinstance(records, Mapping) else []
    ended += [
        node.get("meta")
        for name, node in root.items()
        if name not in ("value", "meta", *runs_always)
        and isinstance(node, Mapping)
        and not is_disabled_node(node)
    ]
    for record in ended:
        time = record.get("completed_at") if isinstance(record, Mapping) else None
        if isinstance(time, str):
            yield time


def changed_documents(
    root: Any,
    *,
    root_name: str,
    kept_before: str,
    runtime: dict[str, Any] | None,
    came_in: Path | None,
) -> list[str]:
    """A warning for each document that a finished ``use`` in *root* ran, and that has
    changed since. The run kept what ended before *kept_before*, when it began."""
    changed: dict[str, str] = {}
    has_changed: dict[str, bool] = {}
    for path, meta, its_root in _kept_uses(root, root_name, kept_before, runtime, came_in):
        document = meta["resolved_path"]
        # Another step can have run the document as it is now.
        ran = f"{document}\0{meta['orchestration_sha256']}"
        if ran not in has_changed:
            has_changed[ran] = _is_another(meta, runtime, its_root)
        if has_changed[ran]:
            changed.setdefault(document, path)
    return [
        f"{document} changed since the run that this one goes on with. {path} had finished, "
        "so its result is kept. To run it again, start there with --from."
        for document, path in changed.items()
    ]


def begun_and_changed(
    node: Any,
    folder: Path,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    entry: Path | None = None,
) -> Iterator[tuple[Path, Path | None]]:
    """The document of each ``use`` in *node* that had begun, hasn't ended, and would run
    another text now, and the library entry that it is or belongs to. What is inside of one
    begins again with it. The run worked in *folder*, and can have noted a path from there."""
    if not isinstance(node, Mapping):
        return
    meta = node.get("meta")
    meta = meta if isinstance(meta, Mapping) else {}
    if isinstance(document := meta.get("resolved_path"), str) and isinstance(
        meta.get("orchestration_sha256"), str
    ):
        if meta.get("completed_at"):
            return
        own = folder / document
        cached = cached_library_root(own, runtime=runtime)
        if entry is None and (meta.get("library_ref") or cached is not None):
            entry = own
        if _is_another(meta, runtime, came_in, folder):
            yield own, entry
            return
        came_in = library_root(own, runtime=runtime) if meta.get("library_ref") else came_in or cached
    others = {"value", "meta", *(("last",) if "completed_passes" in meta else ())}
    for name, below in node.items():
        if name not in others:
            yield from begun_and_changed(below, folder, runtime, came_in, entry)


def _kept_uses(
    node: Any, path: str, before: str, runtime: dict[str, Any] | None, came_in: Path | None
) -> Iterator[tuple[str, Mapping[str, Any], Path | None]]:
    """Each ``use`` of a file in *node* that ended *before* then: its path, its ``meta``,
    and the folder that the library document around it came in."""
    if not isinstance(node, Mapping):
        return
    meta = node.get("meta")
    meta = meta if isinstance(meta, Mapping) else {}
    if isinstance(document := meta.get("resolved_path"), str) and isinstance(
        meta.get("orchestration_sha256"), str
    ):
        ended = meta.get("completed_at")
        if isinstance(ended, str) and ended < before:
            yield path, meta, came_in
        if meta.get("library_ref"):
            came_in = library_root(Path(document), runtime=runtime)
        elif came_in is None:
            came_in = cached_library_root(Path(document), runtime=runtime)
    others = {"value", "meta", *(("last",) if "completed_passes" in meta else ())}
    for name, below in node.items():
        if name not in others:
            yield from _kept_uses(below, f"{path}.{name}", before, runtime, came_in)


def _is_another(
    meta: Mapping[str, Any], runtime: dict[str, Any] | None, came_in: Path | None, folder: Path = Path()
) -> bool:
    """Whether the document isn't the one any more that the ``use`` of *meta* ran, in *folder*.
    False if it can't be read: then there is none to compare."""
    document = folder / meta["resolved_path"]
    pin = meta.get("library_ref")
    fetched = pin.get("cache_path") if isinstance(pin, Mapping) else None
    try:
        confinement_root = (
            folder / str(fetched)
            if fetched
            else child_confinement_root(
                document_folder(document),
                runtime=runtime,
                came_in=None if pin else came_in,
            )
        )
        now = document_content_digest(
            document, load_orchestration_file(document), confinement_root=confinement_root
        )
    except Exception:
        return False
    return now != meta["orchestration_sha256"]
