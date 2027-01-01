"""What ``cof eval`` shows: the line before the runs, the table, and what was wrong."""

from __future__ import annotations

import json
import textwrap
from collections import Counter
from collections.abc import Iterator, Mapping, Sequence
from typing import Any

from rich.cells import cell_len, set_cell_size
from rich.text import Text

from .plan import Plan
from .results import Cell, Change, Changes, Results, cost_of

__all__ = ["before_it_starts", "table", "what_was_wrong"]

#: How much of a value, and of an error, is shown.
_VALUE, _ERROR = 60, 500
#: How many different wrong answers of a case.
_ANSWERS = 3
_GAP = 4
#: How short the name of a case gets at least, on a narrow terminal.
_SHORTEST_NAME = 10


def before_it_starts(plan: Plan) -> list[str]:
    """What it will do, one sentence or more in each line."""
    evals = plan.checked.evals
    cases = _count(len(evals.cases), "case")
    models = f", with {_count(len(plan.columns), 'model')}" if plan.asks_a_model else ""
    often = "once" if plan.repeat == 1 else f"{plan.repeat} times each"
    first = f"{evals.document.name}: {cases}, {often}{models}."
    if plan.asks_a_model:
        prompts = f"At least {_count(plan.fewest_prompts, 'prompt')}"
        if not plan.fewest_prompts:
            prompts = "Only the runs know how many prompts there are"
        lines = [f"{first} {prompts}{'' if plan.may_leave else ', all on this computer'}."]
        if plan.leaves:
            lines += _where_they_go(plan)
        if plan.only_runs_know:
            lines.append(
                f"Only a run knows {' and '.join(plan.only_runs_know)}, and so where the "
                "prompts of that go: they can leave this computer."
            )
    elif plan.agents:
        lines = [first]
    elif any(each.can_vary for each in plan.checked.reaches):
        lines = [f"{first} No prompt can run in what is measured, but steps that run for real."]
    else:
        lines = [f"{first} No prompt can run in what is measured, so once is enough."]
    if plan.agents:
        one = len(plan.agents) == 1
        lines.append(
            f"{', '.join(plan.agents)} {'is an agent' if one else 'are agents'}: "
            f"{'its program sends' if one else 'their programs send'} prompts wherever "
            f"{'it is' if one else 'they are'} set up to."
        )
    lines += plan.no_adapters
    stand_ins = {step.path: None for each in plan.checked.reaches for step in each.stand_ins}
    if stand_ins:
        lines.append(f"Stand-ins: {', '.join(stand_ins)}.")
    real = {step.path: None for each in plan.checked.reaches for step in each.for_real}
    if real:
        lines.append(f"These steps run for real, each time: {', '.join(real)}.")
    if plan.keep_their_model:
        which = ", ".join(plan.keep_their_model)
        lines.append(f"With a model of their own, whatever is compared: {which}.")
    if plan.nobody_measures:
        names = ", ".join(plan.nobody_measures)
        one = len(plan.nobody_measures) == 1
        add = ", ".join(f'{name}: ""' for name in plan.nobody_measures)
        lines.append(
            f"{names} {'runs' if one else 'run'} every time, as {'it is' if one else 'they are'} "
            f"in a finally:. If you don't measure {'it' if one else 'them'}, add a stand-in: "
            f"stand_ins: {{{add}}}"
        )
    return [one_line(line) for line in lines]


def _where_they_go(plan: Plan) -> list[str]:
    places = {name: place for column in plan.columns for name, place in column.places.items()}
    places.update(plan.leaves)
    leaves = [f"{name} sends them to {place}" for name, place in places.items() if place]
    stay = [name for name, place in places.items() if place is None]
    lines = [f"They leave this computer: {', '.join(leaves)}."]
    if stay:
        lines.append(f"Those of {', '.join(stay)} stay on it.")
    return lines


