"""``cof answer``: what waits for a person, and an answer to it (``cli/answer.py``)."""

from __future__ import annotations

import json
import os
import re
import signal
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
import typer
from typer.testing import CliRunner, Result

from circuitry.ask.folder import (
    OpenQuestion,
    QuestionsOfRun,
    hold,
    timestamp,
    waiting_runs,
)
from circuitry.ask.form import check_answer, read_form
from circuitry.ask.terminal import Terminal, Typed
from circuitry.cli.answer import _ask, _end_with_cleanup, _waits_on
from circuitry.cli.app import app
from circuitry.core.cancellation import deferred_signal_region

FORM = {"what": {"options": ["publish", "stop"], "default": "stop"}, "file": {"format": "file", "required": False}}


@pytest.fixture(autouse=True)
def questions(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(tmp_path / "questions"))
    monkeypatch.delenv("CIRCUITRY_RUN_ID", raising=False)
    return tmp_path / "questions"


class Asking:
    """A run that asks, and takes the first answer that is valid."""

    def __init__(self, run_id: str, folder: Path, **about: Any) -> None:
        folder.mkdir(exist_ok=True)
        data = {"document": f"{folder}/{run_id[:4]}.yml", "name": "prime", "cwd": str(folder), **about}
        self._run = QuestionsOfRun(run_id, lambda: data)
        self.taken: list[Any] = []
        self._ends = threading.Event()
        self._threads: list[threading.Thread] = []

    def ask(self, path: str = "prime.go", *, looks: bool = True, **params: Any) -> OpenQuestion:
        params = params or {"question": "Publish?", "options": ["publish", "stop"]}
        form = read_form(params, step="go").form
        assert form is not None
        question = self._run.ask(
            {"path": path, "asked_at": timestamp(), "document": "doc.yml", "by_model": False, "form": form.data}
        )
        if looks:
            self._threads.append(threading.Thread(target=self._take, args=(question, form.data)))
            self._threads[-1].start()
        return question

    def _take(self, question: OpenQuestion, form: dict[str, Any]) -> None:
        while not self._ends.wait(0.01):
            sent = question.answer()
            if sent is not None:
                value, problems = check_answer(form, sent.given)
                if not problems:
                    self.taken.append((value, sent.source))  # First: `cof answer` ends once it is taken.
                    question.take()
                    return
                question.refuse(sent, [problem.sentence() for problem in problems])

    def close(self) -> None:
        self._ends.set()
        for thread in self._threads:
            thread.join(10)
        self._run.close()


@pytest.fixture
def asks(tmp_path: Path) -> Iterator[Any]:
    runs: list[Asking] = []

    def start(run_id: str, **about: Any) -> Asking:
        runs.append(Asking(run_id, tmp_path / "work", **about))
        return runs[-1]

    yield start
    for each in runs:
        each.close()


def answer(*arguments: str) -> Result:
    return CliRunner().invoke(app, ["answer", *arguments], env={"COLUMNS": "200"})


def said(result: Result) -> str:
    """Without colors, on whichever stream."""
    return re.sub(r"\x1b\[[0-9;]*m", "", result.output)


def test_nothing_waits() -> None:
    result = answer()
    assert (result.exit_code, said(result)) == (0, "No run waits for an answer.\n")
    assert json.loads(answer("--json").output) == []
    assert answer("notes").exit_code == 1


def test_the_list_has_every_question_the_oldest_first(asks: Any) -> None:
    second = asks("bbbb-2", label="nightly")
    asks("aaaa-1").ask("prime.a", title="Notes [1]", question="Well?")
    clock = second.ask("prime.b")
    clock.write_clock(5_400_000, stands=False)
    clock = second.ask("prime.c")
    clock.write_clock(5_400_000, stands=True)
    lines = said(answer()).splitlines()
    assert lines[0] == "1. doc.yml asks at prime.a: Notes [1]"
    assert lines[2] == "2. doc.yml asks at prime.b: Publish?"
    assert re.fullmatch(r"   Run aaaa-1, asked at \d{4}-\d\d-\d\d \d\d:\d\d", lines[1])
    assert re.fullmatch(r"   Run bbbb-2 \(nightly\), asked at .*, 1h(30m|29m5\ds) left", lines[3])
    assert lines[5].endswith(", the countdown stands")
    [one] = json.loads(answer("nightly", "--step", "prime.c", "--json").output)
    assert (one["run_id"], one["path"], one["stands"], one["form"]["title"]) == ("bbbb-2", "prime.c", True, "Publish?")


