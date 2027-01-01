"""A run from any step of a random document asks to the word what the whole run asked, and
ends with the same state: after the whole run, after one that a failure ended, and after one
that ended at a step (#1106). What it says that it reuses is what it doesn't touch (#1162).

A run that failed and goes on with ``--resume`` asks nothing else than the whole run, and ends
with its state (#1273): its steps read what others have left under the few names there are.
"""

from __future__ import annotations

import hashlib
import json
import random
import re
from collections.abc import Collection, Iterator
from pathlib import Path
from typing import Any

import pytest
from random_run_from_documents import CLEANUP, INPUT, NO_ANSWER, document, prompts
from run_from_cases import saved, start
from test_run_from_step import settled

from circuitry.adapters.base import GenerateResult
from circuitry.cli import runtime_shim
from circuitry.core.rewind import rewind
from circuitry.core.saved_state import dumps_saved_state

#: Why a run may not start from a step whose node is there: an earlier pass left it, or
#: what it read is gone, since a later group of the same name wrote over it.
_REFUSED = (
    "There is no (step|pass)|The run (never got to|didn't get to|took)"
    "|isn't in the state any more|in the 'finally:' of"
)


class _Asks:
    """The answer depends on the question alone."""

    name = "asks"

    def __init__(self, unanswered: Collection[str] = ()) -> None:
        self.asked: list[str] = []
        self._unanswered = unanswered

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        self.asked.append(prompt)
        if NO_ANSWER in prompt or prompt in self._unanswered:
            raise RuntimeError("no reply")
        text = hashlib.sha1(prompt.encode()).hexdigest()[:6]
        return GenerateResult(text=text, raw={}, tokens_sent=1, tokens_received=1)


def _without_records(node: Any) -> Any:
    """*node* without those of ``if``s and loops without a name. If the last pass of a loop
    failed, those after the failure are of the pass before, and a run that starts in the last
    pass drops them."""
    if not isinstance(node, dict):
        return node
    return {key: _without_records(value) for key, value in node.items() if key != "unnamed"}


def _finished(node: Any, path: str = "prime") -> Iterator[tuple[str, Any]]:
    """The path and the ``meta`` of each effect in *node* that finished."""
    for key, value in node.items():
        if key in ("value", "meta", "last", "collected") or not isinstance(value, dict):
            continue
        if (value.get("meta") or {}).get("completed_at"):
            yield f"{path}.{key}", value["meta"]
        yield from _finished(value, f"{path}.{key}")


def _miscounted(rewound: Any, result: Any) -> str | None:
    """What is wrong with what the run *result* says that it reuses. *rewound* is
    the ``prime`` that it began with, from the state of a whole run."""
    before, after = dict(_finished(rewound)), dict(_finished(result.state["prime"]))
    asked = {path: meta["prompt_sent"] for path, meta in before.items() if "prompt_sent" in meta}

    def is_done_again(path: str) -> bool:
        # Each prompt begins with its own number. Another step of that name has another one.
        now = after.get(path, {})
        number = str(now.get("prompt_sent")).split()[0]
        return now != before[path] and asked[path].split()[0] == number

    counted = {path for path in result.reused_steps if path in asked}
    if wrong := {path for path in counted if is_done_again(path)}:
        return f"counts {sorted(wrong)} as reused"
    reused = result.state["runtime"]["last_run"]["reused"]
    sent = sum(before[path]["tokens_sent"] or 0 for path in counted)
    if reused["tokens_sent"] != sent:
        return f"reuses {reused}, and {sorted(counted)} have {sent}"
    untouched = {path for path, meta in before.items() if after.get(path) == meta}
    if '"writes": {' not in json.dumps(rewound) and reused["effects"] != len(untouched):
        return f"reuses {reused}, and didn't touch {sorted(untouched)}"
    missing = untouched & asked.keys() - counted
    if missing and '"writes": {' not in json.dumps(rewound):
        return f"doesn't count {sorted(missing)}, which it didn't touch"
    return None


