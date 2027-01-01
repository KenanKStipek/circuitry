"""An answer from before a restart counts only for the step that asked, if that very step goes
on (#1255).

Whatever a resumed run begins again makes a new draft. Then nobody has seen what the next
question is about, although it is at the same path and has the same form: it is asked again.
"""

from __future__ import annotations

import json
import signal
import time
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import (  # noqa: F401
    _ASKS,
    _DEADLINE_S,
    _PAIRS,
    _indented,
    _Runs,
    _writes,
    pytestmark,
    runs,
)

#: Each engine is ended in both ways.
_ENDED = [
    (first, second, signal.SIGKILL if first == second else signal.SIGTERM) for first, second in _PAIRS
]
#: Each draft is another one: `draft-1`, `draft-2` and so on. The shell itself makes the file, if
#: there is none. Not `mkdir`: that of Ubuntu 26.04 (uutils before 0.11) can succeed for two at once.
_DRAFT = (
    "{type: tool, name: draft, provider: shell, params: {command: sh, allowed_commands: [sh], "
    "args: [-c, 'n=1; until (set -C; echo > drafts-$n) 2>/dev/null; do n=$((n+1)); done; printf draft-$n']}}"
)
#: What was shown, and what was answered.
_ACT = _writes("act", "{{draft.value}}:{{go.value}}")
_STEPS = [_DRAFT, _ASKS, _ACT]
#: The same after a question that has its answer already.
_LATER = [_writes("zero", "zero"), _ASKS.replace("name: go", "name: zeroth"), *_STEPS]


def _document(*steps: str) -> str:
    return "effects:\n" + _indented(list(steps), 2)


def _group(name: str, *steps: str, more: str = "") -> str:
    return f"{{type: dynamic, name: {name}, {more}effects: [{', '.join(steps)}]}}"


def _if(*steps: str) -> str:
    return f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{', '.join(steps)}]}}"


def _loop(over: str, *steps: str, more: str = "") -> str:
    """One without a name, unless *more* gives it one. *over* names a list of the inputs."""
    return f"{{type: loop, {more}each: {{in: input.{over}, as: page}}, body: [{', '.join(steps)}]}}"


def _while(passes: int, *steps: str, more: str = "") -> str:
    return (
        f"{{type: loop, {more}while: {{mode: cel, expr: 'true'}}, max_iterations: {passes}, "
        f"body: [{', '.join(steps)}]}}"
    )


_INPUTS = ("-e", 'one=["a"]', "-e", 'two=["a", "b"]', "-e", 'three=["a", "b", "c"]')
_OTHER = _writes("other", "other")

_NO_NAME = "the loop around it has no name and began again"
_RESTART = "'all' has 'resume: restart' and began again"
_SOMETHING = "what is around it began again"
#: The document, the path of its question, and why that is asked again.
_AGAIN = {
    "a while": (_document(_while(2, *_STEPS)), "prime.go", _NO_NAME),
    "an each": (_document(_loop("two", *_STEPS)), "prime.go", _NO_NAME),
    "a group in it": (_document(_loop("two", _group("one", *_STEPS))), "prime.one.go", _NO_NAME),
    "an if in it": (_document(_loop("two", _if(*_STEPS))), "prime.go", _NO_NAME),
    "a loop with a name in it": (
        _document(_loop("two", _loop("one", *_STEPS, more="name: all, "))), "prime.all.iter_0.go", _NO_NAME,
    ),
    "a document that it uses": (
        _document(_loop("two", "{type: use, name: child, path: child.yml}")), "prime.child.go", _NO_NAME,
    ),
    "one in a document that is used": (
        _document("{type: use, name: child, path: loop.yml, inputs: {two: {from: input.two}}}"), "prime.child.go", _NO_NAME,
    ),
    "a group that restarts": (_document(_group("all", *_LATER, more="resume: restart, ")), "prime.all.go", _RESTART),
    "a use that restarts": (
        _document("{type: use, name: all, path: later.yml, resume: restart}"), "prime.all.go", _RESTART,
    ),
    "a finally, after a step without a name": (
        "effects:\n  - {type: yield, name: said, template: x}\nfinally:\n" + _indented([_if(_OTHER), *_LATER], 2),
        "prime.go",
        _SOMETHING,
    ),
}  # fmt: skip


def _writes_documents(runs: _Runs, document: str) -> None:  # noqa: F811
    (runs.work / "doc.yml").write_text(document)
    (runs.work / "child.yml").write_text(_document(*_STEPS))
    (runs.work / "later.yml").write_text(_document(*_LATER))
    (runs.work / "loop.yml").write_text(_document(_loop("two", *_STEPS)))


def _drafts(runs: _Runs) -> int:  # noqa: F811
    return len(list(runs.work.glob("drafts-*")))


