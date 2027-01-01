"""Made-up loops with ``flow: tree`` that end at a random moment, and go on (#1221).

A case has up to three runs that end early (by a signal, or because a step fails), each on
either engine, and one that finishes. Its list can change in between. The loop can be a branch
of a group with ``flow: tree`` (#1238), and have such groups in it. The steps note when they
begin and when they end. Then two things have to be so:

* A step that has ended runs again only if the run ended right then, and nothing that comes
  after the step had begun yet.
* The state at the end is that of a run in one go.

``python -m tests.conformance.test_tree_loop_random <electricity> <first seed> <how many>
<share of cof>`` runs more of them. The share of the runs that are on ``cof``, which is slower
to start, goes from 0 to 1.
"""

from __future__ import annotations

import difflib
import json
import os
import random
import re
import shutil
import signal
import sys
import tempfile
import time
from collections import Counter
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import _Runs

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

_DEADLINE_S = 90
#: Nothing begins any more: all that is left waits for an answer.
_IDLE_S = {"electricity": 1.0, "cof": 2.0}

Node = dict[str, Any]
#: Where a step stands: the numbers on the way to it, each with whether what is there runs
#: one after the other.
Place = tuple[tuple[bool, int], ...]

#: Both engines have to see that an item is the same one.
_ODD: list[Any] = [
    1.0, 1e300, -0.0, 0.1, 5e-324, 2**62, -3, True, None, "", "é\u2028\U0001f600", 'a"\\\n\x7f',
    {"b": 1, "a": [1.5, {"z": None, "é": 2}]}, [], {}, [[]],
]  # fmt: skip


class _Case:
    """What one seed makes up."""

    def __init__(self, seed: int) -> None:
        self.random = random.Random(seed)
        pick = self.random
        self._names = 0
        self.on_error = pick.choice(["fail", "fail", "continue", "break"])
        self.body = self._nodes(pick.randint(1, 3), depth=0)
        self.cap = pick.choice([None, 1, 2, 3, 8])
        self.collect = pick.choice([None, *(n["name"] for n in self.body if n["is"] in ("step", "ask"))])
        self.label = pick.random() < 0.3
        self.items = [self._item(f"i{i}") for i in range(pick.randint(1, 7))]
        self.max_iterations = pick.choice([None, None, len(self.items) + 2, max(1, len(self.items) - 1)])
        #: What runs beside the loop, or None if nothing is around it.
        self.beside = [self._nodes(pick.randint(1, 3), depth=1) for _ in range(pick.randint(1, 2))]
        self.is_in_a_group = pick.random() < 0.6

    def _item(self, name: str) -> dict[str, Any]:
        return {"id": name, "odd": self.random.choice(_ODD)}

    def _name(self) -> str:
        self._names += 1
        return f"n{self._names}"

    def _nodes(self, count: int, depth: int) -> list[Node]:
        kinds = ["step", "step", "step", "ask"] + (["group", "if", "loop"] if depth < 2 else [])
        nodes = []
        for _ in range(count):
            node: Node = {"is": self.random.choice(kinds), "name": self._name()}
            if node["is"] in ("group", "if", "loop"):
                node["in"] = self._nodes(self.random.randint(1, 2), depth + 1)
            if node["is"] in ("group", "loop"):
                node["flow"] = self.random.choice(["chain", "tree"])
            nodes.append(node)
        return nodes

    def change_items(self) -> None:
        """Another list: an item replaced, some more, or some fewer."""
        how = self.random.choice(["replace", "more", "fewer"])
        new = f"{how}{self._name()}"
        if how == "replace":
            self.items[self.random.randrange(len(self.items))] = self._item(new)
        elif how == "more":
            self.items.append(self._item(new))
        elif len(self.items) > 1:
            self.items.pop()

    def document(self) -> str:
        loop: dict[str, Any] = {
            "type": "loop", "name": "files", "flow": "tree", "on_error": self.on_error,
            "each": {"in": "input.items", "as": "it", "truncate": True},
            "body": [_written(n, "{{it.id}}") for n in self.body],
        }  # fmt: skip
        if self.cap is not None:
            loop["max_concurrency"] = self.cap
        if self.collect is not None:
            loop["collect"] = self.collect
        if self.max_iterations is not None:
            loop["max_iterations"] = self.max_iterations
        if self.label:
            loop["label"] = "of {{it.id}}"
        if self.is_in_a_group:
            groups = [
                {"type": "dynamic", "name": f"g{i}", "effects": [_written(n, "") for n in nodes]}
                for i, nodes in enumerate(self.beside)
            ]
            loop = {"type": "dynamic", "name": "all", "flow": "tree", "effects": [loop, *groups]}
        first, last = ({"is": "step", "name": name} for name in ("first", "last"))
        return json.dumps({"effects": [_written(first, ""), loop, _written(last, "")]})

    def steps(self) -> dict[str, Place]:
        """All of a run in one go, by what they are called in the log."""
        items = self.items[: self.max_iterations]
        found: dict[str, Place] = {"first-": ((True, 0),), "last-": ((True, 2),)}
        for i, item in enumerate(items):
            found.update(_places(self.body, item["id"], ((True, 1), (False, 0), (False, i))))
        if self.is_in_a_group:
            for i, nodes in enumerate(self.beside, 1):
                found.update(_places(nodes, "", ((True, 1), (False, i))))
        return found

    def loop_in(self, state: dict[str, Any]) -> dict[str, Any]:
        prime = state.get("prime", {})
        loop: dict[str, Any] = (prime.get("all", {}) if self.is_in_a_group else prime).get("files", {})
        return loop


