"""A run that waits for a person's answer (``ask/waiting.py``)."""

from __future__ import annotations

import json
import os
import shutil
import signal
import threading
import time
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.ask import folder as folder_module
from circuitry.ask.folder import (
    QuestionsOfRun,
    WaitingQuestion,
    WaitingRun,
    hold,
    let_go,
    send,
    waiting_runs,
)
from circuitry.ask.form import read_form
from circuitry.ask.kept_state import KeptState
from circuitry.ask.terminal import Terminal
from circuitry.ask.waiting import (
    FOLDER_REMOVED,
    Countdown,
    PausedTime,
    People,
    Question,
)
from circuitry.cli.interrupts import sigterm_as_interrupt
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.cancellation import get_token, process_token

SECONDS = 20
GO = {
    "type": "tool",
    "name": "go",
    "provider": "ask",
    "params": {"question": "Publish this?", "options": ["publish", "stop"]},
}


def _with(**params: Any) -> dict[str, Any]:
    return {**GO, "params": {**GO["params"], **params}}  # type: ignore[dict-item]


@pytest.fixture(autouse=True)
def questions(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(tmp_path / "questions"))
    return tmp_path / "questions"


class Started:
    def __init__(self, tmp_path: Path, document: dict[str, Any]) -> None:
        file = tmp_path / "doc.yml"
        file.write_text(yaml.safe_dump(document))
        self._events, self._live = tmp_path / "events.jsonl", tmp_path / "live.json"
        self._pool = ThreadPoolExecutor(1)
        self._run = self._pool.submit(
            run,
            RunRequest(
                orchestration_path=file, state_path=None, out_path=None, dry_run=False,
                validate_only=False, no_ask=False, events_path=self._events, live_state_path=self._live,
            ),
        )  # fmt: skip

    def waiting(self, count: int = 1) -> tuple[WaitingRun, list[WaitingQuestion]]:
        deadline = time.monotonic() + SECONDS
        while time.monotonic() < deadline:
            if self._run.done():
                raise AssertionError(f"the run asked nobody: {self._run.result().error}")
            runs = waiting_runs()
            if runs and len(runs[0].questions) >= count:
                return runs[0], runs[0].questions
            time.sleep(0.01)
        raise AssertionError(f"{count} questions never came")

    def answer(self, given: Any) -> str:
        found, (question, *_) = self.waiting()
        return send(found, question, given, source="cof answer").kind

    def events(self, *kinds: str) -> list[dict[str, Any]]:
        lines = [json.loads(line) for line in self._events.read_text().splitlines()]
        return [line for line in lines if line["ev"] in kinds]

    def live(self) -> dict[str, Any]:
        found: dict[str, Any] = json.loads(self._live.read_text())
        return found

    def ends(self) -> RunResult:
        return self._run.result(SECONDS)

    def close(self) -> None:
        get_token().request()
        self._pool.shutdown()
        get_token().reset()


@pytest.fixture
def starts(tmp_path: Path) -> Iterator[Any]:
    started: list[Started] = []

    def start(*steps: Any, **document: Any) -> Started:
        started.append(Started(tmp_path, {**document, "effects": list(steps)}))
        return started[-1]

    yield start
    for each in started:
        each.close()