def table(results: Results, changes: Changes | None, width: int | None) -> list[Text]:
    """The lines of the table. Without a *width*, as wide as it gets; if that is too wide
    for a terminal, one model is below the other. No line is ever broken."""
    columns = range(len(results.cells))
    names = [one_line(column.name) for column in results.plan.columns]
    labels = [one_line(case.name) for case in results.plan.checked.evals.cases]
    rows = [_column(results, changes, column) for column in columns]
    labels += [label for label, _ in _sums(results, changes, 0)]
    whole = _lines(labels, names, rows, max(map(cell_len, labels)))
    if width is None or max(line.cell_len for line in whole) <= width:
        return whole
    lines: list[Text] = []
    for name, cells in zip(names, rows, strict=True):
        room = width - _GAP - max(cell.cell_len for cell in cells)
        widest = max(map(cell_len, labels))
        if room < widest:
            widest = min(widest, max(room, _SHORTEST_NAME))
        if lines:
            lines.append(Text())
        lines.append(Text(name, style="bold"))
        lines += _lines(labels, None, [cells], widest)
    return lines


def _lines(
    labels: Sequence[str], names: Sequence[str] | None, rows: Sequence[Sequence[Text]], widest: int
) -> list[Text]:
    widths = [
        max([cell.cell_len for cell in cells] + ([cell_len(names[at])] if names else []))
        for at, cells in enumerate(rows)
    ]
    lines = []
    if names:
        lines.append(_line("", widest, [Text(name, style="bold") for name in names], widths))
    for at, label in enumerate(labels):
        lines.append(_line(_cut(label, widest), widest, [cells[at] for cells in rows], widths))
    return lines


def _line(label: str, widest: int, cells: Sequence[Text], widths: Sequence[int]) -> Text:
    line = Text(set_cell_size(label, widest))
    for cell, width in zip(cells, widths, strict=True):
        line.append(" " * _GAP)
        line.append_text(cell)
        line.append(" " * (width - cell.cell_len))
    line.rstrip()
    return line


def _column(results: Results, changes: Changes | None, column: int) -> list[Text]:
    cells = results.cells[column]
    its = changes.cells[column] if changes is not None else (None,) * len(cells)
    return [
        *(_cell(cell, change, results) for cell, change in zip(cells, its, strict=True)),
        *(value for _, value in _sums(results, changes, column)),
    ]


def _cell(cell: Cell, change: Change | None, results: Results) -> Text:
    if not cell.ran:
        return Text("– not run", style="dim")
    enough = results.plan.checked.evals.enough
    is_enough = cell.ended > 0 and cell.right / cell.ended >= enough
    text = Text("✓ " if is_enough else "✗ ", style="green" if is_enough else "red")
    text = Text.assemble(text, "")
    if change is None and not cell.ended:
        text.append(f"{cell.failed} failed")
        return text
    if change is None:
        text.append(f"{cell.right}/{cell.ended}")
    else:
        usual = (results.plan.repeat,) * 2
        (right_before, before), (right_now, now) = change.before, change.now
        if (before, now) == usual:
            text.append(f"{right_before} → {right_now}")
        else:
            text.append(f"{right_before}/{before} → {right_now}/{now}")
        if change.says is not None:
            style = {"better": "green", "worse": "red"}.get(change.says, "")
            text.append("  ")
            text.append(change.says, style=style)
    if cell.failed:
        text.append(f", {cell.failed} failed")
    return text