@pytest.mark.parametrize("name", ["aaaa-1", "aaaa-", "a label", "aaaa", "aaaa.yml", "its name"])
def test_a_run_has_many_names(asks: Any, name: str) -> None:
    asks("bbbb-2").ask()
    run = asks("aaaa-1", label="a label", name="its name")
    run.ask()
    result = answer(name, "Publish")
    assert (result.exit_code, said(result)) == (0, "aaaa.yml (aaaa-1): prime.go has its answer: publish\n")
    assert run.taken == [("publish", "cof answer")]


def test_a_whole_id_counts_before_the_beginning_of_one(asks: Any) -> None:
    asks("aaaa-12").ask()
    run = asks("aaaa-1")
    run.ask()
    assert answer("aaaa-1", "stop").exit_code == 0
    assert run.taken == [("stop", "cof answer")]


@pytest.mark.parametrize("name", ["1", "2", "a", "a0f"])
def test_what_is_too_short_for_an_id_answers_nothing(asks: Any, name: str) -> None:
    runs = [asks("1234-1"), asks("a0f8-2", label="nightly")]
    for run in runs:
        run.ask()
    result = answer(name, "publish")
    assert result.exit_code == 1
    assert "Name the run by its label, its document, or at least 4 characters of its id" in said(result)
    assert "There is: 1234.yml (1234-1), a0f8.yml (a0f8-2)" in said(result)
    assert ("a number of the list doesn't name a run" in said(result)) == name.isdecimal()
    assert [run.taken for run in runs] == [[], []]
    assert "a0f8.yml (a0f8-2): prime.go has its answer" in said(answer("a0f8-", "publish"))


@pytest.mark.parametrize("about", [{"label": "cafe"}, {"name": "cafe"}, {"document": "/work/cafe.yml"}, {"label": "1"}])
def test_a_name_that_fits_goes_before_the_beginning_of_an_id(asks: Any, about: dict[str, str]) -> None:
    other, meant = asks("cafe-1", document="/work/pay.yml"), asks("bbbb-2", **about)
    other.ask()
    meant.ask()
    assert answer("1" if about == {"label": "1"} else "cafe", "stop").exit_code == 0
    assert (other.taken, meant.taken) == ([], [("stop", "cof answer")])


def test_a_name_of_several_runs_answers_none_of_them(asks: Any) -> None:
    runs = [asks("cafe-1", label="release", document="/work/pay.yml"), asks("cafe-2", document="/work/release.yml")]
    for run in runs:
        run.ask()
    for name in ("release", "cafe"):
        result = answer(name, "publish")
        assert result.exit_code == 1
        assert "pay.yml (cafe-1) prime.go; release.yml (cafe-2) prime.go" in said(result)
    assert [run.taken for run in runs] == [[], []]
    assert "--forget needs the id of one run: pay.yml (cafe-1), release.yml (cafe-2)" in said(answer("release", "--forget"))


def test_an_answer_that_does_not_fit_is_not_sent(asks: Any) -> None:
    run = asks("aaaa-1")
    question = run.ask(looks=False)
    for given, why in (("maybe", "'maybe' isn't one of the options"), ("", "needs an answer")):
        result = answer("aaaa-1", given)
        assert result.exit_code == 1
        assert f"the answer can't be taken: {why}" in said(result)
    assert "has no fields" in said(answer("aaaa-1", "--set", "value=stop"))
    assert not (question.folder / "answer.json").exists()


def test_the_fields_of_a_form(asks: Any, tmp_path: Path) -> None:
    run = asks("aaaa-1")
    run.ask(fields=FORM)
    assert "must be a JSON object with a value for each field (what, file)" in said(answer("aaaa-1", "publish"))
    assert "Did you mean 'what'?" in said(answer("aaaa-1", "--set", "wat=publish"))
    assert "--set takes NAME=VALUE" in said(answer("aaaa-1", "--set", "what"))
    assert "not both" in said(answer("aaaa-1", "{}", "--set", "what=stop"))
    # From the folder of the run, not from this one.
    assert "there is no file 'notes.md'" in said(answer("aaaa-1", "--set", "file=notes.md"))
    (tmp_path / "work" / "notes.md").touch()
    result = answer("aaaa-1", "--set", "what=publish", "--set", "file=notes.md")
    assert said(result) == "aaaa.yml (aaaa-1): prime.go has its answer: what: publish; file: notes.md\n"
    assert run.taken == [({"what": "publish", "file": "notes.md"}, "cof answer")]
    run.ask(fields=FORM)
    assert json.loads(answer("aaaa-1", '{"what": "stop"}', "--json").output) == {
        "ok": True, "outcome": "taken", "run_id": "aaaa-1", "document": "aaaa.yml", "path": "prime.go",
    }  # fmt: skip


