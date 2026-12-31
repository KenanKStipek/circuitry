"""What ``state.json`` has when a step begins, and when nothing begins any more (#1230).

A run that has gone on once keeps its state beside its questions, and a kill leaves that
file as it is. So each step of a made-up document copies it when it begins. Another copy is
taken whenever nothing happens for a while: in the pause between two tries of a `use`, and
while only one long step still runs. Then a run goes on from each copy, and two things have
to be so:

* It does just what hadn't ended when the copy was made, in the order of the document. What had
  failed has ended, too (#1258): nobody has asked for another try.
* Its state at the end is that of a run in one go, and so are its error and its exit code.

That doesn't depend on the moment of a kill, but for a step in another branch that ends
just when a copy is made: it may be done again.

Another run of a made-up document is stopped, by Ctrl-C or SIGTERM, up to three times while
some of its steps wait (#1238). The same two things have to be so when a run goes on from what
it has written with ``--out``. Everything in it is in a group with ``flow: tree``.

A third kind of document has steps that fail once or twice, each time with the run. The next
run goes on from what that one has written, until one gets to the end.

A fourth one runs with another list first. The run that goes on has the right one, and does everything
again, because the first step had failed (#1276).

Many steps read what another step has left, or what they themselves had left in the pass before, and
there are conditions that depend on it (#1273). So a run that finds something of the run before it
that a run in one go wouldn't find has another state at the end, or does other steps.

In all of them, branches of a group can have a step of one name (``_Case._shared``). As long as the
group isn't over, those branches begin again, and only those. A `finally:` always does after a stop
or a failure, unless its group is over. After a kill, it only does from the first step on whose name
is also that of one in the group, or that has no name. If only the `finally:` has a step of the name
of one in a branch, what that branch did can be done again after some more stops.

``python -m tests.conformance.test_kept_state_random <electricity> <first seed> <how many>
<engine that is killed> <engine that goes on>`` runs more of them, and with ``stopped``,
``failed`` or ``changed`` after that, more of the others.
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

#: How often a step fails that never works.
_ALWAYS = 99
#: The question of an `if` that can't be answered.
_BAD_QUESTION = "state.prime.nothing.here > 1"

Node = dict[str, Any]


class _Case:
    """What one seed makes up, unless it is given its *nodes*. *how* its run ends: it is "killed",
    "stopped" or has "failed", or the next one has a "changed" list. Only one that is killed has a `use` that tries again: after a stop
    or a failure, it counts its tries from the start. *shares*: some branches share a name."""

    def __init__(
        self, seed: int, how: str = "killed", *, shares: bool = True, nodes: list[Node] | None = None
    ) -> None:
        self.random = random.Random(seed)
        self.how = how
        self.shares = shares
        self._names = 0
        self._retried = 0
        #: What the state that the run begins with has in the place of some steps in loops.
        self.given: dict[str, Any] = {}
        if nodes is not None:
            self.nodes = nodes
            return
        self.nodes = self._nodes(self.random.randint(2, 3), depth=0, in_while=False)
        if how in ("failed", "changed"):
            steps = list(_steps(self.nodes))
            for step in self.random.sample(steps, min(len(steps), self.random.randint(1, 3))):
                step["breaks"] = self.random.randint(1, 2)
        if how == "killed":
            self._let_some_fail(self.nodes, in_while=False)
        else:
            self.nodes = [{"is": "group", "name": "all", "has_name": True, "flow": "tree", "in": self.nodes}]
        # Once a loop has ended, the state doesn't say any more what was there before its first
        # pass. Only with a changed list does such a loop run again.
        self._let_read(self.nodes, "chain", (), [], can_give=how != "changed")
        if how == "changed":
            # It fails the first time, and after it nothing is kept.
            first = {"is": "step", "name": "first", "waits": False, "breaks": 1, "on_error": "skip"}
            self.nodes.insert(0, first)

    def _let_read(
        self, nodes: list[Node], flow: str, path: tuple[str, ...] | None, seen: list[str], *, can_give: bool = False
    ) -> None:
        """Steps that read what another one has left, or they themselves in the pass before, and
        conditions that depend on it. No branch reads what is in another one. *path*: that of the
        group, if no pass is in it. *seen*: the steps before *nodes*. The state that the run begins
        with *can give* values in the place of these *nodes*."""
        pick = self.random
        for i, node in enumerate(nodes):
            kind, name, inside = node["is"], node["name"], node.get("in", [])
            has_name = node.get("has_name", True)
            if flow == "chain":
                before = [*seen, *(each for other in nodes[:i] for each in _names_in(other))]
                after = [other["name"] for other in nodes[i + 1 :] if other["is"] == "step"]
            else:
                before, after = seen, []
            within = path
            if path is not None and has_name:
                within = (*path, name)
            if kind == "step":
                if before and "read_by_a_loop" not in node and pick.random() < 0.6:
                    node["reads"] = pick.choice(before[-4:])
            elif kind == "if":
                if path is not None and after and "asks_badly" not in node and pick.random() < 0.6:
                    node["if_new"] = [*path, pick.choice(after)]
                self._let_read(inside, "chain", within, before)
            elif kind == "loop":
                is_open = node["flow"] == "chain" and not has_name
                body = _names_in(node) if is_open else []
                plain = [each for each in inside if each["is"] == "step" and not {"fails", "log"} & each.keys()]
                can_ask = is_open and path is not None and node.get("on_error") != "continue" and "sharing" not in node
                if can_ask and plain and node["over"] == "while" and pick.random() < 0.8:
                    says = pick.choice(plain)
                    says["read_by_a_loop"] = True
                    node["until"] = [*path, says["name"]]
                if is_open and can_give:
                    self.given.update({each: {"value": f"given {each}"} for each in body if pick.random() < 0.3})
                self._let_read(inside, "chain", path if is_open else None, [*before, *body])
            else:
                begins = [] if kind == "use" else before
                in_all = name == "all"
                self._let_read(inside, node["flow"], () if kind == "use" else within, begins, can_give=in_all and self.how != "changed")
                own = [each for other in inside for each in _names_in(other)]
                self._let_read(node.get("finally", []), "chain", None, [*begins, *own])

    def _let_some_fail(self, nodes: list[Node], in_while: bool) -> None:
        """Steps that fail each time, and what passes over a failure: a step of any kind. An `if`
        only does so if its question can't be answered. Some groups get a `finally:`."""
        pick = self.random
        for node in nodes:
            kind = node["is"]
            inside = node.get("in", [])
            inner = kind != "use" and (in_while or node.get("over") == "while")
            self._let_some_fail(inside, inner)
            if kind in ("group", "use") and "finally" not in node and pick.random() < 0.3:
                node["finally"] = self._nodes(pick.randint(1, 2), 2, inner)
            self._let_some_fail(node.get("finally", []), inner)
            passes = ["continue", "break"] if kind == "loop" else ["skip", "continue"]
            if kind == "step" and "fails" not in node and pick.random() < 0.2:
                node["fails"] = _ALWAYS
                node["on_error"] = pick.choice([*passes, *passes, "fail"])
            elif kind == "if" and node["then"] and pick.random() < 0.2:
                node["on_error"] = pick.choice(passes)
                node["asks_badly"] = True
            elif kind != "if" and pick.random() < 0.5:
                node["on_error"] = pick.choice(passes)

    def _nodes(self, count: int, depth: int, in_while: bool) -> list[Node]:
        return [self._node(depth, in_while) for _ in range(count)]

    def _shared(self, depth: int, in_while: bool) -> Node:
        """A group in which up to three branches have a step of one name, and maybe its
        `finally:`, too."""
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
            of_name = {"written_over": has_it == 1, "sharing": has_it > 1}
            found["in"].append({**self._with(same, f"{same}_{i}", form), **of_name})
        found["in"] += self._nodes(pick.randint(0, 1), depth + 1, in_while and found["is"] != "use")
        pick.shuffle(found["in"])
        found["shared"] = has_it > 1
        if has_it == 1 or pick.random() < 0.5:
            form = pick.choice([form for form in forms if form in ("step", "if")])
            found["finally"] = [{**self._with(same, f"{same}_f", form), "unsure": True}]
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

    def _in_the_same_nodes(self, depth: int) -> Node:
        """A loop without a name whose passes run in turn: each finds the nodes of the one before."""
        self._names += 1
        node: Node = {"is": "loop", "name": f"n{self._names}", "has_name": False, "flow": "chain", "then": True}
        node["over"] = self.random.choice(["each", "while", "while"])
        is_while = node["over"] == "while"
        node["in"] = [*self._nodes(self.random.randint(0, 2), depth + 1, is_while), self._step(), self._step()]
        return node

    def _step(self) -> Node:
        self._names += 1
        return {"is": "step", "name": f"n{self._names}", "waits": self.random.random() < 0.5}

    def _node(self, depth: int, in_while: bool) -> Node:
        pick = self.random
        if self.shares and depth < 3 and pick.random() < 0.15:
            return self._shared(depth, in_while)
        if self.shares and depth < 3 and not in_while and pick.random() < 0.2:
            return self._in_the_same_nodes(depth)
        kinds = ["step"] * (2 + 3 * depth) + (["group", "loop", "if", "use"] if depth < 3 else [])
        kind = pick.choice(kinds)
        if kind == "loop" and in_while:
            kind = "group"  # `iter.index` of the loop around it would be hidden.
        self._names += 1
        node: Node = {"is": kind, "name": f"n{self._names}"}
        if kind == "step":
            node["waits"] = pick.random() < (0.2 if self.how == "killed" else 0.5)
            return node
        node["has_name"] = kind in ("group", "use") or pick.random() < 0.5
        node["flow"] = pick.choice(["chain", "tree"])
        node["over"] = pick.choice(["each", "while"]) if kind == "loop" and node["flow"] == "chain" else "each"
        in_while = kind != "use" and (in_while or node["over"] == "while")
        node["in"] = self._nodes(pick.randint(1, 3 if depth == 0 else 2), depth + 1, in_while)
        node["then"] = pick.random() < 0.7
        node["stop_on_error"] = self.how == "failed" and pick.random() < 0.3
        node["fails_first"] = False
        steps = list(_that_can_fail(node["in"]))
        if self.how == "killed" and kind == "use" and steps and self._retried < 2 and pick.random() < 0.6:
            self._retried += 1
            node["fails_first"] = True
            pick.choice(steps)["fails"] = 1
        return node

    def files(self) -> dict[str, str]:
        files = {"step.sh": _STEP}
        ask = {"type": "tool", "name": "go", "provider": "ask", "params": {"question": "Go?", "options": ["yes", "no"]}}
        effects = [ask, *(_written(node, "", files) for node in self.nodes)]
        # After a stop or a failure, a `use` goes on inside only with this.
        runtime = {"runtime": {"state": {"record_children": True}}} if self.how != "killed" else {}
        files["doc.yml"] = json.dumps({"effects": effects, **runtime})
        return files


