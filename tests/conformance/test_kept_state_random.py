"""What ``state.json`` has when a step begins, and when nothing begins any more (#1230).

A run that has gone on once keeps its state beside its questions, and a kill leaves that
file as it is. So each step of a made-up document copies it when it begins. Another copy is
taken whenever nothing happens for a while: in the pause between two tries of a `use`, and
while only one long step still runs. Then a run goes on from each copy, and two things have
to be so:

* It does just what hadn't ended when the copy was made, in the order of the document.
* Its state at the end is that of a run in one go.

That doesn't depend on the moment of a kill, but for a step in another branch that ends
just when a copy is made: it may be done again.

Another run of a made-up document is stopped, by Ctrl-C or SIGTERM, up to three times while
some of its steps wait (#1238). The same two things have to be so when a run goes on from what
it has written with ``--out``. Everything in it is in a group with ``flow: tree``.

In some of those, branches of a group have a step of one name (``_Case._shared``). A stop leaves
nothing of the branches of such a group, and all of it begins again. A `finally:` always does,
unless its group is over. If only it has a step of the name of one in a branch, what that branch
did can be done again after some more stops.

``python -m tests.conformance.test_kept_state_random <electricity> <first seed> <how many>
<engine that is killed> <engine that goes on>`` runs more of them, and with ``stopped`` after
that, more of those that are stopped.
"""

from __future__ import annotations

import difflib
import json
import os
import random
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import _PAIRS, _Runs

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

#: Nothing has begun or ended for so long, and the state hasn't changed: nothing will, but
#: for a step that waits, or a pause that ends.
_QUIET_S = 1.0
_PAUSE_MS = 3000
_DEADLINE_S = 240

Node = dict[str, Any]


class _Case:
    """What one seed makes up, unless it is given its *nodes*. One that is *stopped* has no steps
    that fail: after a stop, a `use` counts its tries from the start."""

    def __init__(self, seed: int, *, stopped: bool = False, nodes: list[Node] | None = None) -> None:
        self.random = random.Random(seed)
        self.stopped = stopped
        self._names = 0
        self._retried = 0
        if nodes is not None:
            self.nodes = nodes
            return
        self.nodes = self._nodes(self.random.randint(2, 3), depth=0, in_while=False)
        if stopped:
            self.nodes = [{"is": "group", "name": "all", "has_name": True, "flow": "tree", "in": self.nodes}]

    def _nodes(self, count: int, depth: int, in_while: bool) -> list[Node]:
        return [self._node(depth, in_while) for _ in range(count)]

    def _shared(self, depth: int, in_while: bool) -> Node:
        """A group in which up to three branches have a step of one name, and maybe its
        `finally:`, too. If only one branch has it, the group keeps what its branches did."""
        pick = self.random
        self._names += 1
        name, same = f"n{self._names}", f"s{self._names}"
        forms = ["step", "if", "not taken"] + ([] if in_while else ["loop", "loop", "tree loop", "tree loop"])
        found: Node = {"is": pick.choice(["group", "group", "use"]), "name": name, "has_name": True, "flow": "tree"}
        found.update({"over": "each", "fails_first": False, "in": []})
        has_it = pick.choice([1, 2, 2, 2, 3])
        for i in range(has_it):
            form = pick.choice(forms)
            if form == "step":  # Two in one list can't have the same name.
                forms.remove("step")
            found["in"].append({**self._with(same, f"{same}_{i}", form), "written_over": has_it == 1})
        found["in"] += self._nodes(pick.randint(0, 1), depth + 1, in_while and found["is"] != "use")
        pick.shuffle(found["in"])
        found["shared"] = has_it > 1
        if has_it == 1 or pick.random() < 0.5:
            form = pick.choice([form for form in forms if form in ("step", "if")])
            found["finally"] = [self._with(same, f"{same}_f", form)]
        return found

    def _with(self, same: str, log: str, form: str) -> Node:
        """A branch, or a `finally:`, with a step *same*, which writes *log* into the log."""
        pick = self.random
        step: Node = {"is": "step", "name": same, "log": log, "waits": pick.random() < 0.5}
        if form == "step":
            return step
        around = [self._step() for _ in range(2)]
        inside = [*around[: pick.randint(0, 1)], step, *around[1 : pick.randint(1, 2)]]
        self._names += 1
        node: Node = {"name": f"n{self._names}", "has_name": False, "over": "each", "flow": "chain", "then": True}
        if form == "not taken":
            return {**node, "is": "if", "then": pick.random() < 0.5, "in": around[:1], "other": same}
        if form == "if":
            return {**node, "is": "if", "in": inside}
        return {**node, "is": "loop", "flow": "tree" if form == "tree loop" else "chain", "in": inside}

    def _step(self) -> Node:
        self._names += 1
        return {"is": "step", "name": f"n{self._names}", "waits": self.random.random() < 0.5}

    def _node(self, depth: int, in_while: bool) -> Node:
        pick = self.random
        if self.stopped and depth < 3 and pick.random() < 0.15:
            return self._shared(depth, in_while)
        kinds = ["step"] * (2 + 3 * depth) + (["group", "loop", "if", "use"] if depth < 3 else [])
        kind = pick.choice(kinds)
        if kind == "loop" and in_while:
            kind = "group"  # `iter.index` of the loop around it would be hidden.
        self._names += 1
        node: Node = {"is": kind, "name": f"n{self._names}"}
        if kind == "step":
            node["waits"] = pick.random() < (0.5 if self.stopped else 0.2)
            return node
        node["has_name"] = kind in ("group", "use") or pick.random() < 0.5
        node["flow"] = pick.choice(["chain", "tree"])
        node["over"] = pick.choice(["each", "while"]) if kind == "loop" and node["flow"] == "chain" else "each"
        in_while = kind != "use" and (in_while or node["over"] == "while")
        node["in"] = self._nodes(pick.randint(1, 3 if depth == 0 else 2), depth + 1, in_while)
        node["then"] = pick.random() < 0.7
        node["fails_first"] = False
        steps = list(_that_can_fail(node["in"]))
        if not self.stopped and kind == "use" and steps and self._retried < 2 and pick.random() < 0.6:
            self._retried += 1
            node["fails_first"] = True
            pick.choice(steps)["fails"] = True
        return node

    def files(self) -> dict[str, str]:
        files = {"step.sh": _STEP}
        ask = {"type": "tool", "name": "go", "provider": "ask", "params": {"question": "Go?", "options": ["yes", "no"]}}
        effects = [ask, *(_written(node, "", files) for node in self.nodes)]
        # After a stop, a `use` goes on inside only with this.
        runtime = {"runtime": {"state": {"record_children": True}}} if self.stopped else {}
        files["doc.yml"] = json.dumps({"effects": effects, **runtime})
        return files


