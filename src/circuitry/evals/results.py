"""The results of ``cof eval``: how ``--json`` and ``--out`` have them, and what
``--against`` makes of an earlier file. No secret is in any of them."""

from __future__ import annotations

import hashlib
import json
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .file import Case
from .numbers import interval, is_hardly_chance
from .plan import CannotStart, Plan
from .runs import Outcome, Ran

__all__ = ["Cell", "Change", "Changes", "Results", "Secrets", "changes", "read_results", "results_of"]

_VERSION = 1


@dataclass(frozen=True)
class Cell:
    """The runs of a case with a model."""

    ran: tuple[Ran, ...]

    @property
    def right(self) -> int:
        return sum(each.right is True for each in self.ran)

    @property
    def ended(self) -> int:
        """Without those that failed."""
        return sum(each.right is not None for each in self.ran)

    @property
    def failed(self) -> int:
        return len(self.ran) - self.ended

    @property
    def counts(self) -> tuple[int, int]:
        return self.right, self.ended


@dataclass(frozen=True)
class Results:
    plan: Plan
    outcome: Outcome
    #: By model and case, in the order of both.
    cells: tuple[tuple[Cell, ...], ...]

    def share(self, column: int) -> float | None:
        """Of all runs with this model that ended."""
        return _share([cell.counts for cell in self.cells[column]])

    def range(self, column: int) -> tuple[float, float] | None:
        return interval([cell.counts for cell in self.cells[column]])

    def is_enough(self, column: int) -> bool:
        share = self.share(column)
        return share is not None and share >= self.plan.checked.evals.enough

    @property
    def is_good(self) -> bool:
        """Every model is right often enough, and nothing failed or is left out."""
        return (
            all(self.is_enough(column) for column in range(len(self.cells)))
            and not any(cell.failed for cells in self.cells for cell in cells)
            and len(self.outcome.ran) == self.plan.runs
        )

    def as_json(self) -> dict[str, Any]:
        evals, outcome = self.plan.checked.evals, self.outcome
        return {
            "version": _VERSION,
            "evals": evals.path.name,
            "of": evals.of,
            "until": self.plan.checked.until,
            "repeat": self.plan.repeat,
            "enough": evals.enough,
            "ok": self.is_good,
            "ended_early": outcome.limit
            or outcome.refused
            or ("It was interrupted." if outcome.signal is not None else None),
            "seconds": round(outcome.seconds, 3),
            "models": [self._model(column) for column in range(len(self.cells))],
            "warnings": outcome.warnings,
        }

    def _model(self, column: int) -> dict[str, Any]:
        cells, its = self.cells[column], self.plan.columns[column]
        ran = [each for cell in cells for each in cell.ran]
        found = self.range(column)
        return {
            "model": its.full_name or None,
            "right": sum(cell.right for cell in cells),
            "ended": sum(cell.ended for cell in cells),
            "failed": sum(cell.failed for cell in cells),
            "share": self.share(column),
            "range": list(found) if found is not None else None,
            "is_enough": self.is_enough(column),
            "tokens": sum(each.tokens for each in ran),
            "seconds": round(sum(each.seconds for each in ran), 3),
            "cost_usd": cost_of(ran),
            "cases": [
                {
                    "name": case.name,
                    "content": _content(case),
                    "right": cell.right,
                    "ended": cell.ended,
                    "failed": cell.failed,
                    "runs": [_run(each) for each in cell.ran],
                }
                for case, cell in zip(self.plan.checked.evals.cases, cells, strict=True)
            ],
        }


def cost_of(ran: Iterable[Ran]) -> float | None:
    costs = [each.cost_usd for each in ran if each.cost_usd is not None]
    return sum(costs) if costs else None


def _run(ran: Ran) -> dict[str, Any]:
    return {
        "right": ran.right,
        "values": dict(ran.values),
        "error": ran.error,
        "tokens": ran.tokens,
        "seconds": round(ran.seconds, 3),
        "cost_usd": ran.cost_usd,
    }


def _content(case: Case) -> str:
    """What is in a case, so that it is known again: an earlier result of another question
    says nothing about this one. (A secret in it isn't worth guessing: it isn't in there.)"""
    inputs = Secrets(case.inputs).hidden(dict(case.inputs))
    content = [inputs, list(case.expect), dict(case.stand_ins)]
    text = json.dumps(content, sort_keys=True)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]


