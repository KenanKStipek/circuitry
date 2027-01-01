"""Questions that wait for a person, on both engines (#1052).

Each run is a program of its own, whose stdin has no lines. The test answers it as
``cof answer`` does, through the folder of its questions: so what electricity writes
is read by `cof`'s own code here, and the other way round. Every wait has a deadline.
"""

from __future__ import annotations

import json
import os
import signal
import time
from collections.abc import Callable, Iterator, Sequence
from pathlib import Path
from typing import Any

import pytest

from circuitry.ask.folder import (
    Outcome,
    WaitingQuestion,
    WaitingRun,
    all_runs,
    send,
    waiting_runs,
)

from .normalize import normalize
from .test_ask_parity import (
    ENGINES,
    GO,
    WITH_DEFAULT,
    Engines,
    Files,
    X,
    assert_same,
    document,
    electricity_binary,  # noqa: F401  (the fixture)
    planned,
    shell,
)
from .test_ask_stdin_parity import AGAIN, events_of, node_at, wait_until

pytestmark = pytest.mark.skipif(os.name == "nt", reason="it stops its runs with the signals of a Unix")


class Asking:
    """A run that waits for a person."""

    def __init__(self, engines: Engines, engine: str, *options: str) -> None:
        self.engine = engine
        self.engines = engines
        self.process = engines.begun(engine, "--live-state", "live.json", *options)

    def waiting(self, count: int = 1) -> tuple[WaitingRun, list[WaitingQuestion]]:
        found: list[WaitingRun] = []

        def is_there() -> bool:
            found[:] = [run for run in waiting_runs() if len(run.questions) == count]
            return bool(found)

        wait_until(is_there, self.process, f"{self.engine} asked {count}")
        return found[0], found[0].questions

    def answer(self, given: Any, *, number: int = 0, of: int = 1) -> Outcome:
        run, questions = self.waiting(of)
        return send(run, questions[number], given, source="cof answer", wait_s=30)

    def live(self) -> dict[str, Any]:
        file = self.engines.folder / "live.json"
        return dict(json.loads(file.read_text(encoding="utf-8"))) if file.exists() else {}

    def ends(self) -> dict[str, Any]:
        return self.engines.ended(self.process)


Start = Callable[..., Iterator[Asking]]


@pytest.fixture
def questions(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    # Where a run finds it whose HOME is the one of `Engines`.
    folder = tmp_path / "home" / ".local" / "state" / "circuitry" / "questions"
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(folder))
    return folder


@pytest.fixture
def start(tmp_path: Path, electricity_binary: Path, questions: Path) -> Iterator[Start]:  # noqa: F811
    """One run after the other, of both engines, that ends with the test."""
    started: list[Asking] = []

    def runs(files: Files, *options: str, leaves: Sequence[str] = ()) -> Iterator[Asking]:
        engines = Engines(tmp_path, electricity_binary, files)
        for engine in ENGINES:
            started.append(Asking(engines, engine, *options))
            yield started[-1]
            assert started[-1].process.poll() is not None
            assert sorted(path.name for path in questions.iterdir()) == list(leaves), engine

    yield runs
    for each in started:
        each.process.kill()


