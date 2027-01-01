"""The table and the numbers in it, without a run (#1319)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.redaction import REDACTED
from circuitry.evals.check import Checked
from circuitry.evals.file import Case, Evals
from circuitry.evals.plan import Column, Plan
from circuitry.evals.results import Changes, Results, changes, results_of
from circuitry.evals.runs import Outcome, Ran
from circuitry.evals.secrets import Secrets
from circuitry.evals.steps import Step
from circuitry.evals.table import (
    _duration,
    _thousands,
    percent,
    table,
    what_was_wrong,
    wrapped,
)


def _results(*columns: list[str], repeat: int = 4, **case: Any) -> Results:
    """*columns* have a text for each case: ``+`` is right, ``-`` wrong and ``!`` failed."""
    names = [f"case {at}" for at in range(len(columns[0]))]
    cases = tuple(Case(name, ("true",), **{"inputs": {"at": name}, **case}) for name in names)
    evals = Evals(Path("x.evals.yml"), "x.yml", Path("x.yml"), cases, {}, (), None, repeat, 0.9, ())
    checked = Checked(evals, {}, Step("document", {}), None, ())
    models = tuple(
        Column(f"m{at}", "a", f"m{at}", full_name=f"a/m{at}") for at in range(len(columns))
    )
    plan = Plan(checked, models, repeat, 1, True, 0, (), (), (), (), (), (), {})
    ran = [
        Ran(at, number, turn, {"+": True, "-": False, "!": None}[what], "broken" if what == "!" else None,
            {"state.x": turn} if what == "-" else {})
        for at, column in enumerate(columns)
        for number, runs in enumerate(column)
        for turn, what in enumerate(runs)
    ]  # fmt: skip
    return results_of(plan, Outcome(ran), {})


def _shown(results: Results, before: Changes | None = None, width: int | None = None) -> str:
    return "\n".join(line.plain for line in table(results, before, width))


def test_it_counts_what_there_is() -> None:
    results = _results(["++++", "+++", "--", "!!", ""])
    assert _shown(results).splitlines()[1:6] == [
        "case 0          ✓ 4/4",
        "case 1          ✓ 3/3",
        "case 2          ✗ 0/2",
        "case 3          ✗ 2 failed",
        "case 4          – not run",
    ]
    assert not results.is_good


def test_it_is_good_only_if_all_ran_and_nothing_failed() -> None:
    assert _results(["++++"]).is_good
    assert not _results(["+++"]).is_good
    assert not _results(["+++!"]).is_good
    assert not _results(["++++"], ["----"]).is_good


def test_the_most_frequent_wrong_answers_come_first() -> None:
    results = _results(["-", "!!+!"])
    assert what_was_wrong(results) == [
        "case 0: 1 of 1 had state.x = 0",
        "case 1: 3 of 4 failed: broken",
    ]


@pytest.mark.parametrize(
    ("share", "enough", "text"),
    [(0.5, 0.9, "50%"), (0.9, 0.9, "90%"), (0.896, 0.9, "89.6%"), (0.998, 0.9, "99.8%"),
     (1, 1, "100%"), (0.9996, 1, "99.96%"), (2 / 3, 2 / 3, "67%"), (0, 0, "0%")],
)  # fmt: skip
def test_a_share_is_never_rounded_up_to_what_it_isnt(share: float, enough: float, text: str) -> None:
    assert percent(share, enough) == text


def _changes(now: list[str], before: list[str], **more: Any) -> tuple[Results, Changes]:
    results = _results(now)
    return results, changes(results, _results(before, **more).as_json())


def test_better_and_worse() -> None:
    results, found = _changes(["++++", "----", "+++-", "++++"], ["----", "++++", "++++", "++++"])
    assert [change and change.says for change in found.cells[0]] == [
        "better", "worse", "could be chance", None,
    ]  # fmt: skip
    lines = _shown(results, found).splitlines()
    assert lines[1] == "case 0          ✓ 0 → 4  better"
    assert lines[5].startswith("right           75% → 69% (")


def test_a_case_with_something_else_in_it_isnt_compared() -> None:
    _, found = _changes(["++++"], ["----"], inputs={"at": "another question"})
    assert found.cells == ((None,),)
    assert found.left_out == ("Not compared, as changed: case 0.",)


def test_a_case_with_another_name_is_still_the_same() -> None:
    results = _results(["++++"])
    earlier = _results(["----"]).as_json()
    earlier["models"][0]["cases"][0]["name"] = "its old name"
    found = changes(results, earlier)
    assert found.cells[0][0] is not None and found.left_out == ()


def test_another_model_is_compared_if_each_has_only_one() -> None:
    results = _results(["++++"])
    earlier = _results(["----"]).as_json()
    earlier["models"][0]["model"] = "a/another"
    found = changes(results, earlier)
    assert found.cells[0][0] is not None
    assert found.left_out == ("The results before are of a/another.",)
    two = changes(_results(["++++"], ["++++"]), earlier)
    assert two.cells == ((None,), (None,))


def test_a_case_that_isnt_wanted_now_isnt_gone() -> None:
    earlier = _results(["++++", "++++"]).as_json()
    assert changes(_results(["++++"]), earlier, ["case 1"]).left_out == ()
    assert changes(_results(["++++"]), earlier).left_out == ("Not compared, as no longer there: case 1.",)


def test_a_narrow_terminal_has_one_model_below_the_other() -> None:
    results = _results(["++++"], ["----"])
    assert "m0" in _shown(results, width=80).splitlines()[0]
    narrow = _shown(results, width=44).splitlines()
    assert [line for line in narrow if line in ("m0", "m1")] == ["m0", "m1"]
    assert max(map(len, narrow)) <= 44


def test_a_secret_is_hidden_wherever_it_is() -> None:
    inputs = {"password": {"old": "abc1", "pin": 4711}, "mail": "x"}
    hidden = Secrets(inputs).hidden({"a": ["is abc1", 4711, 4712], "b": "pin 4711", "c": True, "abc1": 1})
    assert "abc1" not in str(hidden) and hidden["a"][1:] == [REDACTED, 4712]
    assert "4711" not in hidden["b"] and hidden["c"] is True
    paths = {"state.input.password": "no", "state.input.mail": "x"}
    shown = {path: Secrets({}).hidden_at(path, value) for path, value in paths.items()}
    assert shown == {"state.input.password": REDACTED, "state.input.mail": "x"}


def test_short_numbers() -> None:
    assert [_thousands(each) for each in (999, 11_900, 999_960)] == ["999", "11.9k", "1.0M"]
    assert [_duration(each) for each in (0.04, 9.96, 59.6, 315, 3700)] == [
        "0.0s", "10s", "1m 0s", "5m 15s", "1h 1m",
    ]  # fmt: skip


def test_a_line_goes_on_indented() -> None:
    assert wrapped("one two three four five", 20) == ["one two three four", "  five"]
    assert wrapped("one two three four five", None) == ["one two three four five"]
    assert wrapped("", 20) == [""]