def _sums(results: Results, changes: Changes | None, column: int) -> Iterator[tuple[str, Text]]:
    """The rows below the cases. Every column has the same ones."""
    enough = results.plan.checked.evals.enough
    share, found = results.share(column), results.range(column)
    right = "–"
    if share is not None and found is not None:
        right = f"{percent(share, enough)} ({found[0]:.0%} to {found[1]:.0%})"
    compared = changes.shares[column] if changes is not None else None
    before = f"{percent(compared[0], enough)} → " if compared is not None else ""
    all_are = changes is None or all(
        None not in cells for cells in changes.cells if any(each is not None for each in cells)
    )
    yield "right", Text((before if all_are else "") + right)
    if not all_are:
        now = percent(compared[1], enough) if compared is not None else "–"
        yield "right, compared", Text(before + now)
    ran = [each for cell in results.cells[column] for each in cell.ran]
    tokens, seconds = sum(each.tokens for each in ran), sum(each.seconds for each in ran)
    yield "tokens, time", Text(f"{_thousands(tokens)}, {_duration(seconds)}")
    costs = [cost_of([one for cell in cells for one in cell.ran]) for cells in results.cells]
    if any(costs):
        cost = costs[column]
        yield "cost", Text("not known" if cost is None else f"${cost:.2f}" if cost >= 0.1 else f"${cost:.4f}")


def percent(share: float, enough: float) -> str:
    """*share*, and never as if it had reached *enough*, or all, when it hasn't."""
    text = f"{share:.0%}"
    for digits in range(4):
        text = f"{share:.{digits}%}"
        shown = float(text[:-1]) / 100
        if all((shown >= mark) == (share >= mark) for mark in (enough, 1.0)):
            break
    return text


def what_was_wrong(results: Results) -> list[str]:
    """For each case that isn't always right: what the wrong runs had, the most frequent
    first, and why others failed."""
    lines = []
    plan = results.plan
    for at, case in enumerate(plan.checked.evals.cases):
        for column, its in zip(results.cells, plan.columns, strict=True):
            cell = column[at]
            who = f"{case.name}, {its.name}" if len(plan.columns) > 1 else case.name
            wrong = Counter(_had(each.values) for each in cell.ran if each.right is False)
            for had, times in wrong.most_common(_ANSWERS):
                lines.append(f"{who}: {times} of {cell.ended} had {had}")
            others = sum(times for _, times in wrong.most_common()[_ANSWERS:])
            if others:
                lines.append(f"{who}: {others} of {cell.ended} had something else again")
            failed = Counter(
                _cut(one_line(each.error or ""), _ERROR) for each in cell.ran if each.right is None
            )
            for why, times in failed.most_common(_ANSWERS):
                lines.append(f"{who}: {times} of {len(cell.ran)} failed: {why}")
    return [one_line(line) for line in lines]


def _had(values: Mapping[str, Any]) -> str:
    if not values:
        return "another state"
    return ", ".join(
        f"{path} not set" if value is None else f"{path} = {_short(value)}"
        for path, value in values.items()
    )


def _short(value: Any) -> str:
    return _cut(one_line(json.dumps(value, ensure_ascii=False)), _VALUE)


def one_line(text: str) -> str:
    """*text* in one line, and so that any file can take it."""
    return " ".join(text.split()).encode("utf-8", "replace").decode("utf-8")


def _cut(text: str, width: int) -> str:
    if cell_len(text) <= width:
        return text
    return set_cell_size(text, width - 1).rstrip() + "…"


def wrapped(line: str, width: int | None) -> list[str]:
    """*line* for a terminal: what goes on below is indented."""
    if width is None or width < 20 or not line:
        return [line]
    return textwrap.wrap(
        line, width, subsequent_indent="  ", break_long_words=False, break_on_hyphens=False
    )


def _count(number: int, what: str) -> str:
    return f"{number:,} {what}" + ("" if number == 1 else "s")


def _thousands(number: int) -> str:
    if number < 1000:
        return str(number)
    if number < 999_950:
        return f"{number / 1000:.1f}k"
    return f"{number / 1_000_000:.1f}M"


def _duration(seconds: float) -> str:
    if seconds < 9.95:
        return f"{seconds:.1f}s"
    whole = round(seconds)
    minutes, rest = divmod(whole, 60)
    hours, minutes = divmod(minutes, 60)
    if hours:
        return f"{hours}h {minutes}m"
    return f"{minutes}m {rest}s" if minutes else f"{rest}s"
