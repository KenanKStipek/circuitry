"""``--as`` (#1130): the text of one file, taken for the document at another
path."""

from __future__ import annotations

from pathlib import Path
from typing import Any

from ..core.document_text import DocumentText
from ..core.prompt_files import document_folder
from .library_sources import LibraryRegistry, LibrarySourceError
from .orchestration_loader import ORCHESTRATION_SUFFIXES

__all__ = ["read_text_as"]


def read_text_as(file: Path, path: Path, *, runtime: dict[str, Any] | None) -> DocumentText:
    """The text in *file*, to be taken for the document at *path*, which needn't
    be there. Its folder does. *runtime* is a config's, with its library sources.

    Raises :class:`ValueError` with the sentence that says what is wrong.
    """
    if not file.is_file():
        raise ValueError(f"--as runs the text of a file, and there is none at {file}.")
    if path.suffix.lower() not in ORCHESTRATION_SUFFIXES or path.is_dir():
        raise ValueError(
            f"--as wants the path of a document, such as ./issue.yml, and {str(path)!r} isn't one."
        )
    folder = document_folder(path)
    if not folder.is_dir():
        raise ValueError(f"--as {path}: there is no folder {folder}.")
    try:
        registry = LibraryRegistry.from_runtime(runtime)
    except LibrarySourceError:
        registry = LibraryRegistry.default()
    if registry.is_cache_path(file):
        # A text is the user's own, so this would be a way around the limits of
        # a document that was fetched.
        raise ValueError(
            f"--as runs a text of your own, and {file} came from a library. "
            "Run it by its path, or copy it first."
        )
    try:
        return DocumentText(data=file.read_bytes(), read_from=file, stands_for=path)
    except OSError as exc:
        raise ValueError(f"Could not read {file}: {exc.strerror}") from exc