class _Document:
    def __init__(
        self, folder: Path, seed: int, *, asks_state: bool = False, before: str = ""
    ) -> None:
        self._folder = folder / str(seed)
        self._folder.mkdir()
        self.rng = random.Random(seed)
        self.text = document(self.rng, self._folder, asks_state=asks_state)
        self.text = self.text.replace("\neffects:\n", f"\neffects:\n{before}", 1)
        everything = self.text + "".join(p.read_text("utf-8") for p in self._folder.glob("u*.yml"))
        self.has_trees = "flow: tree" in everything or "resume: restart" in everything
        self._passes_fail = "on_error: continue" in everything or "on_error: break" in everything
        #: The questions that never get an answer.
        self.unanswered: tuple[str, ...] = ()
        self.whole, self.asked = self.run()
        assert self.whole.ok, self.whole.error
        assert len(set(self.asked)) == len(self.asked)
        self.end = self.end_of(self.whole)

    def fail_at(self, question: str) -> Any:
        """A run in which *question* gets no answer, if that ends it. If a loop or a group
        passes it over, that run is the whole one from now on."""
        broken, asked = self.run(unanswered=(*self.unanswered, question))
        if not broken.ok:
            return broken
        self.whole, self.asked, self.unanswered = broken, asked, (*self.unanswered, question)
        self.end = self.end_of(broken)
        return None

    def end_of(self, result: Any) -> Any:
        end = settled(saved(result)["prime"])
        return _without_records(end) if self._passes_fail else end

    def run(self, state: Any = None, unanswered: Collection[str] = (), **how: Any) -> Any:
        asks = _Asks(unanswered or self.unanswered)
        result, _ = start(self._folder, self.text, state or {"input": INPUT}, adapter=asks, **how)
        return result, asks.asked

    def check(
        self, state: Any, step: str, question: str, *, after: bool, is_whole: bool, rewound: list[Any]
    ) -> str | None:
        """What is wrong with a run from *step*, or from the one after it. *is_whole*:
        *state* is that of the whole run."""
        if after:
            answer = hashlib.sha1(question.encode()).hexdigest()[:6]
            result, now = self.run(state, set_values=((step, answer),))
        else:
            result, now = self.run(state, from_path=step)
        if not result.ok:
            refused = re.search(_REFUSED + "|Set a step outside of it", str(result.error))
            return None if refused and not now else f"{result.error}, after {now}"
        if [asked for asked in now if asked not in self.asked] or len(set(now)) < len(now):
            return f"asked {now}"
        if (question in now) == after:
            return f"asked {now}, which has the step or not"
        if is_whole and not after and (miscounted := _miscounted(rewound[-1], result)):
            return miscounted
        as_a_whole = any("again from its first step" in warning for warning in result.warnings)
        if is_whole and not (as_a_whole or self.unanswered):
            # The branches of a tree run in turn here, so all that came before had ended.
            before = self.asked[: self.asked.index(question)]
            if again := [asked for asked in now if asked in before]:
                return f"asked {again} again"
        if not self.has_trees and now != self.asked[self.asked.index(question) + after :]:
            return f"asked {now}"
        if after or self.end_of(result) == self.end:
            return None
        return "ended with another state"