def test_a_question_waits_until_its_answer_is_valid(start: Start) -> None:
    told, shown = [], []
    for asking in start({"doc.yml": document(GO, X, name="Notes")}, "--label", "a label"):
        run, [question] = asking.waiting()
        wait_until(
            lambda: "question" in json.dumps(asking.live().get("prime", {})),  # noqa: B023
            asking.process,
            "the live state shows it",
        )
        meta = node_at({"state": asking.live()}, "go")["meta"]
        assert meta["question"] == {key: question.data[key] for key in ("id", "asked_at")}
        assert events_of(asking.engines, "ask") == ["prime.go"]
        assert asking.answer("maybe").errors == (
            "'maybe' isn't one of the options ('publish', 'stop').",
        ), asking.engine
        assert asking.answer("Publish").kind == "taken"
        assert run.data["pid"] == asking.process.pid
        shown.append((run.data, question.data))
        told.append(asking.ends())
    assert_same(*told)
    assert node_at(told[0], "go")["value"] == "publish"
    assert node_at(told[0], "go")["meta"]["question"]["from"] == "cof answer"
    (cof, asked), (electricity, asked_too) = shown
    assert list(cof) == list(electricity)
    # It began with nothing that is older than itself, and this is its first try.
    began = ("done_since", "try_since")
    assert all(run[key] == run["started_at"] for run in (cof, electricity) for key in began)
    other = {"run_id", "pid", "started_at", "engine", "arguments", *began}
    same = [{key: it for key, it in run.items() if key not in other} for run in (cof, electricity)]
    assert same[0] == same[1]
    assert (cof["engine"], electricity["engine"]) == ("cof", "electricity")
    for run in (cof, electricity):
        assert run["arguments"]["orchestration"] == "doc.yml"
        assert run["arguments"]["events"] == "events.jsonl"
    assert json.dumps(normalize(asked)) == json.dumps(normalize(asked_too))


def test_only_the_time_in_which_nothing_works_is_paused(start: Start) -> None:
    works = shell("works", "sleep", "1.5")
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [GO, works]}
    told = []
    for asking in start({"doc.yml": document(tree, runtime={"max_concurrency": 1})}):
        asking.waiting()
        wait_until(
            lambda: "prime.both.works" in events_of(asking.engines, "end"),  # noqa: B023
            asking.process,
            "the other branch ended",
        )
        time.sleep(1)
        assert asking.answer("stop").kind == "taken"
        told.append(asking.ends())
        paused = told[-1]["state"]["runtime"]["last_run"]["totals"]["paused_s"]
        waited = node_at(told[-1], "both.go")["meta"]["question"]["waited_ms"] / 1000
        assert waited > 2.4, asking.engine
        assert 0.9 < paused < waited - 1, asking.engine
    assert_same(*told)


def test_the_limit_on_the_time_stands_still_while_a_question_waits(start: Start) -> None:
    told = []
    for asking in start({"doc.yml": document(GO, X, runtime={"limits": {"time": "4s"}})}):
        asking.waiting()
        time.sleep(5)
        assert asking.answer("stop").kind == "taken"
        told.append(asking.ends())
        assert told[-1]["code"] == 0, asking.engine
    assert_same(*told)


def test_the_limit_on_the_time_goes_on_after_the_answer(start: Start) -> None:
    """In the middle of a step, which has to be ended then."""
    told = []
    for asking in start({"doc.yml": document(GO, shell("works", "sleep", "60"), runtime={"limits": {"time": "3s"}})}):
        asking.waiting()
        time.sleep(3.5)
        assert asking.answer("stop").kind == "taken"
        answered = time.monotonic()
        told.append(asking.ends())
        assert time.monotonic() - answered < 20, asking.engine
        assert events_of(asking.engines, "start")[-1] == "prime.works", asking.engine
    assert_same(*told)
    assert told[0]["code"] == 124


@pytest.mark.parametrize("limits", [{"time": "3s"}, {"tokens": 10}], ids=["time", "tokens"])
def test_a_limit_that_another_branch_reaches_ends_the_wait(start: Start, limits: dict[str, Any]) -> None:
    says = {"type": "prompt", "name": "says", "template": "Hello"}
    after = shell("after", "sleep", "60")
    works = {"type": "dynamic", "name": "works", "effects": [shell("a", "sleep", "1"), says, after]}
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [GO, works]}
    replies = {"runtime": {"adapters": {"scripted": {"replies_file": "replies.yml"}}}}
    files: Files = {
        "doc.yml": document(tree, X, adapter="scripted", model="m", runtime={"limits": limits}),
        "replies.yml": {"prime.both.works.says": [{"text": "Hi", "tokens_sent": 5, "tokens_received": 6}]},
        "config.json": replies,
    }
    told = []
    for asking in start(files):
        asking.waiting()
        told.append(asking.ends())
        assert json.loads(told[-1]["events"].splitlines()[-1])["limit"] in limits, asking.engine
        assert '"asked_at"' not in json.dumps(told[-1]["state"]["prime"]), asking.engine
        assert ("prime.both.works.after" in events_of(asking.engines, "start")) is ("time" in limits), asking.engine
        # The moment between the end of the branch and that of the wait, if it is long enough.
        told[-1]["state"]["runtime"]["last_run"]["totals"].pop("paused_s", None)
    assert_same(*told)
    assert told[0]["code"] == 124


