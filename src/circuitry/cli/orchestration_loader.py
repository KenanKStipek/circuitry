from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import yaml  # type: ignore[import-untyped]

from ..core.document_text import Document, document_bytes, document_suffix, place_of
from ..core.finding import Finding
from ..core.json_load import DuplicateKeyError as JsonDuplicateKeyError
from ..core.json_load import load_json
from ..core.yaml_load import DuplicateKeyError, load_yaml

try:
    from toon_format import decode as _toon_decode
    from toon_format import encode as _toon_encode
except ImportError:
    _toon_decode = None  # type: ignore[assignment]
    _toon_encode = None  # type: ignore[assignment]

ORCHESTRATION_SUFFIXES = {".yml", ".yaml", ".json", ".toon"}

FORMAT_LABELS: dict[str, str] = {
    ".yml": "YAML",
    ".yaml": "YAML",
    ".json": "JSON",
    ".toon": "TOON",
}


def load_orchestration_file(
    path: Document, *, file_cache: dict[Path, bytes] | None = None
) -> dict[str, Any]:
    """Loads and parses *path* as an orchestration document, or the text that
    stands for one.

    *file_cache*, when given, is this document's single on-disk read for
    the whole load/consent/compile cycle it belongs to (#405): the exact
    bytes parsed here are the same bytes that consent is about
    (``cli.document_consent.approval_for``) given the same dict, and the same bytes a later ``compile_orchestration(...,
    file_cache=file_cache)`` call resolves every ``{file: ...}`` prompt
    source against.
    """
    suffix = document_suffix(path)
    if suffix not in ORCHESTRATION_SUFFIXES:
        supported = ", ".join(sorted(ORCHESTRATION_SUFFIXES))
        raise ValueError(
            Finding(
                f"Unsupported orchestration format: {suffix}. Supported: {supported}",
                "unsupported-format",
            )
        )

    label = FORMAT_LABELS[suffix]
    raw = document_bytes(path, file_cache).decode("utf-8").replace("\r\n", "\n").replace("\r", "\n")

    if suffix in {".yml", ".yaml"}:
        try:
            data = load_yaml(raw) or {}
        except DuplicateKeyError as exc:
            raise DuplicateKeyError(exc.args[0].saying(f"{place_of(path)}: {exc}")) from None
    elif suffix == ".json":
        try:
            data = load_json(raw)
        except JsonDuplicateKeyError as exc:
            raise JsonDuplicateKeyError(exc.args[0].saying(f"{place_of(path)}: {exc}")) from None
    elif suffix == ".toon":
        if _toon_decode is None:
            raise ImportError(
                "The 'toon-format' package is required to load .toon files. "
                "Install it with: pip install 'circuitry-cof[toon]'"
            )
        data = _toon_decode(raw)
    else:
        raise ValueError(f"Unsupported orchestration format: {suffix}")

    if not isinstance(data, dict):
        raise ValueError(
            Finding(
                f"Orchestration {label} must be a mapping/object at the root.",
                "wrong-type",
            )
        )
    return data


def serialize_orchestration(data: dict[str, Any], fmt: str) -> str:
    if fmt == "yaml":
        return yaml.dump(data, default_flow_style=False, sort_keys=False)
    if fmt == "json":
        return json.dumps(data, indent=2, ensure_ascii=False)
    if fmt == "toon":
        if _toon_encode is None:
            raise ImportError(
                "The 'toon-format' package is required to serialize to TOON. "
                "Install it with: pip install 'circuitry-cof[toon]'"
            )
        return _toon_encode(data)
    raise ValueError(f"Unsupported output format: {fmt!r}. Supported: yaml, json, toon")
