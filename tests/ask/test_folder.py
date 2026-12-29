"""The folder in which the questions of a run wait (``ask/folder.py``)."""

from __future__ import annotations

import errno
import json
import os
import signal
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from circuitry.ask import folder as folder_module
from circuitry.ask.folder import (
    VERSION,
    FolderError,
    OpenQuestion,
    QuestionsOfRun,
    hold,
    let_go,
    questions_dir,
    send,
    timestamp,
    waiting_runs,
)

needs_posix = pytest.mark.skipif(os.name != "posix", reason="needs the modes of files")


@pytest.fixture(autouse=True)
def questions(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(tmp_path / "state" / "questions"))
    return tmp_path / "state" / "questions"


def _run(run_id: str = "run-1", **about: object) -> QuestionsOfRun:
    return QuestionsOfRun(run_id, lambda: {"started_at": "2026-12-28T10:00:00+00:00", **about})


@pytest.fixture
def run() -> Iterator[QuestionsOfRun]:
    run = _run()
    yield run
    run.close()


def _answer_until_taken(question: OpenQuestion, *, wrong: object = None) -> list[object]:
    """What a run does: it takes the first answer that isn't *wrong*."""
    seen = []
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        sent = question.answer()
        if sent is None:
            time.sleep(0.005)
        elif sent.unread or sent.given == wrong:
            seen.append(sent.unread or sent.given)
            question.refuse(sent, [sent.unread or "that is wrong"])
        else:
            question.take()
            return [*seen, sent.given]
    raise AssertionError(f"no answer came, only {seen}")


def test_a_question_is_listed_and_answered(run: QuestionsOfRun, questions: Path) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    assert waiting.data["run_id"] == "run-1"
    assert waiting.data["pid"] == os.getpid()
    assert waiting.questions[0].data == {"v": VERSION, "id": "run-1/1", "path": "prime.go"}
    with ThreadPoolExecutor() as pool:
        taken = pool.submit(_answer_until_taken, question)
        outcome = send(waiting, waiting.questions[0], {"a": [1, "ü"]}, source="cof answer")
        assert outcome.kind == "taken"
        assert taken.result() == [{"a": [1, "ü"]}]
    assert waiting_runs() == []
    assert send(waiting, waiting.questions[0], 1, source="osi").kind == "another"
    run.close()
    assert list(questions.iterdir()) == []
    assert send(waiting, waiting.questions[0], 1, source="osi").kind == "gone"


def test_a_refused_answer_leaves_the_question_open(run: QuestionsOfRun) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    with ThreadPoolExecutor() as pool:
        taken = pool.submit(_answer_until_taken, question, wrong="no")
        refused = send(waiting, waiting.questions[0], "no", source="osi")
        assert (refused.kind, refused.errors) == ("refused", ("that is wrong",))
        assert waiting_runs() != []
        assert send(waiting, waiting.questions[0], "yes", source="osi").kind == "taken"
        assert taken.result() == ["no", "yes"]


def test_an_answer_counts_that_comes_while_a_refused_one_is_cleared_away(run: QuestionsOfRun) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    with ThreadPoolExecutor() as pool:
        first = pool.submit(send, waiting, waiting.questions[0], "no", source="osi")
        while (wrong := question.answer()) is None:
            time.sleep(0.005)
        # A run says first why it refuses an answer, and then clears it away: here in between.
        refused = {**wrong.as_file(), "errors": ["that is wrong"]}
        (question.folder / "refused.json").write_text(json.dumps(refused), encoding="utf-8")
        assert first.result().kind == "refused"
        second = pool.submit(send, waiting, waiting.questions[0], "yes", source="studio")
        time.sleep(0.2)
        assert not second.done()
        (question.folder / "answer.json").unlink()
        assert _answer_until_taken(question) == ["yes"]
        assert second.result().kind == "taken"