def test_several_questions_need_the_step(asks: Any) -> None:
    run = asks("aaaa-1")
    run.ask("prime.all.iter_0.a")
    run.ask("prime.all.iter_0.b")
    each = "aaaa.yml (aaaa-1) prime.all.iter_0.a; aaaa.yml (aaaa-1) prime.all.iter_0.b"
    assert each in said(answer("aaaa-1", "stop"))
    assert "no step 'prime.c'" in said(answer("aaaa-1", "stop", "--step", "prime.c"))
    assert answer("aaaa-1", "stop", "--step", "prime.all.b").exit_code == 0
    assert run.taken == [("stop", "cof answer")]
    assert answer("aaaa-1", "publish").exit_code == 0


def test_questions_at_one_path_have_numbers(asks: Any) -> None:
    run = asks("aaaa-1")
    run.ask("prime.first")
    run.ask("prime.both.ok", question="Pay Ann?")
    run.ask("prime.both.ok", question="Pay Bob?")
    listed = said(answer())
    assert "1. doc.yml asks at prime.first: Publish?" in listed
    assert "2. doc.yml asks at prime.both.ok#2: Pay Ann?" in listed
    assert "3. doc.yml asks at prime.both.ok#3: Pay Bob?" in listed
    result = answer("aaaa-1", "yes", "--step", "prime.both.ok")
    assert result.exit_code == 1
    assert 'prime.both.ok#2 "Pay Ann?"; aaaa.yml (aaaa-1) prime.both.ok#3 "Pay Bob?"' in said(result)
    assert "no step 'prime.both.ok#1'" in said(answer("aaaa-1", "yes", "--step", "prime.both.ok#1"))
    result = answer("aaaa-1", "bob", "--step", "prime.both.ok#3")
    assert said(result) == "aaaa.yml (aaaa-1): prime.both.ok#3 has its answer: bob\n"
    # The other one keeps its number.
    assert answer("aaaa-1", "ann", "--step", "prime.both.ok#2").exit_code == 0
    assert [value for value, _source in run.taken] == ["bob", "ann"]


def test_somebody_else_was_faster(asks: Any) -> None:
    question = asks("aaaa-1").ask(looks=False)
    assert question.send("stop", source="osi")
    result = answer("aaaa-1", "publish", "--json")
    assert result.exit_code == 1
    assert json.loads(result.output)["outcome"] == "another"
    assert "from somebody else" in said(answer("aaaa-1", "publish"))


@pytest.mark.skipif(os.name != "posix" or os.geteuid() == 0, reason="needs the modes of files")
@pytest.mark.parametrize("as_json", [False, True])
def test_a_folder_that_cannot_be_used_is_an_error_in_one_sentence(asks: Any, questions: Path, as_json: bool) -> None:
    question = asks("aaaa-1").ask(looks=False)

    def error_of(*arguments: str) -> str:
        result = answer(*arguments, *(["--json"] if as_json else []))
        assert (result.exit_code, type(result.exception)) == (1, SystemExit)
        return str(json.loads(result.output)["error"]) if as_json else said(result).removeprefix("Error: ").strip()

    for folder, mode, arguments in ((question.folder, 0o500, ("aaaa-1", "stop")), (questions.parent, 0o000, ())):
        before = folder.stat().st_mode
        folder.chmod(mode)
        try:
            used = questions if folder == questions.parent else folder
            assert error_of(*arguments) == f"The folder for questions can't be used: Permission denied: {used}"
        finally:
            folder.chmod(before)


def test_an_answer_that_begins_with_a_dash(asks: Any) -> None:
    run = asks("aaaa-1")
    run.ask(question="How many?", type="integer")
    assert answer("aaaa-1", "-5").exit_code == 2
    assert answer("aaaa-1", "--", "-5").exit_code == 0
    assert run.taken == [(-5, "cof answer")]
    assert "goes behind --" in said(answer("--help"))