def _that_can_fail(nodes: list[Node]) -> Iterator[Node]:
    """The steps that one more try of all *nodes* is enough for: not in a loop, where each
    pass would need one."""
    for node in nodes:
        if node["is"] == "step" and "fails" not in node:
            yield node
        elif node["is"] in ("group", "if", "use"):
            yield from _that_can_fail(node["in"])


def _groups(nodes: list[Node]) -> Iterator[Node]:
    """The groups in which two branches have a step of one name."""
    for node in nodes:
        if node.get("shared"):
            yield node
        yield from _groups([*node.get("in", []), *node.get("finally", [])])


def _names(nodes: list[Node]) -> set[str]:
    """Those that the nodes of *nodes* have in the group around them."""
    names: set[str] = set()
    for node in nodes:
        if node.get("has_name", True):
            names.add(node["name"])
        else:
            names |= _names(node["in"]) | ({node.get("other", f"{node['name']}_not")} if node["is"] == "if" else set())
    return names


#: `sh step.sh <step> [waits] [fails]`. Only the run that is killed has the folder `copies`, and
#: only those that are stopped have `stops`. Nothing kills a step of a `finally:`, which *cleans*
#: up, so when the run is `ending` it waits no more.
_STEP = """\
i=$1
if test -d copies; then
  c=copies/$i.$$
  cp log $c.before; cat "$CIRCUITRY_QUESTIONS_DIR"/*/state.json > $c.state; cp log $c.after
  mv $c.state $c.json
fi
echo "B $i" >> log
sleep 0.0$(( $$ % 5 + 1 ))
if test "$2" != - && { test -d copies || test -d stops; }; then
  n=0; while ! test -e go-$i && ! { test "$2" = cleans && test -e ending; }; do sleep 0.02; n=$((n + 1)); test $n -lt 9000 || exit 9; done
fi
if test "$3" = fails && ! grep -qx "F $i" log; then
  echo "F $i" >> log; exit 1
fi
echo "E $i" >> log
echo "$i"
"""


