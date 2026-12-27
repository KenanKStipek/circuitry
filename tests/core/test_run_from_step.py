"""A run that starts from a step of an earlier one, and one that ends after a
step (#1106).

The adapter answers by the text of the prompt alone, so a run from any step of
a finished run has to end in the state of that run, and to ask only what came
from the step on.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from run_from_cases import DOCUMENTS, saved, start, steps


def settled(node: Any) -> Any:
    """*node* without what differs from run to run, or by what was asked."""
    if isinstance(node, dict):
        return {
            k: settled(v)
            for k, v in node.items()
            if not k.endswith("_at")
            and not k.startswith("tokens_")
            and k not in ("progress", "attempts", "cost_usd")
        }
    return [settled(v) for v in node] if isinstance(node, list) else node


def created(state: Any, path: str) -> str:
    node = state
    for part in path.split("."):
        node = node[part]
    return str(node["meta"]["created_at"])


@pytest.mark.parametrize("name", DOCUMENTS)
def test_a_run_from_any_step_ends_like_the_run_that_it_starts_from(
    tmp_path: Path, name: str
) -> None:
    document = DOCUMENTS[name]
    first, asked_first = start(tmp_path, document)
    assert first.ok, first.error
    state = saved(first)
    problems = []
    for path in steps(state["prime"]):
        if path.endswith(".clean"):
            continue
        again, asked = start(tmp_path, document, state, from_path=path)
        if not again.ok:
            problems.append((path, again.error))
            continue
        if settled(saved(again)["prime"]) != settled(state["prime"]):
            problems.append((path, "another state"))
        before = [p for p in steps(state["prime"]) if created(state, p) < created(state, path)]
        now = saved(again)
        problems.extend(
            (path, f"{p} ran again")
            for p in before
            if ".t." not in p and "files" not in p and created(now, p) != created(state, p)
        )
        if len(asked.asked) > len(asked_first.asked):
            problems.append((path, "asked more than the first run"))
    assert not problems, "\n".join(f"{path}: {what}" for path, what in problems)


@pytest.mark.parametrize("name", DOCUMENTS)
def test_a_run_up_to_any_step_and_resumed_ends_like_the_whole_run(
    tmp_path: Path, name: str
) -> None:
    document = DOCUMENTS[name]
    whole, _ = start(tmp_path, document)
    assert whole.ok, whole.error
    state = saved(whole)
    problems = []
    for path in steps(state["prime"]):
        if path.endswith(".clean"):
            continue
        part, _ = start(tmp_path, document, until_path=path)
        if not part.ok:
            problems.append((path, part.error))
            continue
        stopped = saved(part)
        if stopped["runtime"]["last_run"].get("stopped_after") != path:
            problems.append((path, "didn't stop"))
        if stopped["prime"]["meta"]["error"] or stopped["prime"]["meta"]["completed_at"]:
            problems.append((path, "prime isn't open"))
        rest, _ = start(tmp_path, document, stopped, resume=True)
        if settled(saved(rest)["prime"]) != settled(state["prime"]):
            problems.append((path, f"another state: {rest.error}"))
    assert not problems, "\n".join(f"{path}: {what}" for path, what in problems)
