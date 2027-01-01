"""The folder in which the questions of a run wait (``ask/folder.py``)."""

from __future__ import annotations

import contextlib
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
    GoesOnAlready,
    OpenQuestion,
    QuestionsOfRun,
    WaitingRun,
    all_runs,
    forget,
    hold,
    leave_answer,
    let_go,
    questions_dir,
    remove_question,
    send,
    timestamp,
    waiting_runs,
)
from circuitry.ask.kept_state import KeptState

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
            # The run goes by the answer that it finds, not by whether its own was the first.
            kinds[8] = "taken" if who == 8 else "another"
            assert kinds.count("taken") == 1, (turn, kinds)
            assert kinds[who] == "taken", (turn, who, kinds)
            assert kinds.count("another") == 8, (turn, kinds)


def test_an_answer_that_comes_just_after_another_one_was_taken_is_too_late(
    run: QuestionsOfRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    put_first = folder_module._put_first

    def once_it_was_put_away(folder: Path, name: str, data: dict[str, object]) -> bool:
        """The system has found the folder before another answer is taken from it."""
        monkeypatch.setattr(folder_module, "_put_first", put_first)
        assert question.send("yes", source="terminal")
        question.take()
        away = folder.with_name(f".{folder.name}")
        away.mkdir(mode=0o700)
        return put_first(away, name, data)

    monkeypatch.setattr(folder_module, "_put_first", once_it_was_put_away)
    assert send(waiting, waiting.questions[0], "no", source="osi").kind == "another"
    assert _tree(waiting.folder) == ["lock", "run.json"]


def test_an_answer_that_counts_is_removed_a_moment_after_its_question(
    run: QuestionsOfRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    away = question.folder.with_name(f".{question.folder.name}")
    put_first = folder_module._put_first

    def and_is_taken_at_once(folder: Path, name: str, data: dict[str, object]) -> bool:
        assert put_first(folder, name, data)
        folder.rename(away)
        (away / "question.json").unlink()
        return True

    monkeypatch.setattr(folder_module, "_put_first", and_is_taken_at_once)
    monkeypatch.setattr(folder_module.time, "sleep", lambda _seconds: folder_module.remove_question(away))
    assert send(waiting, waiting.questions[0], "yes", source="osi").kind == "taken"
    assert not away.exists()


def test_an_answer_that_was_taken_at_once_counts_however_slowly_it_is_removed(
    run: QuestionsOfRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    away = question.folder.with_name(f".{question.folder.name}")
    put_first, unlink = folder_module._put_first, folder_module._unlink

    def slowly(path: Path) -> None:
        """A busy computer comes back to the run only much later."""
        unlink(path)
        if path.parent == away:
            time.sleep(0.2)

    def and_is_taken_at_once(folder: Path, name: str, data: dict[str, object]) -> bool:
        assert put_first(folder, name, data)
        taking.start()
        # Whoever has sent it looks for the first time when a part of it has gone.
        while (away / "question.json").exists() or not away.exists():
            if away.exists() and not (away / "answer.json").exists():
                break
            time.sleep(0.001)
        return True

    taking = threading.Thread(target=question.take)
    monkeypatch.setattr(folder_module, "_unlink", slowly)
    monkeypatch.setattr(folder_module, "_put_first", and_is_taken_at_once)
    assert send(waiting, waiting.questions[0], "yes", source="osi").kind == "taken"
    taking.join()
    assert not away.exists()


def test_an_answer_that_was_there_in_time_counts_however_slowly_it_is_removed(
    run: QuestionsOfRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    away = question.folder.with_name(f".{question.folder.name}")

    def is_taken(_seconds: float) -> None:
        """Somebody has its answer open, or the run is killed just then."""
        question.folder.rename(away)
        (away / "question.json").unlink()

    monkeypatch.setattr(folder_module.time, "sleep", is_taken)
    assert send(waiting, waiting.questions[0], "yes", source="osi").kind == "taken"
    assert _tree(away) == ["answer.json"]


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


def test_a_question_that_closes_goes_before_its_answer_is_refused(run: QuestionsOfRun) -> None:
    def is_there_once_refused(folder: Path, looks: threading.Barrier) -> bool:
        deadline = time.monotonic() + 20
        looks.wait(20)
        while not os.path.exists(folder / "refused.json"):
            assert time.monotonic() < deadline, "the answer was never refused"
        return os.path.exists(folder / "question.json")

    with ThreadPoolExecutor() as pool:
        for turn in range(200):
            question = run.ask({"path": "prime.go"})
            assert question.send("yes", source="osi")
            looks = threading.Barrier(2)
            looking = pool.submit(is_there_once_refused, question.folder, looks)
            looks.wait(20)
            question.close()
            assert not looking.result(), f"turn {turn}: it is still there"
            assert _tree(question.folder) == ["refused.json"]


def test_whoever_was_refused_before_leaves_it_to_the_last_one_to_clean_up(
    run: QuestionsOfRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    question = run.ask({"path": "prime.go"})
    [waiting] = waiting_runs()
    folder = question.folder
    refused_before: list[folder_module.Sent] = []

    def meanwhile(_seconds: float) -> None:
        """The first one is refused, a second one comes, and the question closes: up to
        where it has gone, and hasn't said yet why it doesn't take that one."""
        first = question.answer()
        assert first is not None
        question.refuse(first, ["that is wrong"])
        refused_before.append(first)
        assert question.send("yes", source="studio")
        (folder / "question.json").unlink()

    monkeypatch.setattr(folder_module.time, "sleep", meanwhile)
    outcome = send(waiting, waiting.questions[0], "no", source="osi")
    assert (outcome.kind, outcome.errors) == ("refused", ("that is wrong",))
    assert _tree(folder) == ["answer.json", "refused.json"]
    second = question.answer()
    assert second is not None and second.source == "studio"
    question.refuse(second, ["it has gone"])
    assert not any(folder_module._was_the_last(folder, first) for first in refused_before)
    assert folder_module._was_the_last(folder, second) and len(refused_before) == 1


@pytest.mark.parametrize("another_is_open", [True, False])
def test_a_run_that_can_go_on_is_left_by_whoever_reads_that_their_answer_was_refused(
    questions: Path, monkeypatch: pytest.MonkeyPatch, another_is_open: bool
) -> None:
    run = _run()
    closes = run.ask({"path": "prime.go"})
    if another_is_open:
        run.ask({"path": "prime.b"})
    [waiting] = waiting_runs()
    _written(waiting.folder, {"state.json": {}})

    def is_killed(_seconds: float) -> None:
        """One of its questions closes while the answer is on its way, and then its lock
        goes, and nothing else."""
        closes.close()
        assert run._lock is not None
        run._lock.release()

    with monkeypatch.context() as patched:
        patched.setattr(folder_module.time, "sleep", is_killed)
        outcome = send(waiting, waiting.questions[0], "yes", source="osi")
    assert outcome.errors == ("the run doesn't wait for this answer any more",)
    # Before the runs are listed, which clears away as well.
    assert waiting.folder.exists() == another_is_open
    left = [(run.is_paused, [question.data["path"] for question in run.questions]) for run in all_runs()]
    assert left == ([(True, ["prime.b"])] if another_is_open else [])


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


# --- A run that has died, and the one that goes on with it.


def _paused(questions: Path, name: str = "dead", **about: object) -> WaitingRun:
    """What a run that can go on has left: an open question, and one with an answer."""
    folder = _dead(questions, name, **about)
    form = {"single": True, "fields": []}
    _written(folder, {
        "state.json": {"prime": {}},
        "1/question.json": {"v": VERSION, "id": f"{name}/1", "path": "prime.go", "form": form, "asked_at": "then"},
        "1/clock.json": {"remaining_ms": 5000, "at": "2020-01-01T00:00:00+00:00", "stands": False},
        "2/question.json": {"v": VERSION, "id": f"{name}/2", "path": "prime.b", "form": form, "asked_at": "then"},
        "2/answer.json": {"v": VERSION, "answer": "yes", "from": "cof answer", "at": "later"},
    })  # fmt: skip
    [run] = [run for run in all_runs() if run.folder == folder]
    return run


def test_a_run_that_can_go_on_stays_however_old(questions: Path) -> None:
    run = _paused(questions)
    for file in run.folder.rglob("*"):
        os.utime(file, (0, 0))
    assert waiting_runs() == []
    [found] = all_runs()
    assert (found.is_paused, found.is_there()) == (True, False)
    assert [question.is_answered for question in found.questions] == [False, True]
    assert found.questions[0].remaining_ms() == (5000, True)


@pytest.mark.parametrize("lacks", ["its state", "a question", "a run of its own"])
def test_a_run_that_cannot_go_on_is_removed(questions: Path, lacks: str) -> None:
    about = {"within": "outer"} if lacks == "a run of its own" else {}
    folder = _dead(questions, **about)
    if lacks != "its state":
        _written(folder, {"state.json": {}})
    if lacks == "a question":
        (folder / "1" / "question.json").unlink()
    assert all_runs() == []
    assert _tree(questions) == []


def test_a_run_that_has_gone_on_once_needs_no_question_to_go_on_again(questions: Path) -> None:
    folder = _dead(questions, continues="before")
    _written(folder, {"state.json": {}})
    (folder / "1" / "question.json").unlink()
    [run] = all_runs()
    assert (run.is_paused, run.questions) == (True, [])


def test_the_run_that_goes_on_has_the_folder_and_its_questions(run: QuestionsOfRun, questions: Path) -> None:
    paused = _paused(questions)
    form = paused.questions[0].data["form"]
    run.take_over(paused)
    assert [path.name for path in questions.iterdir()] == ["run-1"]
    # Nobody waits for an answer to them yet.
    assert waiting_runs() == []
    assert not run.has_answer("prime.b", form)
    assert _goes_on_at(run, "prime.b") == _goes_on_at(run, "prime.go") == []
    assert run.has_answer("prime.b", form)
    assert not run.has_answer("prime.go", form)
    assert not run.has_answer("prime.b", {**form, "title": "Another"})
    assert waiting_runs() == []

    again = run.ask({"path": "prime.go", "form": form, "asked_at": "now"})
    [taken] = waiting_runs()
    assert (taken.folder, taken.data["run_id"], taken.data["continues"]) == (questions / "run-1", "run-1", "dead")
    assert [question.data["path"] for question in taken.questions] == ["prime.go"]
    assert (again.id, again.data["asked_at"], again.remaining_ms) == ("run-1/1", "then", 5000)
    # Its number is one that no question has had.
    assert run.ask({"path": "prime.new", "form": form, "asked_at": "now"}).id == "run-1/4"

    other = run.ask({"path": "prime.b", "form": {**form, "title": "Another"}, "asked_at": "now"})
    assert (other.data["asked_at"], other.data["filled_in"], other.answer()) == ("now", "yes", None)


def _goes_on_at(run: QuestionsOfRun, path: str, asked: str | None = None) -> list[str]:
    """The numbers of the questions that count for no step any more."""
    return [question.folder.name for question in run.step_begins(path, goes_on=True, asked=asked)]


@pytest.mark.parametrize("asked", [None, "dead/2"])
def test_a_step_that_begins_anew_has_no_answer_from_before(
    run: QuestionsOfRun, questions: Path, asked: str | None
) -> None:
    paused = _paused(questions)
    form = paused.questions[0].data["form"]
    run.take_over(paused)
    [gone] = run.step_begins("prime.b", goes_on=False, asked=asked)
    assert gone.is_answered
    assert not run.has_answer("prime.b", form)
    asks = run.ask({"path": "prime.b", "form": form, "asked_at": "now"})
    assert (asks.id, asks.data["asked_at"], asks.answer()) == ("run-1/4", "now", None)
    assert "filled_in" not in asks.data


class _Killed(BaseException):
    """The run is gone, and does nothing any more."""


@pytest.mark.parametrize("nth", range(30))
def test_a_run_that_is_killed_while_questions_go_leaves_nothing_for_good(
    questions: Path, monkeypatch: pytest.MonkeyPatch, nth: int
) -> None:
    """At each file that it removes or renames."""
    paused = _paused(questions)
    form = paused.questions[0].data["form"]
    left = nth

    def dies_at(name: str) -> None:
        does = getattr(Path, name)

        def one(self: Path, *args: object, **more: object) -> object:
            nonlocal left
            if left == 0:
                raise _Killed
            left -= 1
            return does(self, *args, **more)

        patched.setattr(Path, name, one)

    def begins_anew(run: QuestionsOfRun) -> OpenQuestion:
        for path in ("prime.b", "prime.go"):
            for gone in run.step_begins(path, goes_on=False, asked=None):
                remove_question(gone.folder)
        return run.ask({"path": "prime.b", "form": form, "asked_at": "now"})

    first = _run("run-1")
    first.take_over(paused)
    with monkeypatch.context() as patched:
        for name in ("unlink", "rename", "rmdir"):
            dies_at(name)
        with contextlib.suppress(_Killed):
            begins_anew(first)
    assert first._lock is not None
    first._lock.release()

    [found] = all_runs()
    # Nobody sees a question that isn't whole.
    assert all(question.data["form"] == form for question in found.questions)
    second = _run("run-2")
    second.take_over(found)
    asked = begins_anew(second)
    assert asked.answer() is None
    asked.close()
    second.close()
    assert _tree(questions) == []


@pytest.mark.parametrize("name", ["7", ".7"])
@pytest.mark.parametrize("files", [[], ["answer.json"], ["answer.json", "refused.json", "clock.json"]])
def test_what_is_left_of_half_a_question_goes_when_the_run_goes_on(
    run: QuestionsOfRun, questions: Path, name: str, files: list[str]
) -> None:
    paused = _paused(questions)
    (paused.folder / name).mkdir()
    _written(paused.folder, {f"{name}/{file}": {"v": VERSION, "answer": "typed", "from": "osi", "at": "now"} for file in files})
    run.take_over(paused)
    assert {path.name for path in (questions / "run-1").iterdir()} & {"7", ".7"} == set()
    # Its number isn't given again.
    assert run.ask({"path": "prime.new", "form": {}, "asked_at": "now"}).id == "run-1/8"
    run.close()
    assert _tree(questions) == []


def test_a_step_that_says_nothing_of_itself_has_no_answer_from_before(run: QuestionsOfRun, questions: Path) -> None:
    paused = _paused(questions)
    form = paused.questions[0].data["form"]
    run.take_over(paused)
    assert not run.has_answer("prime.b", form)
    asks = run.ask({"path": "prime.b", "form": form, "asked_at": "now"})
    assert (asks.id, asks.answer()) == ("run-1/4", None)
    run.close()
    assert _tree(questions) == []


def test_a_step_that_goes_on_and_then_begins_anew_has_no_answer_from_before(
    run: QuestionsOfRun, questions: Path
) -> None:
    paused = _paused(questions)
    form = paused.questions[0].data["form"]
    run.take_over(paused)
    assert _goes_on_at(run, "prime.b", "dead/2") == []
    # Another attempt of what is around it, for example.
    [gone] = run.step_begins("prime.b", goes_on=False, asked=None)
    assert gone.is_answered and not run.has_answer("prime.b", form)


def test_a_question_goes_that_was_answered_from_elsewhere(run: QuestionsOfRun, questions: Path) -> None:
    run.take_over(_paused(questions))
    _goes_on_at(run, "prime.go")
    run.needs_no_person("prime.go")
    run.needs_no_person("prime.b")  # Whose step hasn't begun.
    assert [path.parent.name for path in questions.glob("*/*/question.json")] == ["2"]


def _has_taken(paused: WaitingRun, *, ended: bool, source: str = "osi", **about: object) -> None:
    """*paused* had died right after it had taken an answer to its first question."""
    _written(paused.folder, {"1/answer.json": {"v": VERSION, "answer": "go", "from": source, "at": "later"}})
    (paused.folder / "1").rename(paused.folder / ".1")
    meta = {"completed_at": "now" if ended else None, "question": {"id": "dead/1"}}
    _written(paused.folder, {"state.json": {"prime": {"go": {"meta": meta}}}})


def _goes_on_with(paused: WaitingRun) -> QuestionsOfRun:
    kept = KeptState(lock=threading.RLock(), on_failure=lambda why: None)
    kept.on_write(json.loads((paused.folder / "state.json").read_text()))
    run = QuestionsOfRun("run-1", dict, kept=kept)
    run.take_over(paused)
    return run


@pytest.mark.parametrize("ended", [False, True], ids=["not saved", "saved"])
def test_a_run_that_dies_once_it_has_an_answer_does_not_ask_again(questions: Path, ended: bool) -> None:
    paused = _paused(questions)
    remove_question(paused.folder / "2")
    form = paused.questions[0].data["form"]
    _has_taken(paused, ended=ended)
    # Nobody is asked, also if no other question is open, and the run can go on.
    [found] = all_runs()
    assert (found.is_paused, found.questions) == (True, [])
    run = _goes_on_with(found)
    assert _goes_on_at(run, "prime.go", "dead/1") == []
    # If its step has ended, nobody needs the answer any more, and nobody sees it.
    assert run.has_answer("prime.go", form) is not ended
    names = {path.name for path in (questions / "run-1").iterdir()}
    assert names & {"1", ".1"} == (set() if ended else {"1"})
    if not ended:
        again = run.ask({"path": "prime.go", "form": form, "asked_at": "now"})
        sent = again.answer()
        assert sent is not None
        assert (again.id, again.data["asked_at"], sent.given, sent.source) == ("run-1/1", "then", "go", "osi")
        again.take()
    run.close()
    assert _tree(questions) == []


def test_a_question_that_nobody_waited_for_any_more_is_no_answer(questions: Path) -> None:
    paused = _paused(questions)
    remove_question(paused.folder / "2")
    _has_taken(paused, ended=False, source="run")
    assert all_runs() == []
    assert _tree(questions) == []


@pytest.mark.parametrize(
    ("asked", "goes"),
    [("dead/5", ["1"]), ("dead/1", ["5"]), ("run-0/1", ["5"]), ("dead/7", ["5", "1"]), (None, ["5", "1"])],
)
def test_of_two_questions_at_one_path_the_state_says_which_is_the_one_of_the_step(
    questions: Path, asked: str | None, goes: list[str]
) -> None:
    paused = _paused(questions)
    form = paused.questions[0].data["form"]
    _has_taken(paused, ended=False)
    _written(paused.folder, {"5/question.json": {"v": VERSION, "id": "dead/5", "path": "prime.go", "form": form}})
    run = _goes_on_with(paused)
    assert _goes_on_at(run, "prime.go", asked) == goes
    assert run.has_answer("prime.go", form) is (goes == ["5"])
    # Its number isn't given again.
    assert run.ask({"path": "prime.new", "form": form, "asked_at": "now"}).id == "run-1/6"
    run.close()


def test_of_many_that_go_on_with_a_run_one_does(questions: Path) -> None:
    paused = _paused(questions)
    runs = [_run(f"run-{number}") for number in range(8)]
    start = threading.Barrier(len(runs))

    def takes_over(run: QuestionsOfRun) -> bool:
        start.wait(10)
        try:
            run.take_over(paused)
        except GoesOnAlready:
            return False
        return True

    with ThreadPoolExecutor(len(runs)) as pool:
        assert sorted(pool.map(takes_over, runs)) == [False] * 7 + [True]
    assert {path.parent.name for path in questions.glob("*/*/question.json")} == {"1", "2"}
    for run in runs:
        run.close()


def _somebody_has(paused: WaitingRun, *, shared: bool) -> int:
    """The lock of a paused run in other hands, until this file is closed. *shared*: they only look."""
    held = os.open(paused.folder / "lock", os.O_RDWR | os.O_CREAT, 0o600)
    assert folder_module._try_lock(held, shared=shared)
    return held


def test_whoever_lists_the_runs_keeps_none_from_going_on(run: QuestionsOfRun, questions: Path) -> None:
    paused = _paused(questions)
    threading.Timer(0.3, os.close, [_somebody_has(paused, shared=True)]).start()
    run.take_over(paused)
    assert [path.name for path in questions.iterdir()] == ["run-1"]
    run.close()
    paused = _paused(questions)
    threading.Timer(0.3, os.close, [_somebody_has(paused, shared=True)]).start()
    forget(paused)
    assert _tree(questions) == []


def test_a_run_that_somebody_else_has_is_not_taken(
    run: QuestionsOfRun, questions: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    paused = _paused(questions)
    held = _somebody_has(paused, shared=False)
    monkeypatch.setattr(folder_module, "_LOOKED_AT_S", 0.2)
    with pytest.raises(GoesOnAlready):
        run.take_over(paused)
    os.close(held)
    run.take_over(paused)


@pytest.mark.skipif(os.name != "posix", reason="a folder in which a file is open gets no other name there")
def test_whoever_was_faster_has_the_folder_and_nobody_waits_any_longer(
    run: QuestionsOfRun, questions: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    paused = _paused(questions)
    held = _somebody_has(paused, shared=False)
    monkeypatch.setattr(folder_module, "_LOOKED_AT_S", 60.0)
    threading.Timer(0.3, paused.folder.rename, [questions / "run-7"]).start()
    since = time.monotonic()
    with pytest.raises(GoesOnAlready):
        run.take_over(paused)
    assert time.monotonic() - since < 30
    os.close(held)


def test_a_run_that_dies_while_it_takes_the_folder_over_loses_nothing(
    run: QuestionsOfRun, questions: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    paused = _paused(questions)

    def dies(_self: Path, _target: Path) -> None:
        raise OSError(errno.EIO, "gone")

    with monkeypatch.context() as patched:
        patched.setattr(Path, "rename", dies)
        # Nobody else goes on with it.
        with pytest.raises(FolderError, match="The folder for questions can't be used: ") as raised:
            run.take_over(paused)
    assert not isinstance(raised.value, GoesOnAlready)
    about = json.loads((questions / "dead" / "run.json").read_text())
    assert (about["run_id"], about["continues"]) == ("run-1", "dead")
    [still] = all_runs()
    # Named as its folder is: that is what another one goes on with.
    assert (still.is_paused, still.data["run_id"], len(still.questions)) == (True, "dead", 2)
    _run("run-2").take_over(still)
    assert [path.name for path in questions.iterdir()] == ["run-2"]


def test_an_answer_waits_for_the_run_and_the_first_one_counts(questions: Path) -> None:
    paused = _paused(questions)
    [open_one, answered] = paused.questions
    assert leave_answer(answered, "no", source="osi").kind == "another"
    start = threading.Barrier(8)

    def answers(number: int) -> str:
        start.wait(10)
        return leave_answer(open_one, number, source="osi").kind

    with ThreadPoolExecutor(8) as pool:
        assert sorted(pool.map(answers, range(8))) == ["another"] * 7 + ["waits"]
    assert json.loads((open_one.folder / "answer.json").read_text())["from"] == "osi"
    _run().take_over(paused)
    assert leave_answer(open_one, "late", source="osi").kind == "gone"


def test_a_paused_run_can_be_forgotten_but_not_one_that_is_there(run: QuestionsOfRun, questions: Path) -> None:
    paused = _paused(questions)
    forget(paused)
    assert _tree(questions) == []
    assert leave_answer(paused.questions[0], "late", source="osi").kind == "gone"
    paused = _paused(questions)
    run.take_over(paused)
    _goes_on_at(run, "prime.go")
    run.ask({"path": "prime.go", "form": paused.questions[0].data["form"], "asked_at": "now"})
    [there] = waiting_runs()
    with pytest.raises(GoesOnAlready):
        forget(there)
    assert waiting_runs()


def test_the_answer_of_a_forgotten_run_does_not_bring_it_back(questions: Path) -> None:
    paused = _paused(questions)
    # A minute after it, whoever has sent it doesn't look any more.
    leave_answer(paused.questions[0], "yes", source="osi")
    forget(paused)
    assert all_runs() == []
    assert not questions.exists() or _tree(questions) == []
