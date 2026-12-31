"""A run that is killed just when it takes the folder, the answer and the state over (#1250).

A run dies at a question, and the answer is left for it. The next runs are killed one after
the other, each soon after something has changed in the folder, or at any moment. The last
one goes through, whichever engine it is of. Then three things have to be so:

* No answer that was given was asked for again.
* No step ran twice, but for one that was cut off.
* Nothing is left in the folder.

In every other play, something around the questions begins again after a restart: a loop
without a name, or a group with ``resume: restart`` (#1255). Then a step may run twice, and its
question may be asked again. But no answer counts for a draft that wasn't there when it was
given: each says which question it is for, and the step after it writes both down.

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
#: Every draft is another one, and its question doesn't say which. An answer can be any text.
_NEW_DRAFT = (
    "{type: tool, name: draft, provider: shell, params: {command: sh, allowed_commands: [sh], "
    "args: [-c, 'draft=draft-$$-$CIRCUITRY_RUN_ID; echo $draft >> drafts; printf %s $draft']}}"
)
_ASKS_FOR_TEXT = "{type: tool, name: go, provider: ask, params: {question: Go on?}}"
_ACTS = (
    "{type: tool, name: act, provider: shell, params: {command: sh, allowed_commands: [sh], "
    "args: [-c, 'echo \"$1=$2\" >> acts', sh, '{{prime.draft.value}}', '{{prime.go.value}}']}}"
)
_PAGE = f"{_NEW_DRAFT}, {_ASKS_FOR_TEXT}, {_ACTS}"
_IN_ALL = _PAGE.replace("{{prime.", "{{prime.all.")
_EACH = "each: {in: prime.list.value, as: part}"
_TWICE = "while: {mode: cel, expr: 'true'}, max_iterations: 2"
#: What begins again as a whole, with its drafts and its questions.
_BEGINS_AGAIN = {
    "each": f"{{type: loop, {_EACH}, body: [{_PAGE}]}}",
    "while": f"{{type: loop, {_TWICE}, body: [{_PAGE}]}}",
    "tree": f"{{type: loop, flow: tree, {_EACH}, body: [{_PAGE}]}}",
    "group in each": f"{{type: loop, {_EACH}, body: [{{type: dynamic, name: all, effects: [{_IN_ALL}]}}]}}",
    "if in tree": f"{{type: loop, flow: tree, {_EACH}, body: [{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_PAGE}]}}]}}",
    "restart": f"{{type: dynamic, name: all, resume: restart, effects: [{_IN_ALL}]}}",
    "each in restart": f"{{type: dynamic, name: all, resume: restart, effects: [{{type: loop, {_EACH}, body: [{_IN_ALL}]}}]}}",
    "each in a pass": f"{{type: loop, name: outer, {_TWICE}, body: [{{type: loop, {_EACH}, body: [{_PAGE}]}}]}}",
    "used": "{type: use, name: part, path: part.yml}",
}
_PARTS = "{type: tool, name: list, provider: cel, params: {expr: \"['a', 'b']\"}}"
#: These two go on, whatever is between them.
_BEFORE, _AFTER = (_ASKS_FOR_TEXT.replace("name: go", f"name: {name}") for name in ("before", "after"))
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
        #: What happened, in the order of time.
        self.told: list[str] = []
        self._write()
        (runs.work / "long").write_text("x" * (3_000_000 if self._aims else self._random.choice((0, 300_000))))
        self._given: set[str] = set()
        self.wrong: list[str] = []
        self.kills: Counter[str] = Counter()

    def _write(self) -> None:
        self._is_tree = self._random.random() < 0.5
        (self._runs.work / "doc.yml").write_text(_AT_THE_SAME_TIME if self._is_tree else _ONE_AFTER_THE_OTHER)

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

    def _answer_all(self) -> None:
        for question in self._runs.waiting():
            try:
                path = json.loads((question / "question.json").read_text())["path"]
                answer = self._answer_to(path)
                written = question / ("." + "0" * 16)
                written.write_text(
                    json.dumps({"v": 1, "answer": answer, "from": "cof answer", "at": "2099-01-01T00:00:00+00:00"})
                )
                written.rename(question / "answer.json")
            except FileNotFoundError:
                continue  # The run has taken the folder over, or the answer.
            self._given.add(path)
            self.told.append(f"answered {path}: {answer}")

    def _answer_to(self, path: str) -> str:
        if path in self._given:
            self.wrong.append(f"{path} is asked for again")
        return "go"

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
        answered = {file.parent.name for file in self._runs.shown("answer.json")}
        run, ending = self._start("--resume", name)
        until = time.monotonic() + _DEADLINE_S
        what = "an answer that is taken"
        while self._aims and answered and not ending.done():
            assert time.monotonic() < until, f"nobody takes the answer; {self.told}"
            self._answer_what_comes_first()
            there = {file.parent.name for file in self._runs.shown("question.json")}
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

    def _answer_what_comes_first(self) -> None:
        """So that the run gets to the step whose question has its answer."""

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


class _PlayThatBeginsAgain(_Play):
    def _write(self) -> None:
        self._kind = self._random.choice([*_BEGINS_AGAIN])
        inside = self._random.choice([kind for kind in _BEGINS_AGAIN if kind != "used"])
        self._is_tree = "tree" in (inside if self._kind == "used" else self._kind)
        steps = [_LONG, _PARTS, _BEFORE, _BEGINS_AGAIN[self._kind], _AFTER]
        for name, own in (("doc.yml", steps), ("part.yml", [_PARTS, _BEGINS_AGAIN[inside]])):
            (self._runs.work / name).write_text("effects:\n" + "".join(f"  - {step}\n" for step in own))
        #: By answer, the drafts that were there when it was given.
        self._drafts: dict[str, list[str]] = {}
        self.told.append(f"{self._kind} {inside if self._kind == 'used' else ''}")

    def _lines(self, name: str) -> list[str]:
        file = self._runs.work / name
        return file.read_text().split() if file.exists() else []

    def _answer_to(self, path: str) -> str:
        if path in ("prime.before", "prime.after"):
            return super()._answer_to(path)
        answer = f"answer-{len(self._drafts)}"
        self._drafts[answer] = self._lines("drafts")
        return answer

    def _answer_what_comes_first(self) -> None:
        self._answer_all()

    def _look(self) -> None:
        acts = [act.split("=") for act in self._lines("acts")]
        for draft, answer in acts:
            seen = self._drafts.get(answer, [])
            if draft not in (seen if self._is_tree else seen[-1:]):
                self.wrong.append(f"{answer} was given when there was {seen}, and counts for {draft}")
        if twice := [answer for answer, times in Counter(answer for _, answer in acts).items() if times > 1]:
            self.wrong.append(f"these count twice: {twice}")
        if not acts or not {"prime.before", "prime.after"} <= self._given:
            self.wrong.append(f"only {acts} happened")
        if left := sorted(each for each in self._seen() if "/" in each):
            self.wrong.append(f"these are left: {left}")


def _played(folder: Path, electricity: Path, seed: int) -> _Play:
    runs = _Runs(folder, electricity)
    with ThreadPoolExecutor() as pool:
        try:
            # Whether it aims depends on the seed as well.
            begins_again = seed // 2 % 2 == 1
            play = (_PlayThatBeginsAgain if begins_again else _Play)(runs, pool, seed)
            play.run()
            return play
        finally:
            runs.close()


@pytest.mark.parametrize("seed", range(24))
def test_a_run_that_is_killed_while_it_goes_on_takes_each_answer_for_what_it_was_given_to(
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