def _written(node: Node, of: str) -> dict[str, Any]:
    name, kind = node["name"], node["is"]
    if kind == "ask":
        params: dict[str, Any] = {"question": f"{name} {of}?", "options": ["yes", "no"]}
        return {"type": "tool", "name": name, "provider": "ask", "params": params}
    if kind == "step":
        step = f"{name}-{of}"
        script = (
            f'echo "B $RUN_NO {step}" >> log; sleep 0.0$(( $$ % 5 + 2 )); test ! -e "broken-{step}" || exit 1; '
            f'echo "E $RUN_NO {step}" >> log; echo "{step}"'
        )
        params = {"command": "sh", "allowed_commands": ["sh"], "args": ["-c", script]}
        return {"type": "tool", "name": name, "provider": "shell", "params": params}
    if kind == "group":
        return {"type": "dynamic", "name": name, "flow": node["flow"], "effects": [_written(n, of) for n in node["in"]]}
    if kind == "if":
        condition = {"mode": "cel", "expr": "size(state.input.items) > 0"}
        return {"type": "if", "if": condition, "then": [_written(n, of) for n in node["in"]]}
    return {
        "type": "loop", "name": name, "flow": node["flow"],
        "each": {"in": "input.pair", "as": f"p_{name}"},
        "body": [_written(n, f"{of}.{{{{p_{name}}}}}") for n in node["in"]],
    }  # fmt: skip


def _places(nodes: list[Node], of: str, at: Place) -> Iterator[tuple[str, Place]]:
    for i, node in enumerate(nodes):
        here = (*at, (True, i))
        if node["is"] == "step":
            yield f"{node['name']}-{of}", here
        elif node["is"] == "loop":
            for j, item in enumerate(("x", "y")):
                yield from _places(node["in"], f"{of}.{item}", (*here, (node["flow"] == "chain", j)))
        elif node["is"] == "group" and node["flow"] == "tree":
            for j, branch in enumerate(node["in"]):
                yield from _places([branch], of, (*here, (False, j)))
        elif node["is"] != "ask":
            yield from _places(node["in"], of, here)


def _comes_before(a: Place, b: Place) -> bool:
    for (in_order, i), (_, j) in zip(a, b, strict=False):
        if i != j:
            return in_order and i < j
    return False


def _without_times(value: Any) -> Any:
    if isinstance(value, dict):
        if "last" in value:  # A loop with `flow: chain` that goes on leaves it where it was.
            value = {**{k: v for k, v in value.items() if k != "last"}, "last": value["last"]}
        if value.get("meta", {}).get("flow") == "tree" and "item_digests" not in value["meta"]:
            value = dict(sorted(value.items()))  # What a branch without a name still does comes last.
        return {
            k: _without_times(v)
            for k, v in value.items()
            if k not in ("created_at", "completed_at", "elapsed_s", "eta_s", "question")
        }
    if isinstance(value, list):
        return [_without_times(v) for v in value]
    return value