def _names_in(node: Node) -> list[str]:
    """The steps that write into the group that *node* is in."""
    if node["is"] == "step":
        return [node["name"]]
    if node["has_name"]:
        return []
    return [name for each in node["in"] for name in _names_in(each)]


def _that_can_fail(nodes: list[Node]) -> Iterator[Node]:
    """The steps that one more try of all *nodes* is enough for: not in a loop, where each
    pass would need one."""
    for node in nodes:
        if node["is"] == "step" and "fails" not in node:
            yield node
        elif node["is"] in ("group", "if", "use") and "shared" not in node:
            yield from _that_can_fail(node["in"])


def _steps(nodes: list[Node]) -> Iterator[Node]:
    """All steps but those of a `finally:`."""
    for node in nodes:
        if node["is"] == "step":
            yield node
        yield from _steps(node.get("in", []))


#: `sh step.sh <step> [waits] [how often it fails] [what it has read]`. Only the run that is killed has the folder `copies`, and
#: only those that are stopped have `stops`; in those that fail, `takes-a-while`, the steps that would
#: wait take longer, so that branches end in any order. Nothing kills a step of a `finally:`, which *cleans*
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
if test "$2" != - && test -d takes-a-while; then sleep 0.$(( $$ % 5 )); fi
if test "$(grep -cx "F $i" log)" -lt "$3"; then
  echo "F $i" >> log; exit 1