def _written(node: Node, of: str, files: dict[str, str], *, waits: str = "waits") -> dict[str, Any]:
    name, kind = node["name"], node["is"]
    if kind == "step":
        does = [waits if node["waits"] else "-", "fails" if node.get("fails") else "-"]
        step = f"{node.get('log', name)}{of}"
        params = {"command": "sh", "allowed_commands": ["sh"], "args": ["step.sh", step, *does]}
        return {"type": "tool", "name": name, "provider": "shell", "params": params}
    named = {"name": name} if node["has_name"] else {}
    in_use = "{{input.of}}" if kind == "use" else of
    cleanup = [_written(n, in_use, files, waits="cleans") for n in node.get("finally", [])]
    last = {"finally": cleanup} if cleanup else {}
    if kind == "group":
        effects = [_written(n, of, files) for n in node["in"]]
        return {"type": "dynamic", **named, "flow": node["flow"], "effects": effects, **last}
    if kind == "if":
        other = {"type": "yield", "name": node.get("other", f"{name}_not"), "template": "no"}
        branches = [[_written(n, of, files, waits=waits) for n in node["in"]], [other]]
        then, otherwise = branches if node["then"] else reversed(branches)
        condition = {"mode": "cel", "expr": "true" if node["then"] else "false"}
        return {"type": "if", **named, "if": condition, "then": then, "else": otherwise}
    if kind == "use":
        effects = [_written(n, in_use, files) for n in node["in"]]
        interface = {"inputs": {"of": {"type": "string"}, "pair": {"type": "array"}}}
        files[f"{name}.yml"] = json.dumps({"flow": node["flow"], "interface": interface, "effects": effects, **last})
        retries = {"retries": {"max_attempts": 2, "backoff_ms": _PAUSE_MS}} if node["fails_first"] else {}
        inputs = {"of": of, "pair": ["x", "y"]}
        return {"type": "use", **named, "path": f"{name}.yml", "inputs": inputs, **retries}
    loop: dict[str, Any] = {"type": "loop", **named, "flow": node["flow"]}
    if node["over"] == "while":
        loop.update({"while": {"mode": "cel", "expr": "state.iter.count < 2"}, "max_iterations": 5})
        of = f"{of}.{{{{iter.index}}}}"
    else:
        loop["each"] = {"in": "input.pair", "as": f"p_{name}"}
        of = f"{of}.{{{{p_{name}}}}}"
    return {**loop, "body": [_written(n, of, files) for n in node["in"]]}


@dataclass
class _Run:
    """What a run in one go does at one place: a step that runs once there, or several
    parts, one after the other or at the same time."""

    step: str | None = None
    fails: bool = False
    #: How often the step ran before.
    n: int = 0
    in_order: bool = True
    #: If it isn't done, the run that goes on begins it again as a whole.
    begins_again: bool = False
    is_use: bool = False
    #: A try of a `use` that fails, and that another one comes after.
    is_try: bool = False
    #: Two branches of the group have a step of one name.
    is_shared: bool = False
    is_finally: bool = False
    #: A branch with a step whose node the `finally:` of the group writes, too.
    is_written_over: bool = False
    parts: list[_Run] = field(default_factory=list)
    place: tuple[tuple[bool, int], ...] = ()

    def steps(self) -> Iterator[_Run]:
        if self.step is not None:
            yield self
        for part in self.parts:
            yield from part.steps()

    def put_at(self, place: tuple[tuple[bool, int], ...]) -> None:
        self.place = place
        for i, part in enumerate(self.parts):
            part.is_finally = part.is_finally or self.is_finally
            part.put_at((*place, (self.in_order, i)))