def test_an_answer_to_a_question_that_goes_at_this_moment_is_no_error(
    run: QuestionsOfRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()

    def put_first(*_: object) -> bool:
        # What macOS says of a new file in a folder that is renamed or removed just then.
        raise OSError(errno.EINVAL, "Invalid argument")

    monkeypatch.setattr(folder_module, "_put_first", put_first)
    with pytest.raises(FolderError, match="can't be used: Invalid argument"):
        send(waiting, waiting.questions[0], "yes", source="osi")
    question.take()
    assert send(waiting, waiting.questions[0], "yes", source="osi").kind == "another"


@pytest.mark.parametrize("has_hard_links", [True, False])
def test_of_many_answers_in_one_moment_one_counts(
    run: QuestionsOfRun, monkeypatch: pytest.MonkeyPatch, has_hard_links: bool
) -> None:
    if not has_hard_links:

        def link(*_: object) -> None:
            raise OSError(errno.ENOTSUP, "no hard links")

        monkeypatch.setattr(os, "link", link)
    with ThreadPoolExecutor(10) as pool:
        for turn in range(40):
            question = run.ask({"path": "prime.go"})
            [waiting] = waiting_runs()
            start = threading.Barrier(9)

            def answer(who: int, waiting=waiting, start=start) -> str:
                start.wait(10)
                return send(waiting, waiting.questions[0], who, source=f"program {who}").kind

            def countdown(question=question, start=start) -> str:
                start.wait(10)
                try:
                    return "taken" if question.send(8, source="countdown") else "another"
                except FileNotFoundError:
                    return "another"

            taken = pool.submit(_answer_until_taken, question)
            told = [pool.submit(answer, who) for who in range(8)] + [pool.submit(countdown)]
            kinds = [each.result() for each in told]
            [who] = taken.result()
            assert kinds.count("taken") == 1, (turn, kinds)
            assert kinds[who] == "taken", (turn, who, kinds)
            assert kinds.count("another") == 8, (turn, kinds)


def test_a_run_that_stops_says_so_to_an_answer_that_has_just_come(
    run: QuestionsOfRun, questions: Path
) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    with ThreadPoolExecutor() as pool:
        sending = pool.submit(send, waiting, waiting.questions[0], "yes", source="osi")
        while not (waiting.questions[0].folder / "answer.json").exists():
            time.sleep(0.001)
        question.close()
        run.close()
        outcome = sending.result()
    assert outcome.kind == "refused"
    assert outcome.errors == ("the run doesn't wait for this answer any more",)
    assert list(questions.iterdir()) == []


def test_a_question_that_was_closed_takes_no_answer(run: QuestionsOfRun, questions: Path) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    question.close()
    assert send(waiting, waiting.questions[0], "yes", source="osi").kind == "another"
    assert waiting_runs() == []


def _files(question: OpenQuestion, questions: Path) -> Path:
    return questions / question.id


@pytest.mark.parametrize(
    ("text", "why"),
    [
        ('{"v": 2, "answer": 1, "from": "osi", "at": ""}', "it is of version 2, and this run reads version 1"),
        ('{"answer": 1, "from": "osi", "at": ""}', "it is of version null, and this run reads version 1"),
        ('{"v": 1, "from": "osi", "at": ""}', "it has no 'answer'"),
        ('{"v": 1, "answer": 1}', "its 'from' has to say where it comes from"),
        ('{"v": 1, "answer": 1, "from": "a\\nb"}', "its 'from' has to say where it comes from"),
        ("[1]", "it isn't a JSON object"),
    ],
)
def test_what_is_no_answer_is_refused(
    run: QuestionsOfRun, questions: Path, text: str, why: str
) -> None:
    question = run.ask({"path": "prime.go"})
    place = _files(question, questions)
    (place / "answer.json").write_text(text)
    sent = question.answer()
    assert sent is not None and sent.unread == why
    question.refuse(sent, [why])
    assert json.loads((place / "refused.json").read_text())["errors"] == [why]
    assert question.answer() is None


def test_half_an_answer_isnt_read_until_it_is_whole(run: QuestionsOfRun, questions: Path) -> None:
    question = run.ask({"path": "prime.go"})
    file = _files(question, questions) / "answer.json"
    file.write_text('{"v": 1, "ans')
    assert question.answer() is None
    file.write_text('{"v": 1, "answer": 3, "from": "osi", "at": ""}')
    sent = question.answer()
    assert sent is not None and (sent.given, sent.unread) == (3, None)
    file.write_text('{"v": 1, "ans')
    os.utime(file, (time.time() - 60,) * 2)
    sent = question.answer()
    assert sent is not None and sent.unread == "it isn't JSON"


@needs_posix
def test_a_link_or_a_pipe_in_the_place_of_an_answer_isnt_followed(
    run: QuestionsOfRun, questions: Path, tmp_path: Path
) -> None:
    question = run.ask({"path": "prime.go"})
    place = _files(question, questions)
    (tmp_path / "elsewhere").write_text('{"v": 1, "answer": 3, "from": "osi", "at": ""}')
    (place / "answer.json").symlink_to(tmp_path / "elsewhere")
    sent = question.answer()
    assert sent is not None and sent.unread == "it is a link"
    question.refuse(sent, [])
    assert (tmp_path / "elsewhere").exists()
    os.mkfifo(place / "answer.json")
    sent = question.answer()
    assert sent is not None and sent.unread == "it isn't a file"


@needs_posix
def test_only_the_user_can_read_it(run: QuestionsOfRun, questions: Path) -> None:
    before = os.umask(0)
    try:
        question = run.ask({"path": "prime.go"})
        question.write_clock(1000, stands=False)
        question.send(1, source="terminal")
    finally:
        os.umask(before)
    for path in [questions, *questions.rglob("*")]:
        assert path.stat().st_mode & 0o077 == 0, path


@needs_posix
def test_a_folder_that_others_can_open_isnt_used(run: QuestionsOfRun, questions: Path) -> None:
    questions.mkdir(parents=True)
    questions.chmod(0o755)
    with pytest.raises(FolderError, match="Run: chmod 700 '"):
        run.ask({"path": "prime.go"})
    with pytest.raises(FolderError, match="Other users can open"):
        waiting_runs()
    assert list(questions.iterdir()) == []


@needs_posix
def test_a_folder_of_another_user_isnt_used(
    run: QuestionsOfRun, questions: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    questions.mkdir(parents=True, mode=0o700)
    monkeypatch.setattr(os, "geteuid", lambda: 12345)
    with pytest.raises(FolderError, match="belongs to another user"):
        run.ask({"path": "prime.go"})


def test_a_file_in_the_place_of_the_folder(run: QuestionsOfRun, questions: Path) -> None:
    questions.parent.mkdir(parents=True)
    questions.write_text("")
    with pytest.raises(FolderError, match="isn't a folder"):
        run.ask({"path": "prime.go"})


def test_a_full_disk_leaves_nothing_behind(
    run: QuestionsOfRun, questions: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    question = run.ask({"path": "prime.go"})
    before = sorted(questions.rglob("*"))
    [waiting] = waiting_runs()

    def full(*_: object) -> None:
        raise OSError(errno.ENOSPC, "No space left on device")

    with monkeypatch.context() as patched:
        patched.setattr(folder_module.json, "dumps", lambda _data: _Unwritable("x"))
        patched.setattr(_Unwritable, "encode", full)
        with pytest.raises(FolderError, match="No space left on device"):
            send(waiting, waiting.questions[0], 1, source="osi")
        with pytest.raises(FolderError, match="No space left on device"):
            run.ask({"path": "prime.again"})
    assert question.answer() is None
    assert sorted(questions.rglob("*.json")) == [
        path for path in before if path.suffix == ".json"
    ]


class _Unwritable(str):
    pass


def test_the_countdown_is_held_only_for_a_while(run: QuestionsOfRun, questions: Path) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    assert not question.is_held()
    hold(waiting.questions[0], by="osi")
    assert question.is_held()
    let_go(waiting.questions[0])
    assert not question.is_held()
    for until in (timedelta(seconds=-1), timedelta(hours=3)):
        at = timestamp(datetime.now(timezone.utc) + until)
        (_files(question, questions) / "hold.json").write_text(json.dumps({"by": "osi", "until": at}))
        assert not question.is_held(), until


def test_a_reader_works_out_what_the_countdown_has_left(run: QuestionsOfRun) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    assert waiting.questions[0].remaining_ms() is None
    question.write_clock(60_000, stands=True)
    assert waiting.questions[0].remaining_ms() == (60_000, True)
    question.write_clock(60_000, stands=False)
    time.sleep(0.05)
    remaining = waiting.questions[0].remaining_ms()
    assert remaining is not None and 50_000 < remaining[0] < 60_000


@needs_posix
def test_the_lock_of_a_killed_run_is_free_although_what_it_started_lives_on(
    questions: Path, tmp_path: Path
) -> None:
    """The run has a forked child and a program that outlive it."""
    script = tmp_path / "run.py"
    script.write_text(
        "import os, subprocess, sys, time\n"
        "from circuitry.ask.folder import QuestionsOfRun\n"
        "QuestionsOfRun('killed', dict).ask({'path': 'prime.go'})\n"
        "program = subprocess.Popen(['sleep', '30'])\n"
        "child = os.fork()\n"
        "if child == 0:\n"
        "    time.sleep(30)\n"
        "    os._exit(0)\n"
        "print(program.pid, child, flush=True)\n"
        "time.sleep(30)\n"
    )
    run = subprocess.Popen([sys.executable, str(script)], stdout=subprocess.PIPE, text=True)
    assert run.stdout is not None
    left = [int(pid) for pid in run.stdout.readline().split()]
    try:
        [waiting] = waiting_runs()
        assert waiting.data["run_id"] == "killed"
        run.kill()
        run.wait(10)
        for pid in left:
            os.kill(pid, 0)
        # A child lets go of it as its first act, which may still be to come.
        deadline = time.monotonic() + 5
        while waiting.is_there() and time.monotonic() < deadline:
            time.sleep(0.01)
        assert waiting_runs() == []
        assert list(questions.iterdir()) == []
    finally:
        run.kill()
        run.stdout.close()
        for pid in left:
            os.kill(pid, signal.SIGKILL)


def _tree(folder: Path) -> list[str]:
    return sorted(str(path.relative_to(folder)) for path in folder.rglob("*"))


def _written(folder: Path, files: dict[str, object]) -> Path:
    for name, data in files.items():
        (folder / name).parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        (folder / name).write_text(data if isinstance(data, str) else json.dumps(data))
    return folder


def _dead(questions: Path, name: str = "dead", **about: object) -> Path:
    """What a run that was killed has left, in all its parts."""
    questions.mkdir(parents=True, exist_ok=True, mode=0o700)
    question = {"v": VERSION, "id": f"{name}/1", "path": "prime.go"}
    files = {
        "run.json": {"v": VERSION, "run_id": name, **about}, "lock": "", ".0123456789abcdef": "{",
        "1/question.json": question, "1/clock.json": {}, "1/hold.json": {}, "1/.fedcba9876543210": "",
        ".2/question.json": question, "3/answer.json": {}, "3/refused.json": {},
    }  # fmt: skip
    folder = _written(questions / name, files)
    for file in (folder / "3").iterdir():
        os.utime(file, (time.time() - 3600,) * 2)
    return folder


def test_a_dead_run_goes_completely(questions: Path) -> None:
    _dead(questions)
    assert waiting_runs() == []
    assert _tree(questions) == []


@pytest.mark.parametrize(
    "about",
    [
        {"scripts": "mine"},
        [1],
        "no JSON",
        {"v": VERSION, "run_id": "another"},
        {"run_id": "thesis"},
        {"v": True, "run_id": "thesis"},
        {"v": VERSION + 1, "run_id": "thesis"},
    ],
)
def test_a_folder_that_is_no_run_is_left_alone(run: QuestionsOfRun, questions: Path, about: object) -> None:
    _dead(questions, "thesis")
    _written(questions / "thesis", {"run.json": about, "chapters/1.md": "work", "1/question.json": {"v": 1}})
    before = _tree(questions / "thesis")
    assert waiting_runs() == []
    question = run.ask({"path": "prime.go"})
    assert [each.data["run_id"] for each in waiting_runs()] == ["run-1"]
    question.take()
    run.close()
    assert _tree(questions / "thesis") == before


@pytest.mark.parametrize("theirs", ["notes.md", ".notes", "1/notes.md", "1/.notes", ".2/notes.md", "chapters/1.md", "1/chapters/1.md"])
def test_what_others_have_put_into_a_dead_run_stays(questions: Path, theirs: str) -> None:
    folder = _written(_dead(questions), {theirs: "work"})
    assert waiting_runs() == waiting_runs() == []
    around = [str(path) for path in Path(theirs).parents if path != Path(".")]
    assert _tree(folder) == sorted([theirs, *around])


def test_what_others_have_put_into_a_run_stays(run: QuestionsOfRun, questions: Path) -> None:
    first, second = run.ask({"path": "prime.a"}), run.ask({"path": "prime.b"})
    _written(questions / "run-1", {"notes.md": "work", "1/notes.md": "work", "2/notes.md": "work"})
    first.take()
    second.close()
    run.close()
    assert _tree(questions / "run-1") == [".1", ".1/notes.md", ".2", ".2/notes.md", "notes.md"]


@needs_posix
def test_a_link_to_a_folder_isnt_followed(run: QuestionsOfRun, questions: Path, tmp_path: Path) -> None:
    elsewhere = _dead(tmp_path / "elsewhere", "linked")
    before = _tree(elsewhere)
    questions.mkdir(parents=True, mode=0o700)
    (questions / "linked").symlink_to(elsewhere)
    dead = _dead(questions)
    (dead / "4").symlink_to(elsewhere / "1")
    # Its run is there, as somebody who copies it might think.
    lock = folder_module._Lock(elsewhere / "lock")
    question = run.ask({"path": "prime.go"})
    for file in question.folder.iterdir():
        file.unlink()
    question.folder.rmdir()
    question.folder.symlink_to(elsewhere / "1")
    assert waiting_runs() == []
    question.take()
    run.close()
    lock.release()
    assert waiting_runs() == []
    assert _tree(elsewhere) == before
    assert _tree(dead) == ["4"]
    assert (questions / "linked").is_symlink()


@pytest.mark.parametrize("name", ["answer.json", "refused.json"])
def test_what_has_become_of_an_answer_stays_for_a_minute(questions: Path, name: str) -> None:
    """Else whoever has sent it would think that it was taken."""
    file = _dead(questions) / "3" / name
    file.touch()
    assert waiting_runs() == []
    assert file.exists()
    os.utime(file, (time.time() - 61,) * 2)
    assert waiting_runs() == []
    assert _tree(questions) == []


def test_everybody_reads_that_a_run_that_stops_has_not_taken_their_answer(
    run: QuestionsOfRun, questions: Path
) -> None:
    asked = [run.ask({"path": f"prime.{name}"}) for name in "abc"]
    [waiting] = waiting_runs()
    with ThreadPoolExecutor() as pool:
        sending = [pool.submit(send, waiting, each, "yes", source="osi") for each in waiting.questions]
        for each in waiting.questions:
            while not (each.folder / "answer.json").exists():
                time.sleep(0.001)
        for question in asked:
            question.close()
        run.close()
        waiting_runs()
        kinds = [each.result().kind for each in sending]
    assert kinds == ["refused"] * 3
    assert _tree(questions) == []


def test_where_the_folder_is(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.delenv("CIRCUITRY_QUESTIONS_DIR")
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "xdg"))
    assert questions_dir() == tmp_path / "xdg" / "circuitry" / "questions"
    for relative in ("", "relative"):
        monkeypatch.setenv("XDG_STATE_HOME", relative)
        assert questions_dir() == tmp_path / ".local" / "state" / "circuitry" / "questions"
