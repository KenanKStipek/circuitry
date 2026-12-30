"""A run that is killed just when it takes the folder, the answer and the state over (#1250).

A run dies at a question, and the answer is left for it. The next runs are killed one after
the other, each soon after something has changed in the folder, or at any moment. The last
one goes through, whichever engine it is of. Then three things have to be so:

* No answer that was given was asked for again.
* No step ran twice, but for one that was cut off.
* Nothing is left in the folder.

``python -m tests.conformance.test_taken_answer_random <electricity> <first seed> <how many>``
runs more of them.
"""

from __future__ import annotations

import json
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from concurrent.futures import Future, ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

import pytest

from circuitry.ask.folder import WaitingRun, all_runs

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import _ASKS, _Runs, _writes

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

_DEADLINE_S = 60
_ENGINES = ("cof", "electricity")


def _step(name: str, part: str = "") -> str:
    return _writes(name, f"{name}{part and '-'}{part}:$CIRCUITRY_RUN_ID")


#: Two questions one after the other, and two at the same time. The steps with the same end
#: run one after the other. The first one lets the state take a while to be written.
_LONG = "{type: tool, name: long, provider: shell, params: {command: sh, allowed_commands: [sh], args: [-c, 'cat long']}}"
_ONE_AFTER_THE_OTHER = f"""
effects:
  - {_LONG}
  - {{type: tool, name: list, provider: cel, params: {{expr: "['a', 'b']"}}}}
  - type: loop
    name: parts
    each: {{in: prime.list.value, as: part}}
    body:
      - {_step("draft", "{{part}}")}
      - {_ASKS}
      - {_step("publish", "{{part}}")}
  - {_step("last")}
"""
_AT_THE_SAME_TIME = f"""
effects:
  - {_LONG}
  - type: dynamic
    name: parts
    flow: tree
    effects:
      - {{type: dynamic, name: a, effects: [{_step("draft", "a")}, {_ASKS}, {_step("publish", "a")}]}}
      - {{type: dynamic, name: b, effects: [{_step("draft", "b")}, {_ASKS}, {_step("publish", "b")}]}}
  - {_step("last")}
"""
_STEPS = ["draft-a", "draft-b", "last", "publish-a", "publish-b"]


def _kind(place: str) -> str:
    """Of a file or a folder, without the numbers in its name."""
    return re.sub(r"[0-9a-f]{8}-[-0-9a-f]{27}", "run", re.sub(r"(?<![-0-9a-f])[0-9]+(?=/|$)", "N", re.sub(" .*", "", place)))