@pytest.fixture(autouse=True)
def no_lines(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("circuitry.cli.runtime_shim.stdin_lines", lambda: None)


def test_a_run_waits_and_goes_on_with_the_answer(
    starts: Any, questions: Path, capfd: pytest.CaptureFixture[str]
) -> None:
    going = starts(GO)
    found, [question] = going.waiting()
    assert found.data["document"].endswith("doc.yml")
    assert (question.data["path"], question.data["document"]) == ("prime.go", "doc.yml")
    assert question.data["by_model"] is False
    assert question.data["form"]["title"] == "Publish this?"
    deadline = time.monotonic() + 5
    while "question" not in going.live().get("prime", {}).get("go", {}).get("meta", {}):
        assert time.monotonic() < deadline, "the live state never showed the question"
        time.sleep(0.05)
    assert going.live()["prime"]["go"]["meta"]["question"] == {
        "id": question.data["id"], "asked_at": question.data["asked_at"],
    }  # fmt: skip
    assert send(found, question, "maybe", source="osi").kind == "refused"
    assert send(found, question, "Publish", source="osi").kind == "taken"
    result = going.ends()
    assert (result.error, result.state["prime"]["go"]["value"]) == (None, "publish")
    record = result.state["prime"]["go"]["meta"]["question"]
    assert list(record) == ["id", "asked_at", "answered_at", "from", "waited_ms"]
    assert record["from"] == "osi" and record["waited_ms"] > 0
    ask, answer, end = [
        line for line in going.events("ask", "answer", "end") if line["path"] == "prime.go"
    ]
    assert list(ask) == ["v", "seq", "ts", "ev", "id", "path"]
    assert ask["id"] == answer["id"] == end["id"] is not None
    assert (answer["from"], answer["waited_ms"]) == ("osi", record["waited_ms"])
    assert end["waited_ms"] == record["waited_ms"]
    assert list(questions.iterdir()) == []
    said = capfd.readouterr().err
    assert "prime.go waits for an answer: Publish this?" in said
    assert f"cof answer {found.data['run_id'][:8]}" in said


def test_only_the_time_in_which_nothing_worked_is_paused(starts: Any) -> None:
    works = {"type": "tool", "name": "works", "provider": "shell", "params": {"command": "sleep", "args": ["1.5"], "allowed_commands": ["sleep"]}}
    going = starts(
        {"type": "dynamic", "name": "both", "flow": "tree", "effects": [GO, works]},
        runtime={"max_concurrency": 1},
    )
    going.waiting()
    deadline = time.monotonic() + SECONDS
    while not [line for line in going.events("end") if line["path"] == "prime.both.works"]:
        assert time.monotonic() < deadline, "the other branch never ended"
        time.sleep(0.01)
    time.sleep(1)
    assert going.answer("stop") == "taken"
    result = going.ends()
    assert result.error is None
    waited = result.state["prime"]["both"]["go"]["meta"]["question"]["waited_ms"] / 1000
    paused = result.state["runtime"]["last_run"]["totals"]["paused_s"]
    assert waited > 2.4
    assert 0.9 < paused < waited - 1


def test_questions_at_the_same_time_each_get_their_answer(starts: Any, questions: Path) -> None:
    steps = [{**GO, "name": f"go{number}"} for number in range(5)]
    going = starts({"type": "dynamic", "name": "all", "flow": "tree", "effects": steps})
    found, asked = going.waiting(5)
    for question in asked:
        answer = "publish" if question.data["path"].endswith("3") else "stop"
        assert send(found, question, answer, source="osi").kind == "taken"
    result = going.ends()
    values = [result.state["prime"]["all"][f"go{number}"]["value"] for number in range(5)]
    assert values == ["stop", "stop", "stop", "publish", "stop"]
    assert list(questions.iterdir()) == []


def test_a_stop_ends_the_wait_and_removes_the_question(starts: Any, questions: Path) -> None:
    going = starts(GO)
    going.waiting()
    get_token().request()
    result = going.ends()
    assert not result.ok
    assert "question" not in result.state["prime"]["go"]["meta"]
    assert list(questions.iterdir()) == []


def test_the_defaults_count_when_the_countdown_is_over(starts: Any) -> None:
    going = starts(_with(default="stop", countdown="1s"))
    result = going.ends()
    assert (result.error, result.state["prime"]["go"]["value"]) == (None, "stop")
    record = result.state["prime"]["go"]["meta"]["question"]
    assert record["from"] == "countdown" and 1000 <= record["waited_ms"] < 5000
    assert going.events("ask")[0]["countdown_ms"] == 1000


def test_a_countdown_without_a_default_fails_the_step(starts: Any, questions: Path) -> None:
    result = starts(_with(countdown="1s")).ends()
    assert "the countdown is over, and the defaults are no answer: needs an answer" in result.error
    assert "question" not in result.state["prime"]["go"]["meta"]
    assert list(questions.iterdir()) == []


def test_the_countdown_stands_while_somebody_types(starts: Any) -> None:
    going = starts(_with(default="stop", countdown="1s"))
    _found, [question] = going.waiting()
    hold(question, by="osi")
    time.sleep(1.5)
    remaining = question.remaining_ms()
    assert remaining is not None and remaining[0] > 0 and remaining[1]
    let_go(question)
    assert going.ends().state["prime"]["go"]["meta"]["question"]["from"] == "countdown"


def test_a_folder_that_somebody_removes_fails_the_step(starts: Any) -> None:
    going = starts(GO)
    _found, [question] = going.waiting()
    (question.folder / "question.json").unlink()
    assert "somebody has removed the folder of this question" in going.ends().error


def test_an_error_before_the_question_is_shown_is_the_one_that_is_told(questions: Path) -> None:
    def fails(record: dict[str, Any]) -> None:
        raise RuntimeError("the observer is broken")

    form = read_form(GO["params"], step="go").form
    assert form is not None
    screen: list[str] = []
    terminal = Terminal(None, screen.append)  # type: ignore[arg-type]
    people = People(QuestionsOfRun("1f0c", dict), document="doc.yml", paused=PausedTime(), terminal=terminal)
    with pytest.raises(RuntimeError, match="the observer is broken"):
        people.wait("prime.go", Question(form, on_open=fails))
    people.close()
    assert screen == []
    assert list(questions.iterdir()) == []


class _Ended(BaseException):
    """In place of the end of this process."""


@pytest.mark.skipif(os.name != "posix", reason="needs signals")
@pytest.mark.parametrize("on_main", [True, False], ids=["on the main thread", "in a branch"])
def test_whoever_sees_a_question_can_shut_the_computer_down(
    questions: Path, monkeypatch: pytest.MonkeyPatch, capfd: pytest.CaptureFixture[str], on_main: bool
) -> None:
    form = read_form(GO["params"], step="go").form
    assert form is not None
    kept = KeptState(lock=threading.RLock(), on_failure=lambda why: None)
    kept.on_write({"prime": {}})
    people = People(QuestionsOfRun("1f0c", dict, kept=kept), document="doc.yml", paused=PausedTime())
    put = folder_module.put

    def puts(folder: Path, name: str, data: Any) -> None:
        put(folder, name, data)
        if name == "question.json":
            # Nobody can be faster than this.
            os.kill(os.getpid(), signal.SIGTERM)
            time.sleep(0.2)

    def ends(code: int) -> None:
        raise _Ended(code)

    monkeypatch.setattr(folder_module, "put", puts)
    monkeypatch.setattr(os, "_exit", ends)
    # What the branch says would be written just when the last words are read, and over them.
    monkeypatch.setattr("circuitry.ask.waiting.say", lambda text: None)
    # A question that nobody closes would stay open for the tests after this one.
    monkeypatch.setattr(process_token(), "_outliving", {})
    is_asked = threading.Event()

    def waits() -> None:
        # The signal can come before `submit` has returned.
        assert is_asked.wait(SECONDS)
        people.wait("prime.go", Question(form))

    with ThreadPoolExecutor(1) as pool, sigterm_as_interrupt():
        asked = None if on_main else pool.submit(waits)
        try:
            with pytest.raises(_Ended, match="143"):
                try:
                    if on_main:
                        people.wait("prime.go", Question(form))
                    is_asked.set()
                    # A signal that comes just before a sleep doesn't end it: only short ones.
                    until = time.monotonic() + SECONDS
                    while time.monotonic() < until:
                        time.sleep(0.02)
                except KeyboardInterrupt:
                    pytest.fail("the signal has stopped the run")
            assert not get_token().is_set()
            assert "doc.yml is paused, not running: prime.go still waits for an answer." in capfd.readouterr().err
        finally:
            # In one step: once its files are gone, the run puts another one there. Also if something
            # is wrong: the branch would wait for ever.
            gone = questions.rename(questions.with_name("gone"))
        shutil.rmtree(gone)
        if asked is not None:
            with pytest.raises(ValueError, match=FOLDER_REMOVED):
                asked.result(SECONDS)


def test_whoever_answers_at_once_was_waited_for(questions: Path) -> None:
    """A ``waited_ms`` of 0 says that nobody was."""
    form = read_form(GO["params"], step="go").form
    assert form is not None

    def at_once(record: dict[str, Any]) -> None:
        [run] = waiting_runs()
        send(run, run.questions[0], "stop", source="osi", wait_s=0)

    people = People(QuestionsOfRun("1f0c", dict), document="doc.yml", paused=PausedTime(), now=lambda: 0.0)
    waited = people.wait("prime.go", Question(form, on_open=at_once))
    people.close()
    assert waited is not None
    assert (waited.given, waited.waited_ms) == ("stop", 1)


def test_a_countdown_when_the_computer_sleeps() -> None:
    now = 100.0
    countdown = Countdown(60_000, now=lambda: now)
    assert countdown.has_to_be_written(stands=False, wall=0)
    now += 10
    countdown.tick(stands=False)
    assert countdown.remaining_ms == 50_000
    assert not countdown.has_to_be_written(stands=False, wall=10)
    # An hour asleep: only the time of day has gone on.
    assert countdown.has_to_be_written(stands=False, wall=3610)
    assert not countdown.has_to_be_written(stands=False, wall=3610)
    now += 100
    countdown.tick(stands=True)
    assert countdown.remaining_ms == 50_000
    assert countdown.has_to_be_written(stands=True, wall=3710)
    assert not countdown.has_to_be_written(stands=True, wall=9999)
    # It goes on: nothing is off yet, and a reader has to know.
    assert countdown.has_to_be_written(stands=False, wall=3710)


def test_a_countdown_is_written_now_and_then_for_whoever_goes_on_after_a_restart() -> None:
    now = 0.0
    countdown = Countdown(60_000, now=lambda: now)
    written = []
    for second in range(35):
        now = float(second)
        countdown.tick(stands=second > 23)
        if countdown.has_to_be_written(stands=second > 23, wall=now):
            written.append(second)
    # It stands from 24 on, and nothing about it changes then.
    assert written == [0, 11, 22, 24]


def test_what_runs_beside_a_question_is_no_pause() -> None:
    now = 0.0
    paused = PausedTime(now=lambda: now)
    for path in ("prime", "prime.go"):
        paused.on_start(path, {})
    with paused.asking("prime.go"):
        now += 1
        paused.on_start("prime.other", {})
        now += 10
        paused.on_start("prime.other.asks", {})
        with paused.asking("prime.other.asks"):
            now += 100
            # Also while it goes on.
            assert paused.seconds == 101
        now += 1000
    assert paused.seconds == 101


def test_the_time_that_is_paused_is_added_up_by_many_threads() -> None:
    paused = PausedTime()

    def works(number: int) -> None:
        for _ in range(200):
            paused.on_start(f"prime.a{number}", {})
            with paused.asking(f"prime.a{number}"):
                pass
            paused.on_complete(f"prime.a{number}", {})

    threads = [threading.Thread(target=works, args=(number,)) for number in range(8)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(SECONDS)
    assert (paused._running, paused._asking, paused._paused[1]) == ({}, {}, None)