def test_questions_at_the_same_time_each_get_their_answer(start: Start) -> None:
    steps = [{**GO, "name": f"go{number}"} for number in range(5)]
    tree = {"type": "dynamic", "name": "all", "flow": "tree", "effects": steps}
    for asking in start({"doc.yml": document(tree)}):
        run, asked = asking.waiting(5)
        for question in reversed(asked):
            answer = "publish" if question.data["path"].endswith("3") else "stop"
            assert send(run, question, answer, source="osi", wait_s=30).kind == "taken"
        told = asking.ends()
        values = [node_at(told, f"all.go{number}")["value"] for number in range(5)]
        assert values == ["stop", "stop", "stop", "publish", "stop"], asking.engine


def test_a_question_of_a_plan_says_that_a_model_wrote_it(start: Start) -> None:
    told = []
    for asking in start(planned(own=[GO], allow_tools=["ask"])):
        for is_by_model in (False, True):
            _run, [question] = asking.waiting()
            assert question.data["by_model"] is is_by_model, asking.engine
            assert asking.answer("stop").kind == "taken"
        told.append(asking.ends())
    assert_same(*told)


@pytest.mark.parametrize("in_a_branch", [False, True])
def test_an_interrupt_ends_the_wait(start: Start, in_a_branch: bool) -> None:
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [GO, AGAIN]}
    told = []
    for asking in start({"doc.yml": document(tree if in_a_branch else GO, X)}):
        asking.waiting(1 + in_a_branch)
        # Else `paused_s` can be 0, and isn't there.
        time.sleep(0.1)
        asking.process.send_signal(signal.SIGINT)
        told.append(asking.ends())
    assert_same(*told)
    assert told[0]["code"] == 130
    assert "question" not in json.dumps(told[0]["state"]["prime"]).replace('{"question": "Publish', "")


def test_a_hangup_leaves_a_question_open_that_no_terminal_shows(start: Start) -> None:
    told = []
    for asking in start({"doc.yml": document(GO, X)}):
        asking.waiting()
        asking.process.send_signal(signal.SIGHUP)
        time.sleep(0.5)
        assert asking.answer("stop").kind == "taken"
        told.append(asking.ends())
    assert_same(*told)
    assert told[0]["code"] == 0


def test_a_run_with_a_limit_outlives_a_hangup_and_ends_at_its_limit(start: Start) -> None:
    told = []
    for asking in start({"doc.yml": document(GO, shell("works", "sleep", "60"), runtime={"limits": {"time": "3s"}})}):
        asking.waiting()
        asking.process.send_signal(signal.SIGHUP)
        time.sleep(0.5)
        assert asking.answer("stop").kind == "taken", asking.engine
        wait_until(lambda: "prime.works" in events_of(asking.engines, "start"), asking.process, "it works")  # noqa: B023
        # It tells of itself once more.
        asking.process.send_signal(signal.SIGHUP)
        told.append(asking.ends())
        assert json.loads(told[-1]["events"].splitlines()[-1])["limit"] == "time", asking.engine
    assert_same(*told)
    assert told[0]["code"] == 124


def test_a_stop_while_a_finally_waits_for_a_person(start: Start) -> None:
    told = []
    for asking in start({"doc.yml": document(X, **{"finally": [WITH_DEFAULT]})}):
        asking.waiting()
        time.sleep(0.1)
        asking.process.send_signal(signal.SIGINT)
        told.append(asking.ends())
    assert_same(*told)
    assert node_at(told[0], "go")["value"] == "stop"
    assert node_at(told[0], "go")["meta"]["question"]["from"] == "default"


