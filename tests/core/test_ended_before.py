"""``core/resume.py``: what had ended before a restart, and the failure that is handed on (#1258)."""

from __future__ import annotations

from typing import Any

import pytest

from circuitry.core.compiler import compile_orchestration
from circuitry.core.resume import (
    AFTER_RESTART_KEY,
    RegionResume,
    failure_to_hand_on,
    has_ended,
)

#: When the try began in which these had ended.
_SINCE = "2026-12-31T11:00:00+00:00"


def _node(**meta: Any) -> dict[str, Any]:
    return {"value": None, "meta": {"completed_at": "2026-12-31T12:00:00+00:00", "error": None, **meta}}


@pytest.mark.parametrize(
    ("node", "is_over"),
    [
        (_node(), True),
        (_node(error="no"), True),
        (_node(completed_at=None), False),
        (_node(completed_at=None, error="no"), False),  # A `use` in the pause before its next try.
        (_node(error="no", attempts=[{}]), False),  # A tool there.
        (_node(error="no", attempts=[{}, {}], retries_used=1), True),
        (_node(error="no", refused=True), False),  # Electricity couldn't run it.
        (_node(error="Interrupted (SIGTERM)", cut_off=True), False),  # A group that a signal had stopped.
        (_node(error="no", completed_at="2026-12-31T10:59:59+00:00"), False),  # In an earlier try.
        (_node(completed_at="2026-12-31T10:59:59+00:00"), True),
        ({"value": 1}, False),
        (None, False),
    ],
)
def test_what_had_ended(node: Any, is_over: bool) -> None:
    assert has_ended(node, _SINCE) is is_over


def _effect(**fields: Any) -> Any:
    document = {"effects": [{"name": "it", **fields}]}
    return compile_orchestration(orch=document).effects[0]


_TOOL = {"type": "tool", "provider": "json", "params": {"input": "1"}}
_IF = {"type": "if", "if": {"mode": "cel", "expr": "true"}, "then": [{**_TOOL, "name": "a"}]}
_USE = {"type": "use", "path": "child.yml"}


@pytest.mark.parametrize(
    ("effect", "meta", "text"),
    [
        (_TOOL, {}, None),
        (_TOOL, {"error": "no"}, "no"),
        ({**_TOOL, "on_error": "skip"}, {"error": "no"}, None),
        (_USE, {"error": "no", "resolved_path": "lib/child.yml"}, "use 'it' -> lib/child.yml: no"),
        (_USE, {"error": "no"}, "use 'it' -> child.yml: no"),
        # Its `on_error` is only about the question.
        ({**_IF, "on_error": "skip"}, {"error": "no"}, None),
        ({**_IF, "on_error": "skip"}, {"error": "a: no", "branch_failed": True}, "a: no"),
    ],
)
def test_the_failure_that_is_handed_on(effect: dict[str, Any], meta: dict[str, Any], text: str | None) -> None:
    failure = failure_to_hand_on(_effect(**effect), _node(**meta), _SINCE)
    assert (None if failure is None else str(failure)) == text


@pytest.mark.parametrize("after_restart", [True, False])
def test_only_after_a_restart_a_failed_step_has_ended(after_restart: bool) -> None:
    region = RegionResume(True, {AFTER_RESTART_KEY: _SINCE} if after_restart else {})
    failed, passes_over = _node(error="no"), _effect(**_TOOL, on_error="skip")
    region.raise_if_failed(passes_over, failed)
    assert region.reuses(0, failed) is after_restart
    if after_restart:
        with pytest.raises(RuntimeError, match=r"^it: no$"):
            region.raise_if_failed(_effect(**_TOOL), failed, by_name=True)
    else:
        region.raise_if_failed(_effect(**_TOOL), failed)