class _InOneGo:
    """All that a run in one go of the *case* does."""

    def __init__(self, case: _Case) -> None:
        self._ran: Counter[str] = Counter()
        self._has_failed: set[str] = set()
        self.all, failed = self._in_order(case.nodes, "")
        assert not failed
        self.all.put_at(())
        self.steps = list(self.all.steps())

    def _in_order(self, nodes: list[Node], of: str) -> tuple[_Run, bool]:
        run = _Run()
        for node in nodes:
            part, failed = self._run(node, of)
            run.parts.append(part)
            if failed:
                return run, True
        return run, False

    def _of_flow(self, flow: str, nodes: list[Node], of: str) -> tuple[_Run, bool]:
        if flow == "chain":
            return self._in_order(nodes, of)
        ran = [self._run(node, of) for node in nodes]
        return _Run(in_order=False, parts=[part for part, _ in ran]), any(failed for _, failed in ran)

    def _run(self, node: Node, of: str) -> tuple[_Run, bool]:
        run, failed = self._run_of(node, of)
        if "finally" in node:
            last, _ = self._in_order(node["finally"], of)
            last.is_finally = True
            run = _Run(parts=[run, last])
        run.is_shared = node.get("shared", False)
        run.is_written_over = node.get("written_over", False)
        return run, failed

    def _run_of(self, node: Node, of: str) -> tuple[_Run, bool]:
        kind = node["is"]
        if kind == "step":
            step = f"{node.get('log', node['name'])}{of}"
            fails = bool(node.get("fails")) and step not in self._has_failed
            if fails:
                self._has_failed.add(step)
            self._ran[step] += 1
            return _Run(step=step, fails=fails, n=self._ran[step] - 1), fails
        if kind == "if":
            return self._in_order(node["in"], of)
        if kind == "group":
            return self._of_flow(node["flow"], node["in"], of)
        if kind == "use":
            run, failed = self._of_flow(node["flow"], node["in"], of)
            run.is_use = True
            if not (failed and node["fails_first"]):
                return run, failed
            run.is_use, run.is_try = False, True
            again, failed = self._of_flow(node["flow"], node["in"], of)
            return _Run(parts=[run, again], is_use=True), failed
        is_tree = node["flow"] == "tree"
        loop, failed = _Run(in_order=not is_tree, begins_again=not node["has_name"]), False
        for item in ("0", "1") if node["over"] == "while" else ("x", "y"):
            part, fails = self._in_order(node["in"], f"{of}.{item}")
            loop.parts.append(part)
            failed = failed or fails
            if failed and not is_tree:
                break
        return loop, failed


def _comes_before(a: _Run, b: _Run) -> bool:
    for (in_order, i), (_, j) in zip(a.place, b.place, strict=False):
        if i != j:
            return in_order and i < j
    return False


@dataclass
class _Copy:
    name: str
    state: str
    #: The log before the state was read, and after.
    before: list[str]
    after: list[str]
    #: The step that made it, or None when nothing happened for a while.
    by: _Run | None


class _Unsure(Exception):
    """A step that fails has just done so in another branch, or the last step of a group has
    ended just when the run was stopped."""


class _Expected:
    """What a run has to do that goes on from the *copy*."""

    def __init__(self, whole: _InOneGo, copy: _Copy) -> None:
        begun, ended = _counted(copy.before, "B"), _counted(copy.after, "EF")
        had_ended = _counted(copy.before, "EF")
        #: Before the run was stopped. A `finally:` also runs after that.
        self.done_before = {id(step) for step in whole.steps if had_ended[step.step] > step.n}
        self.done = {
            id(step) for step in whole.steps
            if (had_ended if step.is_finally else ended)[step.step] > step.n
        }  # fmt: skip
        begins = [step for step in whole.steps if begun[step.step] > step.n] + ([copy.by] if copy.by else [])
        #: The state has to know of these. Of the others that are done, it can.
        self.known = {
            id(step)
            for step in whole.steps
            if id(step) in self.done and (copy.by is None or any(_comes_before(step, later) for later in begins))
        }
        self.must: list[_Run] = []
        self.may: list[_Run] = []
        #: What has failed before the copy and fails once more, because all of it begins again.
        self.fails_again: list[str] = []
        self._go_on(whole.all)

    def _failed(self, run: _Run) -> bool:
        """Whether a step in *run* has failed, and no other try was made because of it."""
        if run.is_try and self._is_over(run):
            return False
        return (run.fails and id(run) in self.done) or any(map(self._failed, run.parts))

    def _is_over(self, run: _Run) -> bool:
        return all(id(step) in self.known for step in run.steps())

    def _go_on(self, run: _Run, *, in_try: bool = False) -> None:
        """*in_try*: in a try that isn't over. A step that has failed there runs again, and
        so does all of a `use` that has failed with it: its steps leave the state then."""
        steps = list(run.steps())
        if run.is_shared and any(id(step) not in self.done_before for step in steps):
            if self._is_over(run):
                raise _Unsure
            self.must += steps
            return
        if run.is_finally:
            self.must += steps
            return
        if run.is_written_over:
            for step in steps:
                (self.may if id(step) in self.done else self.must).append(step)
            return
        if in_try and self._failed(run):
            if any(step.fails and id(step) in self.done - self.known for step in steps):
                raise _Unsure
            if run.step is not None or (
                (run.is_use or run.begins_again) and all(id(step) in self.done for step in steps)
            ):
                if not self._is_over(run):
                    raise _Unsure
                self.must += steps
                self.fails_again += [step.step or "" for step in steps if step.fails]
                return
        elif self._is_over(run) and not any(part.is_written_over for part in run.parts):
            return
        if run.begins_again and any(id(step) in self.done for step in steps):
            again = [step.step or "" for step in steps if step.fails and id(step) in self.done]
            if all(id(step) in self.done for step in steps):
                self.may += steps
                if again:
                    raise _Unsure
            else:
                self.must += steps
                self.fails_again += again
        elif run.step is not None:
            if id(run) in self.done:
                if run.fails:
                    raise _Unsure
                self.may.append(run)
            else:
                self.must.append(run)
        else:
            for part in run.parts:
                self._go_on(part, in_try=in_try or run.is_try)