def results_of(plan: Plan, outcome: Outcome, runtime: Mapping[str, Any] | None) -> Results:
    """What the runs gave, in the order of the file, without secrets."""
    cases = plan.checked.evals.cases
    secrets = [Secrets(case.inputs, runtime) for case in cases]
    ran = [secrets[each.case].without(each) for each in outcome.ran]
    ran.sort(key=lambda each: each.turn)
    everywhere = Secrets({}, runtime)
    for each in secrets:
        everywhere.join(each)
    outcome.warnings = [everywhere.hidden(text) for text in outcome.warnings]
    if outcome.refused is not None:
        outcome.refused = everywhere.hidden(outcome.refused)
    cells = tuple(
        tuple(
            Cell(tuple(one for one in ran if (one.column, one.case) == (column, case)))
            for case in range(len(cases))
        )
        for column in range(len(plan.columns))
    )
    return Results(plan, outcome, cells)


class Secrets:
    """What must not be shown: the inputs of a case whose names say that they are secret,
    and what ``runtime.secrets`` takes from the environment."""

    def __init__(
        self, inputs: Mapping[str, Any], runtime: Mapping[str, Any] | None = None
    ) -> None:
        import os

        from ..cli.redaction import REDACTED, names_a_secret
        from ..secrets import SecretValues, variables_of_secrets

        self._shown = REDACTED
        self._numbers: list[int | float] = []
        self._texts: list[str] = []
        for name, value in inputs.items():
            if names_a_secret(name):
                self._collect(value)
        for name in variables_of_secrets(None, runtime or {}):
            self._collect(os.environ.get(name))
        self._values = SecretValues()
        for text in self._texts:
            self._values.add(text, REDACTED)

    def _collect(self, value: Any) -> None:
        if isinstance(value, Mapping):
            value = list(value.values())
        if isinstance(value, list):
            for each in value:
                self._collect(each)
        elif isinstance(value, (int, float)) and not isinstance(value, bool):
            self._numbers.append(value)
            self._texts.append(str(value))
        elif isinstance(value, str) and value.strip():
            self._texts.append(value)

    def join(self, other: Secrets) -> None:
        self._numbers += other._numbers
        for text in other._texts:
            self._values.add(text, self._shown)

    def hidden(self, value: Any) -> Any:
        """*value* without them, and without what looks like the key of somebody."""
        from ..cli.redaction import redact

        return redact(self._without_mine(value))

    def _without_mine(self, value: Any) -> Any:
        if isinstance(value, Mapping):
            return {key: self._without_mine(each) for key, each in value.items()}
        if isinstance(value, list):
            return [self._without_mine(each) for each in value]
        if isinstance(value, (int, float)) and not isinstance(value, bool):
            return self._shown if value in self._numbers else value
        return self._values.scrub(value)

    def without(self, ran: Ran) -> Ran:
        from dataclasses import replace

        from ..cli.redaction import names_a_secret
        from ..core.saved_state import json_safe_default

        values = json.loads(json.dumps(dict(ran.values), default=json_safe_default))
        values = {
            path: self._shown if names_a_secret(path) and value is not None else self.hidden(value)
            for path, value in values.items()
        }
        return replace(ran, values=values, error=self.hidden(ran.error))


# --against


@dataclass(frozen=True)
class Change:
    """The counts of a case before and now."""

    before: tuple[int, int]
    now: tuple[int, int]

    @property
    def says(self) -> str | None:
        """Better or worse, if that is hardly chance. None if nothing has changed."""
        (right_before, before), (right_now, now) = self.before, self.now
        if not before or not now or right_before * now == right_now * before:
            return None
        if not is_hardly_chance(self.before, self.now):
            return "could be chance"
        return "better" if right_now * before > right_before * now else "worse"


@dataclass(frozen=True)
class Changes:
    """What is another than in the earlier results, by model."""

    #: For each model and case. None for one that the earlier results don't have.
    cells: tuple[tuple[Change | None, ...], ...]
    #: For each model the share before and now, of the cases that are compared.
    shares: tuple[tuple[float, float] | None, ...]
    #: What can't be compared, a sentence each.
    left_out: tuple[str, ...]