class _Player:
    def __init__(self, folder: Path, electricity: Path, seed: int) -> None:
        self.case = _Case(seed)
        self.random = random.Random(-seed - 1)
        self.runs = _Runs(folder, electricity)
        self.out = folder / "out.json"
        self.number = 0
        self.goes_on = False
        #: The runs that ended when nothing had happened for a while.
        self.idle: set[int] = set()
        self.answered: set[Path] = set()
        self.told: list[str] = []
        self.codes: list[int] = []

    def log(self) -> list[tuple[str, int, str]]:
        file = self.runs.work / "log"
        lines = [line.split() for line in file.read_text().splitlines()] if file.exists() else []
        return [(line[0], int(line[1]), line[2]) for line in lines if len(line) == 3]

    def _open(self) -> list[Path]:
        try:
            found = [q.parent for q in self.runs.questions.glob("*/[0-9]*/question.json")]
        except FileNotFoundError:
            return []  # One of the folders has gone meanwhile.
        return sorted(q for q in found if q not in self.answered)

    def _answer(self, question: Path) -> None:
        self.answered.add(question)
        at = "2099-01-01T00:00:00+00:00"
        written = question / ("." + "0" * 16)
        try:
            written.write_text(json.dumps({"v": 1, "answer": "yes", "from": "cof answer", "at": at}))
            written.rename(question / "answer.json")
        except FileNotFoundError:
            pass  # The run has ended.

    def play(self, engine: str, *args: str, ends: signal.Signals | None = None) -> int:
        """One run. *ends* ends it at a random moment. Its exit code."""
        self.number += 1
        self.out.unlink(missing_ok=True)
        self.goes_on = args[0] == "--resume"
        before = len(self.log())
        run = self.runs.start(engine, *args, "--out", str(self.out), RUN_NO=str(self.number))
        after = self.random.randint(1, 3 * len(self.case.items) + 2)
        waits: set[Path] = set()
        until = time.monotonic() + _DEADLINE_S
        seen, since = before, time.monotonic()
        while run.poll() is None:
            assert time.monotonic() < until, f"it didn't end: {self.log()[before:]}"
            for question in self._open():
                if question in waits:
                    continue
                if ends is not None and self.random.random() < 0.5:
                    waits.add(question)
                else:
                    self._answer(question)
                    since = time.monotonic()
            now = len(self.log())
            if ("B", self.number, "last-") in self.log():
                ends = None  # It is about to write its state.
            if now != seen:
                seen, since = now, time.monotonic()
            idle = time.monotonic() - since > _IDLE_S[engine]
            if ends is not None and (now - before >= after or (idle and (now > before or waits))):
                if idle:
                    self.idle.add(self.number)
                if ends == signal.SIGKILL and not self._is_kept():
                    ends = signal.SIGINT  # Nothing would be left.
                os.kill(run.pid, ends)
                break
            time.sleep(0.003)
        code, said = self.runs.end(run)
        self.codes.append(code)
        self.told.append(f"{engine} {' '.join(args)} -> {code} {said[-300:]}")
        return code

    def _is_kept(self) -> bool:
        """Whether a later run could go on, if this one were killed now."""
        kept = list(self.runs.questions.glob("*/state.json"))
        return bool(kept) and (self.goes_on or any(kept[0].parent.glob("[0-9]*/question.json")))

    def left(self) -> tuple[list[str], Path]:
        """How the next run goes on, and with which state."""
        if self.out.exists():
            state = self.out.with_name("saved.json")
            self.out.replace(state)
            return ["doc.yml", "--state", str(state), "--resume", "x"], state
        # A run that ended before it had begun can have left the one before it there.
        state = max(self.runs.questions.glob("*/state.json"), key=lambda file: file.stat().st_mtime)
        return ["--resume", state.parent.name], state

    def play_all(self, engines: list[str]) -> Counter[str]:
        """The whole case. What happened in it, to see that there is something of everything."""
        case, pick, work = self.case, self.random, self.runs.work
        seen: Counter[str] = Counter()
        (work / "doc.yml").write_text(case.document())
        given = work / "input.json"
        given.write_text(json.dumps({"input": {"items": case.items, "pair": ["x", "y"]}}))
        ids = [item["id"] for item in case.items]
        inside = [step for step in case.steps() if step.partition("-")[2].partition(".")[0] in ids]
        broken = set(pick.sample(inside, min(len(inside), pick.choice([0, 0, 1, 2]))))
        for step in broken:
            (work / f"broken-{step}").touch()
        how = ["doc.yml", "--state", str(given)]
        for engine in engines[:-1]:
            ends = pick.choice([signal.SIGKILL, signal.SIGKILL, signal.SIGTERM, signal.SIGINT])
            code = self.play(engine, *how, ends=ends)
            if code == 0:
                seen["ended before"] += 1
                break
            how, state = self.left()
            seen[f"{'a signal' if code < 0 or code > 128 else 'failed'}, {how[0]}"] += 1
            saved = json.loads(state.read_text())
            loop = case.loop_in(saved).get("meta", {})
            if loop.get("completed_at") and not loop.get("error"):
                continue  # The loop is over. It keeps what it has, whatever changes now.
            if how[0] == "doc.yml" and pick.random() < 0.4:
                case.change_items()
                saved["input"]["items"] = case.items
                state.write_text(json.dumps(saved))
                seen["changed list"] += 1
            # After a kill, what had failed isn't tried again.
            if case.on_error != "fail" and how[0] == "doc.yml" and pick.random() < 0.3:
                for step in broken:
                    (work / f"broken-{step}").unlink()
                broken = set()
        else:
            failed = bool(broken)
            if case.on_error == "fail":
                for step in broken:
                    (work / f"broken-{step}").unlink()
            code = self.play(engines[-1], *how)
            if code == 1 and case.on_error == "fail" and how[0] == "--resume" and failed:
                # The run ends with what had failed before the kill. Somebody tries again.
                seen["ended with a failure from before"] += 1
                code = self.play(engines[-1], *self.left()[0])
            assert code == 0
        self.check(seen)
        return seen

    def check(self, seen: Counter[str]) -> None:
        steps, log = self.case.steps(), self.log()
        begun = [(n, step) for what, n, step in log if what == "B"]
        ended = {step for what, _, step in log if what == "E"}
        for what, n, step in log:
            again = [m for m, other in begun if other == step and m > n]
            if what != "E" or not again or step not in steps:
                continue
            after = [s for m, s in begun if m < again[0] and s in steps and _comes_before(steps[step], steps[s])]
            assert not after, f"{step} ran once more, although {after} had begun"
            assert n not in self.idle, f"{step} ran once more, and had ended long before"
            seen[f"again after exit code {self.codes[n - 1]}"] += 1
        # Of a run in one go.
        (self.runs.work / "log").unlink()
        final = json.loads(self.out.read_text())
        given = self.runs.work / "input.json"
        given.write_text(json.dumps({"input": final["input"]}))
        code = self.play("electricity", "doc.yml", "--state", str(given))
        assert code == 0
        whole = {step for what, _, step in self.log() if what == "E"}
        assert whole <= ended, f"steps that didn't run: {whole - ended}"
        texts = [
            json.dumps(_without_times(state["prime"]), indent=1).splitlines()
            for state in (json.loads(self.out.read_text()), final)
        ]
        diff = list(difflib.unified_diff(*texts, "in one go", "gone on with", lineterm="", n=2))
        assert not diff, "\n".join(diff[:40])
        seen["finished"] += 1