def test_what_a_killed_run_leaves_stays_only_if_another_one_can_go_on(start: Start) -> None:
    for asking in start({"doc.yml": document(GO)}):
        run, _ = asking.waiting()
        asking.process.kill()
        asking.process.wait(30)
        assert waiting_runs() == []
        assert [each.folder for each in all_runs()] == [run.folder], asking.engine
        (run.folder / "state.json").unlink()
        assert all_runs() == []
        assert not run.folder.exists(), asking.engine


@pytest.mark.parametrize("encoding", ["utf-8-sig", "utf-16"])
def test_an_answer_that_was_written_by_hand_is_utf_8(start: Start, encoding: str) -> None:
    for asking in start({"doc.yml": document(GO)}):
        _run, [question] = asking.waiting()
        text = json.dumps({"v": 1, "answer": "stop", "from": "my editor", "at": ""})
        by_hand = question.folder / "by-hand"
        by_hand.write_bytes(text.encode(encoding))
        # Else it could be one that somebody is still writing.
        os.utime(by_hand, (time.time() - 60,) * 2)
        by_hand.rename(question.folder / "answer.json")
        refused = question.folder / "refused.json"
        wait_until(refused.exists, asking.process, f"{asking.engine} refused it")
        assert json.loads(refused.read_text())["errors"] == ["it isn't JSON"]
        assert asking.answer("stop").kind == "taken"
        assert asking.ends()["code"] == 0


def test_a_run_removes_nothing_of_others(start: Start, questions: Path) -> None:
    (questions / "thesis" / "chapters").mkdir(parents=True)
    questions.chmod(0o700)
    theirs = questions / "thesis" / "run.json", questions / "thesis" / "chapters" / "1.md"
    newer = questions / "newer" / "run.json"
    newer.parent.mkdir()
    for file in (*theirs, newer):
        file.write_text('{"scripts": "mine"}')
    newer.write_text('{"v": 2, "run_id": "newer"}')
    for asking in start({"doc.yml": document(GO)}, leaves=["newer", "thesis"]):
        assert asking.answer("stop").kind == "taken"
        assert asking.ends()["code"] == 0
        assert all(file.exists() for file in (*theirs, newer)), asking.engine


def test_a_folder_that_others_can_open_fails_the_step(start: Start, questions: Path) -> None:
    questions.mkdir(parents=True)
    questions.chmod(0o755)
    told = [asking.ends() for asking in start({"doc.yml": document(GO)})]
    assert_same(*told)
    assert told[0]["said"]["error"] == (
        "prime.go: The folder for questions can't be used: Other users can open "
        f"{questions}. Run: chmod 700 '{questions}'"
    )


def test_every_program_knows_the_run_that_started_it(tmp_path: Path, electricity_binary: Path) -> None:  # noqa: F811
    writes = {"command": "sh", "args": ["-c", "echo $CIRCUITRY_RUN_ID"], "allowed_commands": ["sh"]}
    serves = {
        "name": "s", "action": "start", "command": ["sh", "-c", "echo $CIRCUITRY_RUN_ID > served; sleep 60"],
        "allowed_commands": ["sh"], "log": "log",
        # A step can't pass for a person.
        "env": {"CIRCUITRY_RUN_ID": "mine"},
    }  # fmt: skip
    steps = [
        {"type": "tool", "name": "one", "provider": "shell", "params": writes},
        {"type": "tool", "name": "serves", "provider": "service", "params": serves},
        {"type": "tool", "name": "waits", "provider": "shell", "params": {**writes, "args": ["-c", "until [ -s served ]; do sleep 0.05; done; cat served"]}},
        {"type": "tool", "name": "ends", "provider": "service", "params": {"name": "s", "action": "stop"}},
    ]
    config = {"runtime": {"plugins": {"service": {"state_dir": "services", "allowed_commands": ["sh"]}}}}
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(*steps), "config.json": config})
    for engine in ENGINES:
        (tmp_path / "served").unlink(missing_ok=True)
        told = engines.told(engine)
        assert told["code"] == 0, told["said"]
        run_id = told["state"]["runtime"]["last_run"]["run_id"]
        for name in ("one", "waits"):
            assert str(node_at(told, name)["value"]).strip() == run_id, (engine, name)
