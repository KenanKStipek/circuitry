"""The file of ``cof eval``: what it says, and what is wrong in it.

What is wrong is a :class:`Finding`, like the mistakes in a document, and
:func:`with_lines` puts the line in front of each.
"""

from __future__ import annotations

import json
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from functools import lru_cache
from pathlib import Path
from typing import Any

from ..core.document_text import Document, document_bytes, document_suffix, place_of
from ..core.finding import Finding, in_step

__all__ = ["Case", "Evals", "is_evals", "read_evals", "with_lines"]

_SCHEMA_PATH = Path(__file__).resolve().parents[1] / "schema" / "evals.schema.json"


@dataclass(frozen=True)
class Case:
    name: str
    expect: tuple[str, ...]
    inputs: Mapping[str, Any] = field(default_factory=dict)
    stand_ins: Mapping[str, Any] = field(default_factory=dict)
    #: Where it is in the file, for a mistake (``cases[2]``).
    place: str = ""

    def place_of_expect(self, index: int) -> str:
        return f"{self.place}.expect" + (f"[{index}]" if len(self.expect) > 1 else "")


@dataclass(frozen=True)
class Evals:
    path: Path
    #: As the file has it, and where that is.
    of: str
    document: Path
    cases: tuple[Case, ...]
    stand_ins: Mapping[str, Any]
    runs: tuple[str, ...]
    #: As the file has it, so with or without `prime.`.
    until: str | None
    repeat: int
    enough: float
    models: tuple[str, ...]


def is_evals(data: Any) -> bool:
    """Whether *data* is a file of this kind, and not an orchestration."""
    return (
        isinstance(data, Mapping)
        and "of" in data
        and "cases" in data
        and "effects" not in data
        and "steps" not in data
    )


@lru_cache(maxsize=1)
def _schema() -> dict[str, Any]:
    schema: dict[str, Any] = json.loads(_SCHEMA_PATH.read_text(encoding="utf-8"))
    return schema


def read_evals(path: Path, data: Any) -> tuple[Evals | None, list[Finding]]:
    """What *data*, the content of the file *path*, says, and all that is wrong in it, but
    for what needs the document (``evals.check``). None if it can't be read as one."""
    wrong = _schema_mistakes(data)
    if wrong:
        return None, wrong
    cases: list[Case] = []
    for index, each in enumerate(data["cases"]):
        place = f"cases[{index}]"
        expect = each["expect"]
        case = Case(
            each["name"],
            (expect,) if isinstance(expect, str) else tuple(expect),
            _plain(each, "inputs", place, wrong),
            _plain(each, "stand_ins", place, wrong),
            place,
        )
        if any(case.name == other.name for other in cases):
            message = f"{place}.name: there is another case {case.name!r}"
            wrong.append(Finding(message, "invalid-value", f"{place}.name"))
        for number, expr in enumerate(case.expect):
            wrong += _condition_mistakes(expr, case.place_of_expect(number))
        cases.append(case)
    enough = data.get("enough", 0.9)
    if enough != enough:
        wrong.append(Finding("enough: nan is no share", "invalid-value", "enough"))
    evals = Evals(
        path=path,
        of=data["of"],
        document=path.parent / data["of"],
        cases=tuple(cases),
        stand_ins=_plain(data, "stand_ins", "", wrong),
        runs=tuple(data.get("runs", ())),
        until=data.get("until"),
        repeat=int(data.get("repeat", 5)),
        enough=float(enough),
        models=tuple(dict.fromkeys(data.get("models", ()))),
    )
    return evals, wrong


def with_lines(found: Iterable[str], document: Document) -> list[Finding]:
    """Each of *found* with the file and the line in front, as far as it has one, in the
    order of the lines."""
    from ..core.problems import problems

    findings = [each if isinstance(each, Finding) else Finding(each, "other") for each in found]
    text = document_bytes(document).decode("utf-8", "replace")
    placed = problems(text, document_suffix(document), findings, [], read=dict)
    label = place_of(document).name
    said = []
    for each, its in zip(findings, placed, strict=True):
        line = its["span"]["start"]["line"] + 1 if its["span"] else 0
        said.append((line, each.saying(f"{label}{f':{line}' if line else ''}: {each}")))
    return [each for _, each in sorted(said, key=lambda pair: pair[0])]


def _schema_mistakes(data: Any) -> list[Finding]:
    from ..core.document_check import _describe_schema_error, schema_error_sort_key
    from ..core.schema_corners import extended_validator

    errors = extended_validator(_schema()).iter_errors(data)
    return [
        _describe_schema_error(each)
        for each in sorted(errors, key=lambda each: schema_error_sort_key(data, each))
    ]


def _plain(holder: Mapping[str, Any], key: str, place: str, wrong: list[Finding]) -> dict[str, Any]:
    """The mapping *key* of *holder* as JSON has it, which is how a state keeps it: YAML
    has dates, and a list can be in itself."""
    from ..core.saved_state import json_safe_default

    values = {}
    for name, value in holder.get(key, {}).items():
        where = ".".join(filter(None, (place, key)))
        if not isinstance(name, str):
            message = f"{where}: {name!r} is no name; put it in quotes"
            wrong.append(Finding(message, "invalid-value", where))
            continue
        try:
            text = json.dumps(value, default=json_safe_default, allow_nan=False)
            values[name] = json.loads(text)
        except (TypeError, ValueError, RecursionError) as exc:
            why = "it is nested too deeply" if isinstance(exc, RecursionError) else str(exc)
            message = f"{where}.{name}: this can't be written as JSON ({why})"
            wrong.append(Finding(message, "invalid-value", where, key=name))
    return values


def _condition_mistakes(expr: str, place: str) -> list[Finding]:
    from ..core.cel_eval import validate_cel_syntax
    from ..core.problems import finding_of
    from ..core.state_ns import validate_cel_expr

    try:
        with in_step(place):
            validate_cel_expr(expr, effect_path=place)
            validate_cel_syntax(expr, effect_path=place)
    except ValueError as exc:
        return [finding_of(exc)]
    return []