class _Play:
    def __init__(self, runs: _Runs, pool: ThreadPoolExecutor, seed: int) -> None:
        self._pool = pool
        self._runs = runs
        self._random = random.Random(seed)
        #: Whether each run dies as soon as nobody sees a question any more that has its answer.
        #: With this much to write, the end of the step isn't saved by then.
        self._aims = seed % 2 == 0
        self._is_tree = self._random.random() < 0.5
        (runs.work / "doc.yml").write_text(_AT_THE_SAME_TIME if self._is_tree else _ONE_AFTER_THE_OTHER)
        (runs.work / "long").write_text("x" * (3_000_000 if self._aims else self._random.choice((0, 300_000))))
        self._given: set[str] = set()
        #: What happened, in the order of time.
        self.told: list[str] = []
        self.wrong: list[str] = []
        self.kills: Counter[str] = Counter()

    def run(self) -> None:
        run = self._start("doc.yml")
        self._runs.asked()
        self._kill(run)
        for _ in range(self._random.randint(2, 6)):
            self._answer_all()
            if not self._folder():
                break
            self._goes_on_and_dies()
        while self._folder():
            _run, ending = self._start("--resume", self._folder())
            until = time.monotonic() + _DEADLINE_S
            while not ending.done():
                assert time.monotonic() < until, f"the last run doesn't end; {self.told}"
                self._answer_all()
                time.sleep(0.01)
            code, said = ending.result()
            if code != 0:
                self.wrong.append(f"exit code {code}: {said[-300:]}")
                break
        self._look()

    def _start(self, *args: str) -> tuple[subprocess.Popen[str], Future[tuple[int, str]]]:
        """The run, and what will have come of it."""
        self.told.append(engine := self._random.choice(_ENGINES))
        run = self._runs.start(engine, *args)
        # What it says at the end is longer than a pipe.
        return run, self._pool.submit(self._runs.end, run)

    def _folder(self) -> str:
        """The name of the run that can go on, if there is one."""
        with patch.dict(os.environ, {"CIRCUITRY_QUESTIONS_DIR": str(self._runs.questions)}):
            paused = [run.folder.name for run in all_runs()]
        assert len(paused) < 2, paused
        return paused[0] if paused else ""

    def _shown(self, name: str) -> list[Path]:
        """The files with this *name* of all questions that somebody can see."""
        while True:
            try:
                return list(self._runs.questions.glob(f"*/[0-9]*/{name}"))
            except FileNotFoundError:
                continue  # A folder has gone just when it was read.

    def _answer_all(self) -> None:
        for file in self._shown("question.json"):
            question = file.parent
            try:
                path = json.loads(file.read_text())["path"]
                if (question / "answer.json").exists() or not file.exists():
                    continue
                if path in self._given:
                    self.wrong.append(f"{path} is asked for again")
                written = question / ("." + "0" * 16)
                written.write_text(
                    json.dumps({"v": 1, "answer": "go", "from": "cof answer", "at": "2099-01-01T00:00:00+00:00"})
                )
                written.rename(question / "answer.json")
            except FileNotFoundError:
                continue  # The run has taken the folder over, or the answer.
            self._given.add(path)
            self.told.append(f"answered {path}")

    def _seen(self) -> set[str]:
        """All that is in the folder, but for the files that have no name of their own yet."""
        found = set()
        for folder, folders, files in os.walk(self._runs.questions):
            place = Path(folder).relative_to(self._runs.questions)
            found |= {str(place / name) for name in folders}
            for name in files:
                if not re.fullmatch(r"\.[0-9a-f]{16}", name):
                    try:
                        found.add(f"{place / name} {os.stat(Path(folder, name)).st_mtime_ns}")
                    except FileNotFoundError:
                        pass
        return found

    def _goes_on_and_dies(self) -> None:
        before, name = self._seen(), self._folder()
        answered = {file.parent.name for file in self._shown("answer.json")}
        run, ending = self._start("--resume", name)
        until = time.monotonic() + _DEADLINE_S
        what = "an answer that is taken"
        while self._aims and answered and not ending.done():
            assert time.monotonic() < until, f"nobody takes the answer; {self.told}"
            there = {file.parent.name for file in self._shown("question.json")}
            if not (self._runs.questions / name).exists() and not there & answered:
                break
        # Each time that it changes the folder is a moment to die.
        for _ in range(0 if self._aims and answered else self._random.randint(1, 14)):
            while (now := self._seen()) == before and not ending.done():
                assert time.monotonic() < until, f"nothing happens in the folder; {self.told}"
                self._answer_all()
            what = " ".join(sorted({_kind(each) for each in now ^ before}))
            before = now
        if not self._aims:
            time.sleep(self._random.choice((0, 0, self._random.uniform(0, 0.002), self._random.uniform(0, 0.03))))
        if not ending.done():
            self.kills[what] += 1
        self._kill((run, ending))

    def _kill(self, started: tuple[subprocess.Popen[str], Future[tuple[int, str]]]) -> None:
        run, ending = started
        run.kill()
        ending.result()
        # A step that was just beginning holds the lock of the run as well, for a moment.
        until = time.monotonic() + _DEADLINE_S
        while any(WaitingRun(folder, {}).is_there() for folder in self._runs.questions.iterdir()):
            assert time.monotonic() < until, f"somebody holds the lock of the killed run; {self.told}"
            time.sleep(0.005)
        self.told.append("killed")

    def _look(self) -> None:
        ran: dict[str, list[str]] = {}
        for entry in self._runs.log():
            step, _, run_id = entry.partition(":")
            ran.setdefault(run_id, []).append(step)
        # A run was only cut off in the last one of these.
        ends = ("-a", "-b", "last") if self._is_tree else ("",)
        done = Counter[str]()
        for steps in ran.values():
            in_order = [[step for step in steps if step.endswith(end)] for end in ends]
            done.update(step for each in in_order for step in each[:-1])
        if again := {step: times for step, times in done.items() if times > 1}:
            self.wrong.append(f"these ran again: {again} in {list(ran.values())}")
        if (all_steps := sorted({step for steps in ran.values() for step in steps})) != _STEPS:
            self.wrong.append(f"only {all_steps} ran")
        # What it does last is to remove its folder, which is empty then.
        if left := sorted(each for each in self._seen() if "/" in each):
            self.wrong.append(f"these are left: {left}")


def _played(folder: Path, electricity: Path, seed: int) -> _Play:
    runs = _Runs(folder, electricity)
    with ThreadPoolExecutor() as pool:
        try:
            play = _Play(runs, pool, seed)
            play.run()
            return play
        finally:
            runs.close()


@pytest.mark.parametrize("seed", range(12))
def test_a_run_that_is_killed_while_it_goes_on_asks_nothing_again(
    seed: int, tmp_path: Path, electricity_binary: Path  # noqa: F811
) -> None:
    play = _played(tmp_path, electricity_binary, seed)
    assert play.wrong == [], play.told


def _main(electricity: str, first: str, count: str) -> None:
    kills: Counter[str] = Counter()
    wrong = 0
    for seed in range(int(first), int(first) + int(count)):
        folder = Path(tempfile.mkdtemp())
        try:
            play = _played(folder, Path(electricity).absolute(), seed)
            kills += play.kills
            if play.wrong:
                wrong += 1
                print(f"seed {seed}: {play.wrong} | {play.told}", flush=True)
        except Exception as exc:
            wrong += 1
            print(f"seed {seed}: {type(exc).__name__}: {exc}", flush=True)
        finally:
            shutil.rmtree(folder, ignore_errors=True)
    print(f"{count} plays from seed {first}: {wrong} wrong, {kills.total()} kills, after a change of")
    for what, times in kills.most_common():
        print(f"{times:6} {what}")


if __name__ == "__main__":
    _main(*sys.argv[1:])
