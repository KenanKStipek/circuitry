"""A step that asks a person, and goes on with the answer.

``circuitry.ask`` has the form, its check and its answers. The step's effect
calls :meth:`AskPlugin.answer`, with the step's name and what the run knows of
its answers, instead of :meth:`AskPlugin.execute`.
"""

from __future__ import annotations

import os.path
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Literal

from ..ask.step import form_of_run
from ..preflight import CheckResult
from .base import ToolResult

NOBODY_ANSWERS = (
    "nobody can answer this question: give the answer with --answers, "
    "or take its default with --no-ask"
)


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

    def answer(self, *, params: Mapping[str, Any], step: str) -> ToolResult:
        reading = form_of_run(params, step=step, places=_RunPlaces())
        if reading.form is None:
            raise ValueError("; ".join(p.sentence("params") for p in reading.problems))
        raise ValueError(NOBODY_ANSWERS)

    def execute(self, *, params: dict[str, Any], timeout_seconds: int = 300) -> ToolResult:
        del params, timeout_seconds
        raise RuntimeError("ask: the question is asked by its step.")

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
