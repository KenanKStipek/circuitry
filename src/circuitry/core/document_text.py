"""A document as a run or a check gets it: the file at its path, or a text that
stands for that file (``cof run changed.yml --as issue.yml``, #1130)."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import TypeAlias

from .prompt_files import FileReadCache, read_file_cached

__all__ = ["Document", "DocumentText", "document_bytes", "document_suffix", "place_of"]


@dataclass(frozen=True)
class DocumentText:
    """A text that is read once and taken for the document at *stands_for*.

    What the text names leads from there, and so do its name and its settings.
    The file at that path isn't read for it, and needn't be there: a document
    that uses that path gets the file. The text is the user's own, also where
    the path leads into a library.
    """

    data: bytes
    #: The file that it was read from. Its suffix says what format it is in.
    read_from: Path
    stands_for: Path


Document: TypeAlias = Path | DocumentText


def place_of(document: Document) -> Path:
    """The path that *document* is at, or stands for."""
    return document.stands_for if isinstance(document, DocumentText) else document


def document_suffix(document: Document) -> str:
    """The suffix that says what format *document* is in."""
    file = document.read_from if isinstance(document, DocumentText) else document
    return file.suffix.lower()


def document_bytes(document: Document, file_cache: FileReadCache | None = None) -> bytes:
    """*document* as it is, its file read through *file_cache*. A text is never
    put there: its path is the file's."""
    if isinstance(document, DocumentText):
        return document.data
    return read_file_cached(document, file_cache)
