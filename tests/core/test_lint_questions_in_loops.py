"""``cof check`` warns of an ``ask`` in a loop without a name: after a restart that loop begins
again, and an answer from before doesn't count for what it asks then (#1255)."""

from __future__ import annotations

from typing import Any

import pytest

from circuitry.core.lint import lint_orchestration

_ASK = {"type": "tool", "name": "go", "provider": "ask", "params": {"question": "Go on?"}}


def _loop(*body: Any, **more: Any) -> dict[str, Any]:
    return {"type": "loop", "each": {"in": "input.pages", "as": "page"}, "body": list(body), **more}


def _group(*effects: Any, **more: Any) -> dict[str, Any]:
    return {"type": "dynamic", "name": "group", "effects": list(effects), **more}


def _warned(*effects: Any, **document: Any) -> list[str]:
    """The places of the loops that it warns of."""
    found = lint_orchestration({"effects": list(effects), **document})
    return [each.partition(":")[0] for each in found if "asks again" in each]


def test_the_warning_says_what_happens_and_what_helps() -> None:
    assert lint_orchestration({"effects": [_loop(_ASK)]}) == [
        (
            "effects[0]: this loop has no name, so after a restart it begins again, and 'go' in it asks "
            "again, whatever was answered. Give the loop a name, and the run goes on in the pass in which it was."
        )
    ]


@pytest.mark.parametrize(
    "between",
    [
        _group(_ASK),
        {"type": "if", "if": {"mode": "cel", "expr": "true"}, "then": [], "else": [_ASK]},
        _loop(_ASK, name="named"),
        _group({"type": "yield", "name": "x", "template": "x"}, **{"finally": [_ASK]}),
        _group(_ASK, resume="restart"),
    ],
    ids=["a group", "an if", "a loop with a name", "a finally", "a group that restarts"],
)
def test_whatever_is_between_the_loop_and_the_question(between: dict[str, Any]) -> None:
    assert _warned(_group(_loop(between))) == ["effects[0].effects[0]"]


def test_each_loop_that_needs_a_name_has_a_warning_of_its_own() -> None:
    assert _warned(_loop(_loop(_ASK, _ASK))) == ["effects[0]", "effects[0].body[0]"]


@pytest.mark.parametrize(
    "document",
    [
        {"effects": [_loop(_ASK, name="pages")]},
        {"effects": [_loop({"type": "yield", "name": "x", "template": "x"}), _ASK]},
        # A name for the loop is no way out in these.
        {"effects": [_group(_loop(_ASK), resume="restart")]},
        {"effects": [{"type": "reflector", "name": "r", "effects": [_loop(_ASK)]}]},
        {"effects": [], "finally": [_loop(_ASK)]},
        {"effects": [_group(**{"finally": [_loop(_ASK)]})]},
    ],
    ids=["a name", "beside it", "a restart", "a reflector", "at the end", "at the end of a group"],
)
def test_no_warning_where_the_run_goes_on_or_a_name_does_not_help(document: dict[str, Any]) -> None:
    effects = document["effects"]
    assert _warned(*effects, **{key: value for key, value in document.items() if key != "effects"}) == []