def _play(folder: Path, electricity: Path, seed: int, engines: list[str]) -> Counter[str]:
    player = _Player(folder, electricity, seed)
    try:
        return player.play_all(engines)
    except Exception as exc:
        told = [f"seed {seed}, {engines}: {exc}", f"log {player.log()}", *player.told, player.case.document()]
        raise AssertionError("\n".join(told)) from exc
    finally:
        player.runs.close()


@pytest.mark.parametrize("seed", range(8))
def test_what_has_ended_is_not_done_again_and_the_state_is_that_of_a_whole_run(
    seed: int, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    pick = random.Random(seed)
    engines = [pick.choice(["cof", "electricity"]) for _ in range(pick.randint(2, 4))]
    _play(tmp_path, electricity_binary, seed, engines)


def _many(electricity: Path, first: int, count: int, share_of_cof: float) -> None:
    from concurrent.futures import ThreadPoolExecutor

    seen: Counter[str] = Counter()

    def one(seed: int) -> None:
        pick = random.Random(seed)
        engines = [
            "cof" if pick.random() < share_of_cof else "electricity" for _ in range(pick.randint(2, 4))
        ]
        folder = Path(tempfile.mkdtemp())
        try:
            seen.update(_play(folder, electricity, seed, engines))
        except Exception as exc:
            seen["WRONG"] += 1
            print(re.sub(r"\s*\n", "\n", str(exc))[:3000], "\n---", flush=True)
        finally:
            shutil.rmtree(folder, ignore_errors=True)

    with ThreadPoolExecutor(4) as pool:
        list(pool.map(one, range(first, first + count)))
    print(dict(seen))


if __name__ == "__main__":
    _many(Path(sys.argv[1]).absolute(), int(sys.argv[2]), int(sys.argv[3]), float(sys.argv[4]))