def test_ctrl_c_right_after_a_line_lets_the_countdown_go_on(asks: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    question = asks("aaaa-1").ask(looks=False)
    question.write_clock(5_400_000, stands=False)

    class TypesALine(Terminal):
        def turn(self, asked: Any) -> Typed:
            return Typed()

    def interrupted(*args: Any, **kwargs: Any) -> None:
        hold(*args, **kwargs)
        assert (question.folder / "hold.json").exists()
        raise KeyboardInterrupt

    monkeypatch.setattr("circuitry.ask.terminal.own_terminal", lambda: TypesALine(None, lambda text: None))  # type: ignore[arg-type]
    monkeypatch.setattr("circuitry.ask.folder.hold", interrupted)
    [run] = waiting_runs()
    with pytest.raises(KeyboardInterrupt):
        _ask([(run, run.questions[0])])
    assert not (question.folder / "hold.json").exists()


def test_ctrl_c_ends_no_line_of_the_form_and_a_second_one_not_the_last_words() -> None:
    before = _end_with_cleanup()
    done = []
    try:
        with pytest.raises(KeyboardInterrupt), deferred_signal_region():
            signal.raise_signal(signal.SIGINT)
            done.append("the form is written")
        signal.raise_signal(signal.SIGINT)
        done.append("the last line is written")
        with pytest.raises(KeyboardInterrupt):
            signal.raise_signal(signal.SIGINT)
    finally:
        for signum, handler in before.items():
            signal.signal(signum, handler)
    assert done == ["the form is written", "the last line is written"]


@pytest.mark.parametrize(
    ("happens", "told"),
    [
        ("answered", "aaaa.yml (aaaa-1): prime.go has an answer from somebody else already."),
        ("ended", "aaaa.yml (aaaa-1) has ended, and hasn't taken the answer."),
    ],
    ids=["answered", "ended"],
)
def test_a_form_that_is_shown_when_its_question_goes(
    asks: Any, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], happens: str, told: str
) -> None:
    run = asks("aaaa-1")
    question = run.ask(fields=FORM)

    class NobodyTypes(Terminal):
        turns = 0

        def turn(self, asked: Any) -> None:
            self.turns += 1
            if self.turns > 1:
                assert self.turns < 200, "cof answer still shows a question that has gone"
            elif happens == "answered":
                assert question.send({"what": "publish"}, source="osi")
            else:
                run.close()

    monkeypatch.setattr("circuitry.ask.terminal.own_terminal", lambda: NobodyTypes(None, lambda text: None))  # type: ignore[arg-type]
    [found] = waiting_runs()
    with pytest.raises(typer.Exit) as ended:
        _ask([(found, found.questions[0])])
    assert ended.value.exit_code == 1
    assert re.sub(r"\x1b\[[0-9;]*m", "", capsys.readouterr().err) == f"{told}\n"


@pytest.mark.parametrize(
    ("params", "counts"),
    [
        ({"question": "Pay?", "options": ["pay", "stop"], "default": "pay"}, '"pay" counts'),
        ({"question": "Pay?", "options": ["pay", "stop"]}, "this step fails"),
        ({"question": "Why?", "required": False}, "it goes on without an answer"),
        ({"fields": FORM}, "the defaults count"),
    ],
    ids=["a default", "none", "no answer needed", "a form"],
)
def test_what_is_said_of_a_question_that_is_left_open(asks: Any, params: dict[str, Any], counts: str) -> None:
    question = asks("aaaa-1").ask(looks=False, **params)

    def waits_on(*, was_held: bool = False) -> str:
        [run] = waiting_runs()
        return _waits_on(run, run.questions[0], was_held=was_held)

    assert waits_on() == "aaaa.yml (aaaa-1) still waits."
    question.write_clock(7_200_000, stands=True)
    assert waits_on() == "aaaa.yml (aaaa-1) still waits. Its countdown stands still while somebody types."
    # The run hasn't noticed yet that nobody types here any more.
    assert waits_on(was_held=True) == f"aaaa.yml (aaaa-1) still waits: {counts} in 2h."
    question.send("stop", source="osi")
    assert waits_on() == "aaaa.yml (aaaa-1) has an answer already."


@pytest.mark.parametrize("name", ["question.json", "../run.json"])
def test_a_question_of_a_newer_version_is_left_alone(asks: Any, name: str) -> None:
    question = asks("aaaa-1").ask(looks=False)
    file = question.folder / name
    file.write_text(json.dumps({**json.loads(file.read_text()), "v": 2}))
    assert "newer version of Circuitry" in said(answer("aaaa-1", "publish"))
    assert not (question.folder / "answer.json").exists()


def test_a_step_of_a_run_answers_nothing(asks: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    run = asks("aaaa-1")
    run.ask()
    monkeypatch.setenv("CIRCUITRY_RUN_ID", "another-run")
    result = answer("aaaa-1", "publish")
    assert result.exit_code == 1
    assert "that is for a person" in said(result)
    time.sleep(0.05)
    assert run.taken == []