def _counted(log: list[str], what: str) -> Counter[str]:
    return Counter(line[2:] for line in log if line[0] in what)


def _comparable(value: Any) -> Any:
    if isinstance(value, dict):
        # `writes` and `n` count each time that a step has begun, also in the run that was killed.
        times = ("created_at", "completed_at", "elapsed_s", "eta_s", "question", "writes", "n")
        return {k: _comparable(v) for k, v in value.items() if k not in times}
    if isinstance(value, list):
        return [_comparable(v) for v in value]
    if isinstance(value, str) and "failed in parallel" in value:  # In the order in which they did.
        return sorted(re.sub(r"\[\d+\] ", "", line).strip() for line in value.splitlines())
    return value


class _Player:
    def __init__(self, folder: Path, electricity: Path, case: _Case, *, stop_at: str | None = None) -> None:
        self.case = case
        self.stop_at = stop_at
        self.whole = _InOneGo(self.case)
        self.files = self.case.files()
        self.electricity = electricity
        self.folder = folder
        self.runs = _Runs(folder, electricity)
        self.copies: list[_Copy] = []
        self.seen: Counter[str] = Counter()
        self.about: dict[str, Any] = {}

    def _write_files(self, work: Path) -> None:
        for name, text in self.files.items():
            (work / name).write_text(text)
        (work / "input.json").write_text(json.dumps({"input": {"pair": ["x", "y"]}}))

    def _asked_and_killed(self, runs: _Runs) -> None:
        """The run dies at the question, so that the next one goes on."""
        self._write_files(runs.work)
        (runs.work / "log").touch()
        run = runs.start("electricity", "doc.yml", "--state", "input.json")
        runs.asked()
        runs.dies(run)
        runs.answer("yes")

    def play(self, engine: str) -> None:
        """One run through, in which the copies are made."""
        runs = self.runs
        self._asked_and_killed(runs)
        (runs.work / "copies").mkdir()
        # On stdout, a long state would fill the pipe, and nobody reads there before the end.
        run = runs.start(engine, "--resume", runs.folder().name, "--out", "played.json")
        until, since = time.monotonic() + _DEADLINE_S, time.monotonic()
        seen: Any = None
        held: set[str] = set()
        has_copy = False
        while run.poll() is None:
            assert time.monotonic() < until, f"it didn't end: {self._log()}"
            time.sleep(0.01)
            try:
                # The run that goes on has a folder of its own.
                [file] = runs.questions.glob("*/state.json")
                now = (len(self._log()), file.stat().st_mtime_ns)
                self.about = json.loads(file.with_name("run.json").read_text())
            except (FileNotFoundError, ValueError):
                continue
            if now != seen:
                seen, since, has_copy = now, time.monotonic(), False
                continue
            if time.monotonic() - since < _QUIET_S or not now[0]:
                continue
            if not has_copy:
                has_copy = True
                log = self._log()
                self.copies.append(_Copy(f"quiet-{len(self.copies)}", file.read_text(), log, log, None))
                assert log == self._log()
                self.seen["when nothing begins"] += 1
            begun, ended = _counted(self._log(), "B"), _counted(self._log(), "EF")
            waits = sorted(step for step in begun if begun[step] > ended[step] and step not in held)
            if waits:
                step = self.case.random.choice(waits)
                held.add(step)
                (runs.work / f"go-{step}").touch()
                since = time.monotonic()
        code, said = runs.end(run)
        assert code == 0, said
        assert "continues" in self.about
        self._read_copies()

    def _log(self) -> list[str]:
        return (self.runs.work / "log").read_text().splitlines()

    def _read_copies(self) -> None:
        for file in sorted((self.runs.work / "copies").glob("*.json")):
            name, state = file.name.removesuffix(".json"), file.read_text()
            before, after = (file.with_name(f"{name}.{when}").read_text().splitlines() for when in ("before", "after"))
            step = name.rpartition(".")[0]
            n = _counted(before, "B")[step]
            [by] = [each for each in self.whole.steps if (each.step, each.n) == (step, n)]
            self.copies.append(_Copy(name, state, before, after, by))
            self.seen["when a step begins"] += 1

    def _stops(self, run: subprocess.Popen[str], ends: signal.Signals, before: int) -> list[str] | None:
        """Lets the waiting steps of *run* go, one after the other, and stops it when nothing else
        goes on: at some moment, or when the step *stop_at* waits. Gives the log of then, or
        None if it ended before. The log had *before* lines when it was started."""
        until, since = time.monotonic() + _DEADLINE_S, time.monotonic()
        seen = before
        stops = (self.runs.work / "stops").exists()  # Not the last run: nothing waits in it.
        while run.poll() is None:
            assert time.monotonic() < until, f"it didn't end: {self._log()}"
            time.sleep(0.01)
            log = self._log()
            if len(log) != seen:
                seen, since = len(log), time.monotonic()
            # `cof` takes a while to begin.
            if not stops or time.monotonic() - since < _QUIET_S or seen == before:
                continue
            open_ones = _counted(log, "B") - _counted(log, "EF")
            waits = sorted(step for step in open_ones if not (self.runs.work / f"go-{step}").exists())
            if not waits:
                continue
            if self.stop_at in waits if self.stop_at else self.case.random.random() < 0.5:
                run.send_signal(ends)
                if "cleans" in "".join(self.files.values()):
                    time.sleep(1)  # It has the signal before a `finally:` goes on.
                    (self.runs.work / "ending").touch()
                return log
            (self.runs.work / f"go-{self.case.random.choice(waits)}").touch()
            since = time.monotonic()
        return None

    def is_stopped_and_goes_on(self, engines: list[str], final: Any) -> None:
        """Each of the *engines* goes on with what the one before it has left."""
        work, pick = self.runs.work, self.case.random
        self._write_files(work)
        (work / "answers.json").write_text('{"prime.go": "yes"}')
        (work / "log").touch()
        (work / "stops").mkdir()
        given = ["--state", "input.json", "--answers", "answers.json"]
        expected: _Expected | None = None
        for i, engine in enumerate(engines):
            if i == len(engines) - 1:
                (work / "stops").rmdir()  # It gets to the end.
            kept = self._log()
            run = self.runs.start(engine, "doc.yml", *given, "--out", "out.json")
            ends = pick.choice([signal.SIGINT, signal.SIGTERM])
            log_then = self._stops(run, ends, len(kept))
            has_stopped = log_then is not None
            code, said = self.runs.end(run)
            lines = self._log()[len(kept) :]
            assert code == ({signal.SIGINT: 130, signal.SIGTERM: 143}[ends] if has_stopped else 0), f"{said}\n{lines}"
            if expected is not None:
                self.check(expected, lines, whole=not has_stopped)
                self.seen["gone on with"] += 1
            if log_then is None:
                self.seen["ended before"] += expected is None
                break
            self.seen[f"stopped by {ends.name}"] += 1
            # What was done, and was cut off when it was done again, isn't done.
            cut_off = _counted(lines, "B") - _counted(lines, "EF")
            log, log_then = ([line for line in each if line[2:] not in cut_off] for each in (self._log(), log_then))
            state = (work / "out.json").read_text()
            self._keeps_nothing_of_shared_names(json.loads(state)["prime"])
            try:
                expected = _Expected(self.whole, _Copy("stopped", state, log_then, log, None))
            except _Unsure:
                self.seen["not sure"] += 1
                return
            for file in (*work.glob("go-*"), work / "ending"):
                file.unlink(missing_ok=True)
            # What has to be done again counts as not done.
            again = {step.step for step in expected.must}
            self.seen["began again as a whole"] += len({id(step) for step in expected.must} & expected.done)
            (work / "log").write_text("".join(f"{line}\n" for line in log if line[2:] not in again))
            (work / "stopped.json").write_text(state)
            given = ["--state", "stopped.json", "--resume", "it", "--answers", "answers.json"]
        state = _comparable(json.loads((work / "out.json").read_text())["prime"])
        self._is_same(final, state)

    def _keeps_nothing_of_shared_names(self, state: Any) -> None:
        """No group in *state* that was stopped and has such names has anything of its branches."""
        groups = {node["name"]: node for node in _groups(self.case.nodes)}
        below = [state]
        while below:
            for name, node in below.pop().items():
                if name in ("value", "meta") or not isinstance(node, dict):
                    continue
                below.append(node)
                meta = node.get("meta", {})
                if name not in groups or (meta.get("completed_at") and not meta.get("error")):
                    continue
                branches, cleanup = (_names(groups[name].get(part, [])) for part in ("in", "finally"))
                left = [name for name in branches - cleanup if name in node]
                assert not left, f"stopped, and {name} has kept {left}"
                self.seen["groups with a shared name that were stopped"] += 1

    def final_state(self) -> Any:
        """That of a run in one go."""
        folder = self.folder / "whole"
        folder.mkdir()
        self._write_files(folder)
        (folder / "log").touch()
        (folder / "answers.json").write_text('{"prime.go": "yes"}')
        given = ("doc.yml", "--state", "input.json", "--answers", "answers.json", "--out", "out.json")
        code, said = self.runs.end(self.runs.start("electricity", *given, cwd=folder))
        assert code == 0, said
        ended = Counter((folder / "log").read_text().splitlines())
        assert ended == Counter(f"{what} {step.step}" for step in self.whole.steps for what in ("B", "F" if step.fails else "E"))
        return _comparable(json.loads((folder / "out.json").read_text())["prime"])

    def goes_on(self, copy: _Copy, engine: str, final: Any) -> None:
        """As if the run had been killed when *copy* was made."""
        try:
            expected = _Expected(self.whole, copy)
        except _Unsure:
            self.seen["not sure"] += 1
            return
        folder = self.folder / copy.name
        work, kept = folder / "work", folder / "questions" / str(self.about["run_id"])
        work.mkdir(parents=True)
        for each in (kept.parent, kept):
            each.mkdir(mode=0o700)
        self._write_files(work)
        log = [line for line in copy.after if line[2:] not in expected.fails_again or line[0] != "F"]
        (work / "log").write_text("".join(f"{line}\n" for line in log))
        (kept / "run.json").write_text(json.dumps({**self.about, "cwd": str(work)}))
        (kept / "state.json").write_text(copy.state)
        (kept / "lock").touch(mode=0o600)
        run = self.runs.start(
            engine, "--resume", kept.name, "--out", str(folder / "out.json"), cwd=work,
            CIRCUITRY_QUESTIONS_DIR=str(kept.parent),
        )  # fmt: skip
        code, said = self.runs.end(run)
        lines = (work / "log").read_text().splitlines()[len(log) :]
        assert code == 0, f"{said}\n{lines}"
        self.check(expected, lines)
        state = _comparable(json.loads((folder / "out.json").read_text())["prime"])
        self._is_same(final, state)
        self.seen["gone on with"] += 1
        self.seen["done again"] += len([line for line in lines if line[0] in "EF"]) - len(expected.must)
        self.seen["began again as a whole"] += len({id(step) for step in expected.must} & expected.done)
        shutil.rmtree(folder)

    def _is_same(self, final: Any, state: Any) -> None:
        texts = [json.dumps(each, indent=1, sort_keys=True).splitlines() for each in (final, state)]
        diff = list(difflib.unified_diff(*texts, "in one go", "gone on with", lineterm="", n=3))
        assert not diff, "\n".join(diff[:40])

    def check(self, expected: _Expected, lines: list[str], *, whole: bool = True) -> None:
        """*whole*: the run has come to its end."""
        ran = _counted(lines, "EF")
        must = Counter(step.step for step in expected.must)
        may = Counter(step.step for step in expected.may)
        again = ran - must - may
        assert not again, f"done, and done again: {sorted(again)}"
        if not whole:
            return
        assert not must - ran, f"not done: {sorted(must - ran)}"
        # Which time of a step this is: its last ones.
        found: list[tuple[int, int, _Run]] = []
        for name in ran:
            begins = [i for i, line in enumerate(lines) if line == f"B {name}"]
            ends = [i for i, line in enumerate(lines) if line in (f"E {name}", f"F {name}")]
            steps = [step for step in self.whole.steps if step.step == name]
            found += zip(begins, ends, steps[-len(begins) :], strict=True)
        for begin, _, step in found:
            for _, end, other in found:
                if _comes_before(other, step):
                    assert end < begin, f"{step.step} began before {other.step} had ended"


