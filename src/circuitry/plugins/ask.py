"""A step that asks a person, and goes on with the answer.

``circuitry.ask`` has the form, its check and its answers. The step's effect
calls :meth:`AskPlugin.answer`, with the step's name and what the run knows of
its answers, instead of :meth:`AskPlugin.execute`.
"""

from __future__ import annotations

import os.path
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Any, Literal

from ..ask.form import joined
from ..ask.sources import Answer, value_of
from ..ask.step import form_of_run
from ..ask.waiting import Question
from ..preflight import CheckResult
from .base import ToolResult


class _RunPlaces:
    """The files of this computer, from the folder that the run works in."""

    def kind(self, path: str) -> Literal["file", "folder"] | None:
        if "\0" in path or not os.path.exists(path):
            return None
        return "folder" if os.path.isdir(path) else "file"

    def home(self) -> str | None:
        home = os.path.expanduser("~")
        return None if home == "~" else home


@dataclass(frozen=True)
class AskPlugin:
    name: str = "ask"

    def answer(
        self,
        *,
        params: Mapping[str, Any],
        step: str,
        by_model: bool,
        take: Callable[[Question], Answer | None],
        on_open: Callable[[dict[str, Any]], None],
    ) -> tuple[ToolResult, dict[str, Any]]:
        """The step's result, and what goes on record of the question. *take* gives
        the answer that the run has for it; it isn't called for a wrong form.
        *on_open* gets the record as it is while a person is waited for."""
        places = _RunPlaces()
        reading = form_of_run(params, step=step, places=places)
        if reading.form is None:
            raise ValueError(joined(p.sentence("params") for p in reading.problems))
        question = Question(reading.form, places=places, by_model=by_model, on_open=on_open)
        answer = take(question)
        value = value_of(reading.form, answer, places=places)
        assert answer is not None
        answered_at = datetime.now(timezone.utc).isoformat()
        waited = answer.waited
        record = {
            **({} if waited is None else waited.record),
            "answered_at": answered_at,
            "from": answer.source,
            "waited_ms": 0 if waited is None else waited.waited_ms,
        }
        return ToolResult(value=value, raw={}), record

    def execute(self, *, params: dict[str, Any], timeout_seconds: int = 300) -> ToolResult:
        del params, timeout_seconds
        raise RuntimeError("ask: the question is asked by its step.")

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