def read_results(path: Path) -> dict[str, Any]:
    """What an earlier ``--out`` has written."""
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        _check(data)
    except OSError as exc:
        raise CannotStart(f"--against {path} can't be read: {exc.strerror}") from exc
    except (ValueError, TypeError, KeyError, RecursionError) as exc:
        raise CannotStart(f"--against {path}: cof eval --out hasn't written this file") from exc
    found: dict[str, Any] = data
    return found


def _check(data: Any) -> None:
    if data["version"] != _VERSION:
        raise ValueError
    for model in data["models"]:
        if not isinstance(model["model"], str | None):
            raise TypeError
        for case in model["cases"]:
            if not isinstance(case["name"], str) or not isinstance(case["content"], str):
                raise TypeError
            right, ended = case["right"], case["ended"]
            if type(right) is not int or type(ended) is not int or not 0 <= right <= ended:
                raise ValueError


def changes(
    results: Results, before: Mapping[str, Any], not_run: Sequence[str] = ()
) -> Changes:
    """*results* beside *before*. A model is compared with itself, and one with the only
    one that there was before. *not_run* are the cases that are still in the file."""
    left_out: list[str] = []
    models = {model["model"]: model for model in before["models"]}
    columns = results.plan.columns
    cells: list[tuple[Change | None, ...]] = []
    shares: list[tuple[float, float] | None] = []
    cases = results.plan.checked.evals.cases
    for column, its in enumerate(columns):
        then = models.get(its.full_name or None)
        if then is None and len(columns) == len(models) == 1:
            (then,) = models.values()
            left_out.append(f"The results before are of {then['model'] or 'no model'}.")
        if then is None:
            left_out.append(f"{its.name} isn't in the results before.")
            cells.append((None,) * len(cases))
            shares.append(None)
            continue
        pairs = _same_cases(cases, then["cases"])
        cells.append(
            tuple(
                Change((was["right"], was["ended"]), cell.counts) if was is not None else None
                for was, cell in zip(pairs, results.cells[column], strict=True)
            )
        )
        compared = [change for change in cells[-1] if change is not None]
        was_right = _share([change.before for change in compared])
        is_right = _share([change.now for change in compared])
        shares.append(
            (was_right, is_right) if was_right is not None and is_right is not None else None
        )
        left_out += _left_out(cases, pairs, then["cases"], not_run)
    return Changes(tuple(cells), tuple(shares), tuple(dict.fromkeys(left_out)))


def _share(counts: Sequence[tuple[int, int]]) -> float | None:
    ended = sum(each for _, each in counts)
    return sum(right for right, _ in counts) / ended if ended else None


def _same_cases(
    cases: Sequence[Case], before: Sequence[Mapping[str, Any]]
) -> list[Mapping[str, Any] | None]:
    """For each of *cases* the earlier one with the same in it, also if it has got another
    name since."""
    by_name = {was["name"]: was for was in before}
    names = {case.name for case in cases}
    renamed = {was["content"]: was for was in before if was["name"] not in names}
    pairs: list[Mapping[str, Any] | None] = []
    for case in cases:
        was = by_name[case.name] if case.name in by_name else renamed.pop(_content(case), None)
        pairs.append(was if was is not None and was["content"] == _content(case) else None)
    return pairs


def _left_out(
    cases: Sequence[Case],
    pairs: Sequence[Mapping[str, Any] | None],
    before: Sequence[Mapping[str, Any]],
    not_run: Sequence[str],
) -> list[str]:
    names = {was["name"] for was in before}
    new = [case.name for case, was in zip(cases, pairs, strict=True) if was is None]
    added = [name for name in new if name not in names]
    changed = [name for name in new if name in names]
    used = {was["name"] for was in pairs if was is not None}
    used |= {*not_run, *(case.name for case in cases)}
    gone = [was["name"] for was in before if was["name"] not in used]
    said = (("new", added), ("changed", changed), ("no longer there", gone))
    return [f"Not compared, as {what}: {', '.join(which)}." for what, which in said if which]
