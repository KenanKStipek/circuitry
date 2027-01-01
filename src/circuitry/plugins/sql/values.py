"""The values of a row as JSON can have them, and a mapping or a list as one
value of a statement."""

from __future__ import annotations

import datetime
import decimal
import json
import uuid
from collections.abc import Iterable, Iterator
from typing import Any


def jsonable(value: Any) -> Any:
    """*value*, as a driver gives it, for the state of a run: a decimal as its
    exact text (never a float: money must not round), a date or a time in ISO
    8601, a UUID as its text, and bytes in hex."""
    if value is None or isinstance(value, bool | int | float | str):
        return value
    if isinstance(value, decimal.Decimal):
        return str(value)
    if isinstance(value, datetime.datetime | datetime.date | datetime.time):
        return value.isoformat()
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, bytes | bytearray | memoryview):
        return bytes(value).hex()
    if isinstance(value, dict):
        return {str(k): jsonable(v) for k, v in value.items()}
    if isinstance(value, set | frozenset):
        return sorted(map(jsonable, value), key=str)
    if isinstance(value, list | tuple):
        return [jsonable(item) for item in value]
    return str(value)


def named(columns: list[str], rows: Iterable[Any]) -> Iterator[dict[str, Any]]:
    """*rows*, each of them by the names of its *columns*."""
    for row in rows:
        yield dict(zip(columns, map(jsonable, row), strict=True))


def size_of(row: dict[str, Any]) -> int:
    """The bytes of *row* in a list of rows, as JSON text in UTF-8."""
    return len(json.dumps(row, ensure_ascii=False).encode("utf-8", "replace")) + len(", ")


def json_text(value: dict[Any, Any] | list[Any]) -> str:
    return json.dumps(jsonable(value), ensure_ascii=False)


def without_mappings(value: Any) -> Any:
    """*value* to bind, where the database has no type for a mapping or a list."""
    return json_text(value) if isinstance(value, dict | list) else value