fi
echo "E $i" >> log
if test $# -gt 3; then i="$i, after $(printf %s "$4" | cksum | cut -d ' ' -f 1)"; fi
printf %s "$i"
"""


def _in_cel(of: str) -> str:
    """The template *of* as an expression."""
    texts = [text for text in re.split(r"(\{\{.*?\}\})", of) if text]
    return " + ".join(f"state.{text[2:-2]}" if text[0] == "{" else f"'{text}'" for text in texts)


def _written(node: Node, of: str, files: dict[str, str], *, waits: str = "waits") -> dict[str, Any]:
    name, kind = node["name"], node["is"]
    on_error = {"on_error": node["on_error"]} if "on_error" in node else {}
    if kind == "step":
        does = [waits if node["waits"] else "-", str(node.get("breaks", node.get("fails", 0)))]
        step = f"{node.get('log', name)}{of}"
        reads = [f"{{{{{node['reads']}.value}}}}"] if "reads" in node else []
        params = {"command": "sh", "allowed_commands": ["sh"], "args": ["step.sh", step, *does, *reads]}
        return {"type": "tool", "name": name, **on_error, "provider": "shell", "params": params}
    named = {**({"name": name} if node["has_name"] else {}), **on_error}
    in_use = "{{input.of}}" if kind == "use" else of
    cleanup = [_written(n, in_use, files, waits="cleans") for n in node.get("finally", [])]
    last = {"finally": cleanup} if cleanup else {}
    if kind == "group":
        effects = [_written(n, of, files) for n in node["in"]]
        stops = {"stop_on_error": True} if node.get("stop_on_error") and node["flow"] == "tree" else {}
        return {"type": "dynamic", **named, "flow": node["flow"], **stops, "effects": effects, **last}
    if kind == "if":
        other = {"type": "yield", "name": node.get("other", f"{name}_not"), "template": "no"}
        branches = [[_written(n, of, files, waits=waits) for n in node["in"]], [other]]
        then, otherwise = branches if node["then"] else reversed(branches)
        condition: dict[str, Any] = {"mode": "cel", "expr": f"size(state.input.pair) {'==' if node['then'] else '!='} 2"}
        if node.get("asks_badly"):  # Then it takes its `else`, or neither.
            then, otherwise = otherwise, then
            condition = {"mode": "cel", "expr": _BAD_QUESTION, "strict": True}
        if "if_new" in node:
            is_there = f"has(state.prime.{'.'.join(node['if_new'])})"
            condition["expr"] = f"!{is_there}" if node["then"] else is_there
        return {"type": "if", **named, "if": condition, "then": then, "else": otherwise}
    if kind == "use":
        effects = [_written(n, in_use, files) for n in node["in"]]
        interface = {"inputs": {"of": {"type": "string"}, "pair": {"type": "array"}}}
        files[f"{name}.yml"] = json.dumps({"flow": node["flow"], "interface": interface, "effects": effects, **last})
        retries = {"retries": {"max_attempts": 2, "backoff_ms": _PAUSE_MS}} if node["fails_first"] else {}
        inputs = {"of": of, "pair": {"from": "input.pair"}}
        return {"type": "use", **named, "path": f"{name}.yml", "inputs": inputs, **retries}
    loop: dict[str, Any] = {"type": "loop", **named, "flow": node["flow"]}
    if node["over"] == "while":
        expr = "state.iter.count < 2"
        if "until" in node:
            says = f"state.prime.{'.'.join(node['until'])}"
            expr = f"!has({says}) || !string({says}.value).startsWith({_in_cel(node['until'][-1] + of + '.1')})"
        loop.update({"while": {"mode": "cel", "expr": expr}, "max_iterations": 5})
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
    #: The next time, it works.
    fails_once: bool = False
    #: How often the run fails with it.
    breaks: int = 0
    #: How often the step ran before.
    n: int = 0
    in_order: bool = True
    #: If it isn't done, the run that goes on begins it again as a whole.
    begins_again: bool = False
    #: Two branches of the group have a step of one name.
    is_shared: bool = False
    #: One of those branches.
    is_sharing: bool = False
    #: In a `finally:`, or one itself.
    is_finally: bool = False
    is_cleanup: bool = False
    #: In a `finally:`, a step whose name is also that of one in the group.
    is_unsure: bool = False
    #: It has no name: in a `finally:`, nothing says what it did.
    is_unnamed: bool = False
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
        #: The names of the steps that have a node.
        self._there = set(case.given)
        self.all, self.fails = self._in_order(case.nodes, "")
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
        run.is_sharing = node.get("sharing", False)
        run.is_written_over = node.get("written_over", False)
        run.is_unsure = node.get("unsure", False)
        run.is_unnamed = not node.get("has_name", True)
        return run, failed and (node["is"] == "if" or node.get("on_error", "fail") == "fail")

    def _run_of(self, node: Node, of: str) -> tuple[_Run, bool]:
        kind = node["is"]
        if kind == "step":
            self._there.add(node["name"])
            step = f"{node.get('log', node['name'])}{of}"
            once = node.get("fails") == 1
            fails = bool(node.get("fails")) and not (once and step in self._has_failed)
            if fails:
                self._has_failed.add(step)
            self._ran[step] += 1
            n = self._ran[step] - 1
            return _Run(step=step, fails=fails, fails_once=fails and once, breaks=node.get("breaks", 0), n=n), fails
        if kind == "if":
            if node.get("asks_badly") and node["on_error"] == "skip":
                return _Run(), False
            if "if_new" in node and node["if_new"][-1] in self._there:
                return _Run(), False
            return self._in_order(node["in"], of)
        if kind == "group":
            return self._group(node, of)
        if kind == "use":
            run, failed = self._group(node, of)
            if not (failed and node["fails_first"]):
                return run, failed
            again, failed = self._group(node, of)
            return _Run(parts=[run, again]), failed
        is_tree = node["flow"] == "tree"
        loop, failed = _Run(in_order=not is_tree, begins_again=not node["has_name"]), False
        for item in ("0", "1") if node["over"] == "while" else ("x", "y"):
            part, fails = self._in_order(node["in"], f"{of}.{item}")
            loop.parts.append(part)
            failed = failed or fails
            if fails and not is_tree and node.get("on_error") != "continue":
                break
        return loop, failed

    def _group(self, node: Node, of: str) -> tuple[_Run, bool]:
        """A group, or one try of a `use`."""
        if node["is"] == "use":
            self._there -= {step["name"] for step in _steps(node["in"])}
        run, failed = self._of_flow(node["flow"], node["in"], of)
        if "finally" in node:
            last, last_failed = self._in_order(node["finally"], of)
            last.is_finally = last.is_cleanup = True
            run, failed = _Run(parts=[run, last]), failed or last_failed
        run.is_shared = node.get("shared", False)
        return run, failed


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
    """A step that only fails once has just done so in another branch, or the last step of a group
    has ended just when the run was stopped."""


class _Expected:
    """What a run has to do that goes on from the *copy*. *after_restart*: the run was killed, and
    nobody has asked for another try."""

    def __init__(self, whole: _InOneGo, copy: _Copy, *, after_restart: bool) -> None:
        begun, ended = _counted(copy.before, "B"), _counted(copy.after, "EF")
        had_ended = _counted(copy.before, "EF")
        self._after_restart = after_restart
        #: Before the run was stopped. A `finally:` also runs after that.
        self.done_before = {id(step) for step in whole.steps if had_ended[step.step] > step.n}
        self.done = {
            id(step) for step in whole.steps
            if (had_ended if step.is_finally and not after_restart else ended)[step.step] > step.n
        }  # fmt: skip
        begins = [step for step in whole.steps if begun[step.step] > step.n] + ([copy.by] if copy.by else [])
        #: The state has to know of these. Of the others that are done, it can.
        self.known = {
            id(step)
            for step in whole.steps
            if id(step) in self.done and (copy.by is None or any(_comes_before(step, later) for later in begins))
        }
        #: The run was killed when a step began. What has just ended can be in the state, or not.
        self._can_be_late = copy.by is not None
        #: The branches that share a name, in a group that isn't over.
        self._begin_again: set[int] = set()
        self.must: list[_Run] = []
        self.may: list[_Run] = []
        self._go_on(whole.all)
        if any(step.fails_once and id(step) in self.done for step in self.may):
            raise _Unsure
        again = {id(step) for step in self.must}
        #: How often each step has failed that isn't done again.
        self.failed = Counter(
            step.step for step in whole.steps if step.fails and id(step) in self.done - again
        )

    def _is_over(self, run: _Run) -> bool:
        return all(id(step) in self.known for step in run.steps())

    def _is_done(self, run: _Run) -> bool:
        return all(id(step) in self.done for step in run.steps())

    def _runs_whole(self, run: _Run) -> None:
        """All of it runs, unless it has just ended and the state knows it."""
        (self.may if self._is_done(run) and self._can_be_late else self.must).extend(run.steps())

    def _go_on(self, run: _Run) -> None:
        steps, before = list(run.steps()), len(self.must)
        # Its last step can have ended without the state knowing it: then it isn't over there.
        is_late = self._can_be_late and not self._is_over(run)
        if run.is_shared and (is_late or any(id(step) not in self.done_before for step in steps)):
            if self._is_over(run):
                raise _Unsure
            body = run.parts[0] if run.parts[-1].is_cleanup else run
            for branch in body.parts:
                if branch.is_sharing:
                    (self.may if self._is_done(run) and self._can_be_late else self.must).extend(branch.steps())
                    self._begin_again.add(id(branch))
        if id(run) in self._begin_again:
            return
        if run.is_written_over:
            for step in steps:
                (self.may if id(step) in self.done else self.must).append(step)
            return
        if self._is_over(run) and not any(part.is_written_over for part in run.parts):
            return
        if run.begins_again and any(id(step) in self.done for step in steps):
            if self._is_done(run):
                self.may += steps
            else:
                self.must += steps
        elif run.step is not None:
            (self.may if id(run) in self.done else self.must).append(run)
        elif run.parts and run.parts[-1].is_cleanup:
            self._go_on(run.parts[0])
            self._go_on_in_finally(run.parts[-1], body_runs=len(self.must) > before)
        else:
            for part in run.parts:
                self._go_on(part)

    def _go_on_in_finally(self, last: _Run, *, body_runs: bool) -> None:
        if body_runs or not self._after_restart:
            self._runs_whole(last)
            return
        for i, part in enumerate(last.parts):
            if part.is_unsure or (part.is_unnamed and any(True for _ in part.steps())):
                for later in last.parts[i:]:
                    self._runs_whole(later)
                return
            self._go_on(part)


def _counted(log: list[str], what: str) -> Counter[str]:
    return Counter(line[2:] for line in log if line[0] in what)


def _comparable(value: Any) -> Any:
    if isinstance(value, dict):
        # `writes` and `n` count each time that a step has begun, also in the run that was killed.
        times = ("created_at", "completed_at", "elapsed_s", "eta_s", "question", "writes", "n", "first_n")
        found = {k: _comparable(v) for k, v in value.items() if k not in times}
        if isinstance(errors := found.get("child_errors"), list):
            # In the order of the nodes. Those of branches that begin again come last.
            errors.sort(key=json.dumps)
        return found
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
        given = self.case.given if self.case.how == "killed" else {"all": self.case.given}
        given = {"prime": given} if self.case.given else {}
        (work / "input.json").write_text(json.dumps({"input": {"pair": ["x", "y"]}, **given}))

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
        assert code == self.whole.fails, said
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

    def ends_and_goes_on(self, engines: list[str], final: Any) -> None:
        """Each of the *engines* goes on with what the one before it has left. If steps fail, they
        take turns until one gets to the end."""
        work, pick = self.runs.work, self.case.random
        self._write_files(work)
        (work / "answers.json").write_text('{"prime.go": "yes"}')
        (work / "log").touch()
        can_fail = self.case.how == "failed"
        (work / ("takes-a-while" if can_fail else "stops")).mkdir()
        given = ["--state", "input.json", "--answers", "answers.json"]
        expected: _Expected | None = None
        for i, engine in enumerate(engines * 20 if can_fail else engines):
            if i == len(engines) - 1 and not can_fail:
                (work / "stops").rmdir()  # It gets to the end.
            kept = self._log()
            run = self.runs.start(engine, "doc.yml", *given, "--out", "out.json")
            ends = pick.choice([signal.SIGINT, signal.SIGTERM])
            log_then = self._stops(run, ends, len(kept))
            has_stopped = log_then is not None
            code, said = self.runs.end(run)
            lines = self._log()[len(kept) :]
            has_failed = can_fail and any(line[0] == "F" for line in lines)
            exits = {signal.SIGINT: 130, signal.SIGTERM: 143}[ends] if has_stopped else int(has_failed)
            assert code == exits, f"{said}\n{lines}"
            if expected is not None:
                self.check(expected, lines, whole=not has_stopped and not has_failed)
                self.seen["gone on with"] += 1
            if has_failed:
                log_then = self._log()
                self.seen["failed"] += 1
            if log_then is None:
                self.seen["ended before"] += expected is None
                break
            self.seen[f"stopped by {ends.name}"] += has_stopped
            # What was done, and was cut off or failed when it was done again, isn't done.
            cut_off = _counted(lines, "B") - _counted(lines, "E")
            log, log_then = ([line for line in each if line[2:] not in cut_off] for each in (self._log(), log_then))
            state = (work / "out.json").read_text()
            try:
                expected = _Expected(self.whole, _Copy("stopped", state, log_then, log, None), after_restart=False)
            except _Unsure:
                self.seen["not sure"] += 1
                return
            for file in (*work.glob("go-*"), work / "ending"):
                file.unlink(missing_ok=True)
            # What has to be done again counts as not done.
            again = {step.step for step in expected.must}
            self.seen["began again as a whole"] += len({id(step) for step in expected.must} & expected.done)
            log = [line for line in self._log() if line[0] == "F"] + [line for line in log if line[2:] not in again]
            (work / "log").write_text("".join(f"{line}\n" for line in log))
            (work / "stopped.json").write_text(state)
            given = ["--state", "stopped.json", "--resume", "it", "--answers", "answers.json"]
        state = _comparable(json.loads((work / "out.json").read_text())["prime"])
        self._is_same(final, state)

    def goes_on_with_other_inputs(self, engines: list[str], final: Any) -> None:
        """The first of the *engines* runs with another list, and stops at some moment, fails, or
        gets to the end. The other one does everything again, with the right one."""
        work, pick = self.runs.work, self.case.random
        self._write_files(work)
        (work / "answers.json").write_text('{"prime.go": "yes"}')
        (work / "log").touch()
        (work / "stops").mkdir()
        given = ["doc.yml", "--answers", "answers.json"]
        pair = json.dumps(pick.choice([[], ["y"], ["y", "x"], ["x", "z", "y"]]))
        run = self.runs.start(engines[0], *given, "--state", "input.json", "-e", f"pair={pair}", "--out", "out.json")
        ends = pick.choice([signal.SIGINT, signal.SIGTERM])
        has_stopped = self._stops(run, ends, 0) is not None
        code, said = self.runs.end(run)
        exits = {130, 143} if has_stopped else {0, 1}
        assert code in exits, said
        self.seen["stopped" if has_stopped else f"ended with {code}"] += 1
        (work / "stops").rmdir()
        fails = "".join(f"F {step.step}\n" * step.breaks for step in self.whole.steps)
        (work / "log").write_text(fails)
        right = ("-e", 'pair=["x","y"]', "--state", "out.json", "--resume", "it", "--out", "out2.json")
        code, said = self.runs.end(self.runs.start(engines[1], *given, *right))
        assert code == self.whole.fails, said
        lines = (work / "log").read_text().removeprefix(fails).splitlines()
        assert _counted(lines, "EF") == Counter(step.step for step in self.whole.steps), lines
        self.seen["gone on with"] += 1
        self._is_same(final, _comparable(json.loads((work / "out2.json").read_text())["prime"]))

    def final_state(self) -> Any:
        """That of a run in one go."""
        folder = self.folder / "whole"
        folder.mkdir()
        self._write_files(folder)
        fails = "".join(f"F {step.step}\n" * step.breaks for step in self.whole.steps)
        (folder / "log").write_text(fails)  # It has done so already.
        (folder / "answers.json").write_text('{"prime.go": "yes"}')
        given = ("doc.yml", "--state", "input.json", "--answers", "answers.json", "--out", "out.json")
        code, said = self.runs.end(self.runs.start("electricity", *given, cwd=folder))
        assert code == self.whole.fails, said
        ended = Counter((folder / "log").read_text().removeprefix(fails).splitlines())
        assert ended == Counter(f"{what} {step.step}" for step in self.whole.steps for what in ("B", "F" if step.fails else "E"))
        return _comparable(json.loads((folder / "out.json").read_text())["prime"])

    def goes_on(self, copy: _Copy, engine: str, final: Any) -> None:
        """As if the run had been killed when *copy* was made."""
        try:
            expected = _Expected(self.whole, copy, after_restart=True)
        except _Unsure:
            self.seen["not sure"] += 1
            return
        folder = self.folder / copy.name
        work, kept = folder / "work", folder / "questions" / str(self.about["run_id"])
        work.mkdir(parents=True)
        for each in (kept.parent, kept):
            each.mkdir(mode=0o700)
        self._write_files(work)
        log = [line for line in copy.after if line[0] != "F"]
        log += [f"F {step}" for step in expected.failed.elements()]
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
        assert code == self.whole.fails, f"{said}\n{lines}"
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


def _play(folder: Path, electricity: Path, seed: int, killed: str, goes_on: str, how: str = "killed", *, shares: bool = True) -> Counter[str]:
    player = _Player(folder, electricity, _Case(seed, how, shares=shares))
    copy: _Copy | None = None
    try:
        final = player.final_state()
        if how == "changed":
            player.goes_on_with_other_inputs([killed, goes_on], final)
            player.seen["documents"] += 1
            return player.seen
        if how != "killed":
            engines = [killed, goes_on] * 2
            player.ends_and_goes_on(engines[: 2 if how == "failed" else player.case.random.randint(2, 4)], final)
            player.seen["documents"] += 1
            return player.seen
        player.play(killed)
        for copy in player.copies:
            player.goes_on(copy, goes_on, final)
        player.seen["documents"] += 1
        return player.seen
    except Exception as exc:
        where = f"copy {copy.name}, made after {copy.after}" if copy else f"no copy, log {player.runs.log()}"
        told = [f"seed {seed}, {killed} {how}, {goes_on} goes on, {where}: {exc!r}", str(exc)]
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
    _play(tmp_path, electricity_binary, seed, killed, goes_on, shares=False)


@pytest.mark.parametrize("seed", [0, 4])
@pytest.mark.parametrize(("killed", "goes_on"), _PAIRS)
def test_a_run_goes_on_from_there_when_branches_share_a_name(
    seed: int, killed: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    _play(tmp_path, electricity_binary, seed, killed, goes_on)


@pytest.mark.parametrize("seed", [0, 4, 5, 7])
@pytest.mark.parametrize(("stopped", "goes_on"), _PAIRS)
def test_a_run_goes_on_from_what_it_has_when_it_is_stopped(
    seed: int, stopped: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    _play(tmp_path, electricity_binary, seed, stopped, goes_on, "stopped")


@pytest.mark.parametrize("seed", [0, 4, 5, 7])
@pytest.mark.parametrize(("failed", "goes_on"), _PAIRS)
def test_a_run_goes_on_from_what_it_has_when_a_step_fails(
    seed: int, failed: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    _play(tmp_path, electricity_binary, seed, failed, goes_on, "failed")


@pytest.mark.parametrize("seed", [0, 4, 5, 7])
@pytest.mark.parametrize(("stopped", "goes_on"), _PAIRS)
def test_what_a_run_with_another_list_has_left_is_not_there_any_more(
    seed: int, stopped: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    _play(tmp_path, electricity_binary, seed, stopped, goes_on, "changed")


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
def test_branches_with_a_name_in_common_begin_again(
    what: str, stopped: str, goes_on: str, electricity_binary: Path, tmp_path: Path  # noqa: F811
) -> None:
    branches, stop_at = _SHARED[what]
    branches = [_plain("own", "own"), *({**branch, "sharing": True} for branch in branches)]
    group: Node = {"is": "group", "name": "all", "has_name": True, "flow": "tree", "in": branches, "shared": True}
    player = _Player(tmp_path, electricity_binary, _Case(0, "stopped", nodes=[group]), stop_at=stop_at)
    try:
        player.ends_and_goes_on([stopped, goes_on], player.final_state())
        assert player.seen["gone on with"] == 1
    finally:
        player.runs.close()


def _many(electricity: Path, first: int, count: int, killed: str, goes_on: str, how: str = "killed") -> int:
    from concurrent.futures import ThreadPoolExecutor

    seen: Counter[str] = Counter()

    def one(seed: int) -> None:
        folder = Path(tempfile.mkdtemp())
        try:
            seen.update(_play(folder, electricity, seed, killed, goes_on, how))
        except Exception as exc:
            seen["WRONG"] += 1
            print(str(exc)[:3500], "\n---", flush=True)
        finally:
            shutil.rmtree(folder, ignore_errors=True)

    with ThreadPoolExecutor(int(os.environ.get("AT_ONCE", "3"))) as pool:
        list(pool.map(one, range(first, first + count)))
    print(f"{killed} {how}, {goes_on} goes on: {dict(seen)}")
    return seen["WRONG"]


if __name__ == "__main__":
    sys.exit(min(1, _many(Path(sys.argv[1]).absolute(), int(sys.argv[2]), int(sys.argv[3]), *sys.argv[4:7])))