@pytest.mark.parametrize("seeds", [range(n, n + 15) for n in range(0, 120, 15)], ids=str)
def test_a_run_from_any_step_asks_what_the_whole_run_asked(
    tmp_path: Path, seeds: range, monkeypatch: pytest.MonkeyPatch
) -> None:
    begun: list[Any] = []

    def rewind_and_keep(*args: Any, **how: Any) -> Any:
        rewound = rewind(*args, **how)
        begun.append(json.loads(dumps_saved_state(rewound.state, pretty=False))["prime"])
        return rewound

    monkeypatch.setattr(runtime_shim, "rewind", rewind_and_keep)
    problems = []
    for seed in seeds:
        random_document = _Document(tmp_path, seed)
        rng = random_document.rng
        if not random_document.asked:
            continue
        broken = random_document.fail_at(rng.choice(random_document.asked))
        if broken is None:
            broken = random_document.fail_at(rng.choice(random_document.asked))
        states = {"the whole run": saved(random_document.whole)}
        if broken is not None:
            states["a failure"] = saved(broken)
        there = list(prompts(states["the whole run"]["prime"]))
        until = rng.choice(there)[0]
        stopped, _ = random_document.run(until_path=until)
        if stopped.ok:
            states[f"--until {until}"] = saved(stopped)
        elif not re.search(_REFUSED + "|is in a 'finally:'|Name a step in a pass", str(stopped.error)):
            problems.append(f"seed {seed}, --until {until}: {stopped.error}")
        alone, _ = random_document.run(states["the whole run"], from_path=until, until_path=until)
        if alone.ok:
            states[f"--from and --until {until}"] = saved(alone)
        for before, state in states.items():
            there = [
                (step, question)
                for step, question in prompts(state["prime"])
                if question in random_document.asked and CLEANUP not in question
            ]
            for step, question in rng.sample(there, min(2, len(there))):
                answered = NO_ANSWER not in question and question not in random_document.unanswered
                after = answered and rng.random() < 0.3
                problem = random_document.check(
                    state, step, question, after=after, is_whole=before == "the whole run", rewound=begun
                )
                if problem:
                    how = "--set" if after else "--from"
                    problems.append(f"seed {seed}, after {before}, {how} {step}: {problem}")
    assert not problems, "\n".join(problems)


@pytest.mark.parametrize("asks_state", [False, True])
@pytest.mark.parametrize("seeds", [range(n, n + 25) for n in range(0, 100, 25)], ids=str)
def test_a_run_that_failed_and_goes_on_ends_like_the_whole_run(
    tmp_path: Path, seeds: range, asks_state: bool
) -> None:
    problems = []
    for seed in seeds:
        random_document = _Document(tmp_path, seed, asks_state=asks_state)
        rng, asked = random_document.rng, random_document.asked
        for question in rng.sample(asked, min(3, len(asked))):
            broken, _ = random_document.run(unanswered=(question,))
            if broken.ok:
                continue
            state = saved(broken)
            if rng.random() < 0.5:  # A second try fails, too, there or later.
                later = rng.choice(asked[asked.index(question) :])
                broken, _ = random_document.run(state, unanswered=(later,), resume=True)
                state = state if broken.ok else saved(broken)
            result, now = random_document.run(state, resume=True)
            if not result.ok:
                problems.append(f"seed {seed}, {question}: {result.error}")
            elif others := [each for each in now if each not in asked]:
                problems.append(f"seed {seed}, {question}: asked {others}")
            elif random_document.end_of(result) != random_document.end:
                problems.append(f"seed {seed}, {question}: ended with another state")
    assert not problems, "\n".join(problems)


#: A step that fails the first time. After it, nothing is kept.
_FIRST = "- {type: prompt, name: first, template: P0, on_error: skip}\n"
_OTHER_INPUTS = (
    {"one": [], "two": ["y"]},
    {"one": ["y", "x"], "two": ["z", "x"]},
    {"one": ["x"], "two": []},
    {"one": ["z"], "two": ["x"]},
)


@pytest.mark.parametrize("seeds", [range(n, n + 25) for n in range(0, 100, 25)], ids=str)
def test_what_a_run_with_other_inputs_has_left_is_not_there_any_more(
    tmp_path: Path, seeds: range
) -> None:
    """The lists were longer or shorter, and the conditions took other branches (#1276)."""
    problems = []
    for seed in seeds:
        random_document = _Document(tmp_path, seed, asks_state=True, before=_FIRST)
        rng = random_document.rng
        state: Any = {"input": rng.choice(_OTHER_INPUTS)}
        unanswered = ["P0"] if rng.random() < 0.5 else ["P0", rng.choice(random_document.asked)]
        earlier, _ = random_document.run(state, unanswered=unanswered)
        state = {**saved(earlier), "input": INPUT}
        result, now = random_document.run(state, resume=True)
        if not result.ok or now != random_document.asked:
            problems.append(f"seed {seed}: {result.error}, asked {now}")
        elif random_document.end_of(result) != random_document.end:
            problems.append(f"seed {seed}: ended with another state")
    assert not problems, "\n".join(problems)
