"""A run from any step of a random document asks to the word what the whole run asked, and
ends with the same state: after the whole run, after one that a failure ended, and after one
that ended at a step (#1106).
"""

from __future__ import annotations

import hashlib
import random
import re
from collections.abc import Collection
from pathlib import Path
from typing import Any

import pytest
from random_run_from_documents import CLEANUP, INPUT, NO_ANSWER, document, prompts
from run_from_cases import saved, start
from test_run_from_step import settled

from circuitry.adapters.base import GenerateResult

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


class _Document:
    def __init__(self, folder: Path, seed: int) -> None:
        self._folder = folder / str(seed)
        self._folder.mkdir()
        self.rng = random.Random(seed)
        self.text = document(self.rng, self._folder)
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
        self, state: Any, step: str, question: str, *, after: bool, is_whole: bool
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
def test_a_run_from_any_step_asks_what_the_whole_run_asked(tmp_path: Path, seeds: range) -> None:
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
                    state, step, question, after=after, is_whole=before == "the whole run"
                )
                if problem:
                    how = "--set" if after else "--from"
                    problems.append(f"seed {seed}, after {before}, {how} {step}: {problem}")
    assert not problems, "\n".join(problems)