def _asks_in(runs: _Runs, name: str, count: int = 1) -> list[dict[str, Any]]:  # noqa: F811
    """The questions that the run which goes on with the run *name* asks, once there are *count*."""
    until = time.monotonic() + _DEADLINE_S
    while True:
        waiting = [it for it in runs.waiting() if it.parent.name != name]
        if len(waiting) == count:
            return [json.loads((it / "question.json").read_text()) for it in waiting]
        assert time.monotonic() < until, f"there are {len(waiting)} questions and not {count}; {runs.log()}"
        time.sleep(0.02)


def _begun(runs: _Runs, engine: str) -> Any:  # noqa: F811
    """A run that has had one answer, and asks for the second one."""
    run = runs.start(engine, "doc.yml", *_INPUTS)
    first = runs.asked()
    runs.answer("stop")
    until = time.monotonic() + _DEADLINE_S
    while not (waiting := runs.waiting()) or waiting[0] == first:
        assert time.monotonic() < until, "no second question"
        time.sleep(0.02)
    return run


@pytest.mark.parametrize(("first", "second", "ended_by"), _ENDED)
@pytest.mark.parametrize("around", _AGAIN)
def test_what_begins_again_asks_again(
    runs: _Runs, around: str, first: str, second: str, ended_by: signal.Signals  # noqa: F811
) -> None:
    document, path, why = _AGAIN[around]
    _writes_documents(runs, document)
    runs.dies(_begun(runs, first), ended_by)
    before, drafts = runs.log(), _drafts(runs)
    paused = runs.folder().name
    runs.answer("go")

    run = runs.start(second, "--resume", paused)
    if "zero" in before:
        [question] = _asks_in(runs, paused)
        assert question["path"] == path.replace(".go", ".zeroth")
        runs.answer("stop")
        runs.wait_for("zero")
        until = time.monotonic() + _DEADLINE_S
        while _drafts(runs) == drafts:
            assert time.monotonic() < until, "no new draft"
            time.sleep(0.02)
        runs.asked()
    [question] = _asks_in(runs, paused)
    assert question["path"] == path
    assert "filled_in" not in question
    assert _drafts(runs) == drafts + 1
    assert [each for each in runs.log() if each.endswith(":go")] == []
    given = 0
    while run.poll() is None:
        if runs.waiting():
            runs.answer("go")
            given += 1
        time.sleep(0.02)
    code, said = runs.end(run)
    assert code == 0, said
    new = [f"draft-{number}:go" for number in range(drafts + 1, drafts + given + 1)]
    assert [each for each in runs.log() if each.endswith(":go")] == new
    warning = f"Warning: {path}: the answer from before the restart isn't used, because {why}. The question is asked again."
    # At once, and among the warnings of the run.
    assert said.count(warning) == 2, said
    assert said.index(warning) < said.index("waits for an answer", said.index(warning))
    assert not list(runs.questions.iterdir())


@pytest.mark.parametrize(("first", "second", "ended_by"), _ENDED)
def test_passes_that_all_ask_at_one_path_ask_again(
    runs: _Runs, first: str, second: str, ended_by: signal.Signals  # noqa: F811
) -> None:
    _writes_documents(runs, _document(_loop("three", *_STEPS, more="flow: tree, ")))
    run = runs.start(first, "doc.yml", *_INPUTS)
    until = time.monotonic() + _DEADLINE_S
    while len(runs.waiting()) < 3:
        assert time.monotonic() < until, "not all of them ask"
        time.sleep(0.02)
    runs.answer("stop")
    while len(runs.log()) < 1:
        assert time.monotonic() < until, "nobody takes the answer"
        time.sleep(0.02)
    runs.dies(run, ended_by)
    paused = runs.folder().name
    # An answer to each of the others.
    runs.answer("go")
    runs.answer("go")
    assert runs.waiting() == []

    run = runs.start(second, "--resume", paused)
    assert {it["path"] for it in _asks_in(runs, paused, 3)} == {"prime.go"}
    assert (len(runs.log()), _drafts(runs)) == (1, 6)
    for _ in range(3):
        runs.answer("go")
    code, said = runs.end(run)
    assert code == 0, said
    assert sorted(runs.log()[1:]) == ["draft-4:go", "draft-5:go", "draft-6:go"]
    # For all of them at once.
    assert said.count(f"Warning: prime.go: the answer from before the restart isn't used, because {_NO_NAME}.") == 2