def _play(folder: Path, electricity: Path, seed: int, killed: str, goes_on: str, *, stopped: bool = False) -> Counter[str]:
    player = _Player(folder, electricity, _Case(seed, stopped=stopped))
    copy: _Copy | None = None
    try:
        final = player.final_state()
        if stopped:
            engines = [killed, goes_on] * 2
            player.is_stopped_and_goes_on(engines[: player.case.random.randint(2, 4)], final)
            player.seen["documents"] += 1
            return player.seen
        player.play(killed)
        for copy in player.copies:
            player.goes_on(copy, goes_on, final)
        player.seen["documents"] += 1
        return player.seen
    except Exception as exc:
        where = f"copy {copy.name}, made after {copy.after}" if copy else f"no copy, log {player.runs.log()}"
        told = [f"seed {seed}, {killed} killed, {goes_on} goes on, {where}: {exc!r}", str(exc)]
        raise AssertionError("\n".join([*told, *(f"{name}: {text}" for name, text in player.files.items() if name != "step.sh")])) from exc
    finally:
        player.runs.close()


@pytest.mark.parametrize(
    ("seed", "killed", "goes_on"),
    [
        (0, "electricity", "electricity"),
        (1, "cof", "cof"),
        (2, "cof", "electricity"),
        (3, "electricity", "cof"),
        (14, "electricity", "cof"),  # An `if` without a name goes on in a branch.
        (17, "cof", "electricity"),  # The last thing before a pause is what a branch did.
        (27, "cof", "cof"),
        (1084, "electricity", "electricity"),  # So is the record of an `if` in a used `flow: tree`.
    ],
)
def test_a_run_goes_on_from_what_is_saved_when_a_step_begins(
    seed: int, killed: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    _play(tmp_path, electricity_binary, seed, killed, goes_on)


@pytest.mark.parametrize("seed", range(4))
@pytest.mark.parametrize(("stopped", "goes_on"), _PAIRS)
def test_a_run_goes_on_from_what_it_has_when_it_is_stopped(
    seed: int, stopped: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    _play(tmp_path, electricity_binary, seed, stopped, goes_on, stopped=True)


def _plain(name: str, log: str, *, waits: bool = False) -> Node:
    return {"is": "step", "name": name, "log": log, "waits": waits}


def _loop(*nodes: Node) -> Node:
    return {"is": "loop", "name": "l", "has_name": False, "flow": "chain", "over": "each", "in": list(nodes)}


#: The branches of a group, and the step in which it is stopped.
_SHARED = {
    # The second pass finds the node of the first one, and that is of the same branch.
    "a loop has ended, and a later branch is cut off": (
        [_loop(_plain("same", "quick")), _plain("same", "slow", waits=True)], "slow",
    ),
    "a later branch has ended, and a loop is cut off in its second pass": (
        [_loop(_plain("prep", "prep", waits=True), _plain("same", "quick")), _plain("same", "other")], "prep.y",
    ),
}  # fmt: skip


@pytest.mark.parametrize("what", _SHARED)
@pytest.mark.parametrize(("stopped", "goes_on"), _PAIRS)
def test_a_group_with_a_name_in_two_branches_begins_again(
    what: str, stopped: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    branches, stop_at = _SHARED[what]
    group: Node = {"is": "group", "name": "all", "has_name": True, "flow": "tree", "in": branches, "shared": True}
    player = _Player(tmp_path, electricity_binary, _Case(0, stopped=True, nodes=[group]), stop_at=stop_at)
    try:
        player.is_stopped_and_goes_on([stopped, goes_on], player.final_state())
        assert player.seen["gone on with"] == 1
    finally:
        player.runs.close()


def _many(electricity: Path, first: int, count: int, killed: str, goes_on: str, *more: str) -> int:
    from concurrent.futures import ThreadPoolExecutor

    seen: Counter[str] = Counter()

    def one(seed: int) -> None:
        folder = Path(tempfile.mkdtemp())
        try:
            seen.update(_play(folder, electricity, seed, killed, goes_on, stopped="stopped" in more))
        except Exception as exc:
            seen["WRONG"] += 1
            print(str(exc)[:3500], "\n---", flush=True)
        finally:
            shutil.rmtree(folder, ignore_errors=True)

    with ThreadPoolExecutor(int(os.environ.get("AT_ONCE", "6"))) as pool:
        list(pool.map(one, range(first, first + count)))
    print(f"{killed} killed, {goes_on} goes on: {dict(seen)}")
    return seen["WRONG"]


if __name__ == "__main__":
    sys.exit(min(1, _many(Path(sys.argv[1]).absolute(), int(sys.argv[2]), int(sys.argv[3]), *sys.argv[4:7])))
