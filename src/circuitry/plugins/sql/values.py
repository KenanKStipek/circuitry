"""The values of a row as JSON can have them, and a mapping or a list as one
value of a statement."""

from __future__ import annotations

import datetime
import decimal
import json
import uuid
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
    if isinstance(value, list | tuple | set):
        return [jsonable(item) for item in value]
    return str(value)


def json_text(value: dict[Any, Any] | list[Any]) -> str:
    return json.dumps(jsonable(value), ensure_ascii=False)


def without_mappings(value: Any) -> Any:
    """*value* to bind, where the database has no type for a mapping or a list."""
    return json_text(value) if isinstance(value, dict | list) else value