@pytest.mark.parametrize(("first", "second", "ended_by"), _ENDED)
def test_two_branches_that_ask_at_one_path_ask_again(
    runs: _Runs, first: str, second: str, ended_by: signal.Signals  # noqa: F811
) -> None:
    """The state has one node for both, and nothing says whose it is."""
    _writes_documents(runs, _document(_group("all", _if(*_STEPS), _if(*_STEPS), more="flow: tree, ")))
    run = runs.start(first, "doc.yml")
    until = time.monotonic() + _DEADLINE_S
    while len(runs.waiting()) < 2:
        assert time.monotonic() < until, "not both of them ask"
        time.sleep(0.02)
    runs.dies(run, ended_by)
    paused = runs.folder().name
    runs.answer("go")
    runs.answer("stop")
    run = runs.start(second, "--resume", paused)
    assert {it["path"] for it in _asks_in(runs, paused, 2)} == {"prime.all.go"}
    assert (runs.log(), _drafts(runs)) == ([], 4)
    runs.answer("go")
    runs.answer("go")
    code, said = runs.end(run)
    assert code == 0, said
    assert sorted(runs.log()) == ["draft-3:go", "draft-4:go"]
    assert said.count(f"prime.all.go: the answer from before the restart isn't used, because {_SOMETHING}.") == 2


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_only_the_loop_without_a_name_begins_again_in_the_pass_of_another(
    runs: _Runs, first: str, second: str  # noqa: F811
) -> None:
    inner = _loop("two", *_STEPS)
    _writes_documents(runs, _document(_while(1, _writes("before", "before"), inner, more="name: outer, ")))
    runs.dies(_begun(runs, first))
    paused = runs.folder().name
    runs.answer("go")
    run = runs.start(second, "--resume", paused)
    [question] = _asks_in(runs, paused)
    assert question["path"] == "prime.outer.iter_0.go"
    assert runs.log() == ["before", "draft-1:stop"]
    runs.dies(run)
    assert _drafts(runs) == 3


@pytest.mark.parametrize(("first", "second"), _PAIRS)
@pytest.mark.parametrize("dies_again", [False, True], ids=["", "once more"])
def test_a_question_that_nobody_waits_for_is_not_shown(
    runs: _Runs, first: str, second: str, dies_again: bool  # noqa: F811
) -> None:
    """While the run that goes on is in the step before it."""
    slow = _writes("slow", "slow", then="; while test -e wait; do sleep 0.02; done")
    _writes_documents(runs, _document(_loop("two", slow, *_STEPS)))
    runs.dies(_begun(runs, first))
    paused = runs.folder().name
    assert len(runs.waiting()) == 1
    (runs.work / "wait").touch()
    (runs.work / "log").unlink()
    run = runs.start(second, "--resume", paused)
    runs.wait_for("slow")
    assert runs.waiting() == []
    code, said = runs.answering("--json", cwd=runs.work)
    assert (code, said) == (0, "[]")
    code, said = runs.answering(runs.folder().name[:8], "go", cwd=runs.work)
    assert code == 1 and "waits for an answer" in said, said
    if dies_again:
        # Then somebody can answer it, and that lets the run go on.
        runs.dies(run)
        assert len(runs.waiting()) == 1
        paused = runs.folder().name
        runs.answer("go")
        (runs.work / "wait").unlink()
        run = runs.start(first, "--resume", paused)
    (runs.work / "wait").unlink(missing_ok=True)
    [question] = _asks_in(runs, paused)
    assert question["path"] == "prime.go"
    assert set(runs.log()) == {"slow"}


_TREE = "flow: tree, "
_GOES_ON = {
    "a chain": (_document(*_STEPS), "prime.go"),
    "a loop with a name": (_document(_while(1, *_STEPS, more="name: all, ")), "prime.all.iter_0.go"),
    "a tree loop with a name": (
        _document(_loop("one", *_STEPS, more="name: all, flow: tree, ")), "prime.all.iter_0.go",
    ),
    "a branch": (_document(_group("all", _group("a", *_STEPS), _OTHER, more=_TREE)), "prime.all.a.go"),
    "a question that is a branch": (
        _document(_DRAFT, _group("all", _ASKS, _OTHER, more=_TREE), _ACT.replace("{{go.", "{{prime.all.go.")),
        "prime.all.go",
    ),
    "an if without a name": (_document(_if(*_STEPS)), "prime.go"),
    "an if without a name in a branch": (_document(_group("all", _if(*_STEPS), _OTHER, more=_TREE)), "prime.all.go"),
    "a document that is used": (_document("{type: use, name: all, path: child.yml}"), "prime.all.go"),
    "a finally": (_document(_OTHER) + "finally:\n" + _indented(_STEPS, 2), "prime.go"),
}  # fmt: skip


@pytest.mark.parametrize("dies_with_it", [False, True], ids=["", "dies while it takes it"])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
@pytest.mark.parametrize("around", _GOES_ON)
def test_an_answer_counts_where_the_step_goes_on(
    runs: _Runs, around: str, first: str, second: str, dies_with_it: bool  # noqa: F811
) -> None:
    document, path = _GOES_ON[around]
    _writes_documents(runs, document)
    run = runs.start(first, "doc.yml", *_INPUTS)
    question = runs.asked()
    assert json.loads((question / "question.json").read_text())["path"] == path
    runs.dies(run)
    runs.answer("go")
    if dies_with_it:
        question.rename(question.with_name(f".{question.name}"))
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name))
    assert code == 0, said
    assert "waits for an answer" not in said and "isn't used" not in said
    assert [each for each in runs.log() if each != "other"] == ["draft-1:go"]
    assert not list(runs.questions.iterdir())
