"""A run from any step of a random document asks to the word what the whole run asked, and
ends with the same state: after the whole run, after one that a failure ended, and after one
that ended at a step (#1106).
"""

from __future__ import annotations

import hashlib
import random
import re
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

    def __init__(self, fails_at: str | None = None) -> None:
        self.asked: list[str] = []
        self._fails_at = fails_at

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        self.asked.append(prompt)
        if NO_ANSWER in prompt or prompt == self._fails_at:
            raise RuntimeError("no reply")
        text = hashlib.sha1(prompt.encode()).hexdigest()[:6]
        return GenerateResult(text=text, raw={}, tokens_sent=1, tokens_received=1)


class _Document:
    def __init__(self, folder: Path, seed: int) -> None:
        self._folder = folder / str(seed)
        self._folder.mkdir()
        self.rng = random.Random(seed)
        self.text = document(self.rng, self._folder)
        everything = self.text + "".join(p.read_text("utf-8") for p in self._folder.glob("u*.yml"))
        self.has_trees = "flow: tree" in everything or "resume: restart" in everything
        self.whole, self.asked = self.run()
        assert self.whole.ok, self.whole.error
        assert len(set(self.asked)) == len(self.asked)
        self.end = settled(saved(self.whole)["prime"])

    def run(self, state: Any = None, fails_at: str | None = None, **how: Any) -> Any:
        asks = _Asks(fails_at)
        result, _ = start(self._folder, self.text, state or {"input": INPUT}, adapter=asks, **how)
        return result, asks.asked

    def check(self, state: Any, step: str, question: str, *, after: bool) -> str | None:
        """What is wrong with a run from *step*, or from the one after it."""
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
        if not self.has_trees and now != self.asked[self.asked.index(question) + after :]:
            return f"asked {now}"
        end = settled(saved(result)["prime"])
        return None if after or end == self.end else "ended with another state"


@pytest.mark.parametrize("seeds", [range(n, n + 15) for n in range(0, 120, 15)], ids=str)
def test_a_run_from_any_step_asks_what_the_whole_run_asked(tmp_path: Path, seeds: range) -> None:
    problems = []
    for seed in seeds:
        random_document = _Document(tmp_path, seed)
        rng = random_document.rng
        states = {"the whole run": saved(random_document.whole)}
        broken, _ = random_document.run(fails_at=rng.choice(random_document.asked))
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
                after = NO_ANSWER not in question and rng.random() < 0.3
                problem = random_document.check(state, step, question, after=after)
                if problem:
                    how = "--set" if after else "--from"
                    problems.append(f"seed {seed}, after {before}, {how} {step}: {problem}")
    assert not problems, "\n".join(problems)
