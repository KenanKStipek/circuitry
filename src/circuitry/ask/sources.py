"""Where the answer to an ``ask`` step comes from.

``cof run --answers FILE`` gives answers by the path of the step, which is the
one in ``--events``. A pass number can be left out (``prime.fix.approve`` for
``prime.fix.iter_0.approve``): the answer is then for each pass. A list has one
answer for each time that the question is asked, in order. ``--no-ask`` takes
the defaults. Else each line of stdin is one answer. electricity has a port in ``electricity-ask/src/sources.rs``.
"""

from __future__ import annotations

import json
import threading
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal

from ..core.cancellation import get_token
from ..core.loop import PASS_KEY
from ..core.yaml_load import load_yaml
from .form import Form, Places, check_answer, default_answer, joined
from .lines import Lines

NOBODY_ANSWERS = (
    "nobody can answer this question: give the answer with --answers "
    "or as a line on stdin, or take its default with --no-ask"
)
_LINE_REFUSED = "the line on stdin can't be taken"

#: In the path of a step that isn't known before the run: any pass of a loop.
ANY_PASS = "iter_*"


@dataclass(frozen=True)
class Answer:
    source: Literal["answers", "stdin", "default"]
    #: The text of the line for ``stdin``, and None for ``default``.
    given: Any = None


class Answers:
    """The answers that a run has, by the paths of its steps. A question that has
    none, and isn't to take its default, takes the next of *lines*."""

    def __init__(
        self,
        given: Mapping[str, Any] | None = None,
        *,
        no_ask: bool,
        lines: Lines | None = None,
    ) -> None:
        self.given = dict(given or {})
        self.no_ask = no_ask
        self._lines = lines
        self._asked: dict[str, int] = {}
        self._lock = threading.Lock()

    def key_of(self, path: Sequence[str]) -> str | None:
        """The path that has the answer for the step at *path*: of several, the
        one with the most pass numbers."""
        fitting = [key for key in self.given if _parts_after(key, path) == []]
        return max(fitting, key=lambda key: key.count("."), default=None)

    def take(self, path: str) -> Answer | None:
        """The next answer for the step at *path*, or None if there is none. It
        may wait for a line."""
        key = self.key_of(path.split("."))
        if key is not None:
            return Answer("answers", self._next(key))
        if self.no_ask or _cleans_up_after_a_stop():
            return Answer("default")
        try:
            line = None if self._lines is None else self._lines.next()
        except ValueError as exc:
            raise ValueError(f"{_LINE_REFUSED}: {exc}") from exc
        if line is not None:
            return Answer("stdin", line)
        # The stop can have come while this waited.
        return Answer("default") if _cleans_up_after_a_stop() else None

    def _next(self, key: str) -> Any:
        given = self.given[key]
        if not isinstance(given, list):
            return given
        with self._lock:
            index = self._asked.get(key, 0)
            self._asked[key] = index + 1
        if index >= len(given):
            raise ValueError(f"--answers has no answer left for {key}: {len(given)} in the list")
        return given[index]


def _cleans_up_after_a_stop() -> bool:
    """If this is in the ``finally:`` of a run that was stopped: it asks nobody."""
    return get_token().in_cleanup() and get_token().is_set()


def value_of(form: Form, answer: Answer | None, *, places: Places | None) -> Any:
    """What *answer* makes the value of the step."""
    if answer is None:
        raise ValueError(NOBODY_ANSWERS)
    if answer.source == "default":
        value, problems = default_answer(form.data, places=places)
        what = "nobody is asked, and the defaults are no answer"
    elif answer.source == "stdin":
        given = answer.given if form.data["single"] else _object_in(answer.given, form)
        value, problems = check_answer(form.data, given, places=places)
        what = _LINE_REFUSED
    else:
        value, problems = check_answer(form.data, answer.given, places=places)
        what = "the answer in --answers can't be taken"
    if problems:
        raise ValueError(f"{what}: {joined(problem.sentence() for problem in problems)}")
    return value


def _object_in(line: str, form: Form) -> Any:
    try:
        return json.loads(line)
    except (ValueError, RecursionError):
        names = ", ".join(field["name"] for field in form.data["fields"])
        raise ValueError(
            f"{_LINE_REFUSED}: it must be a JSON object with a value for each field ({names})"
        ) from None


def read_answers(file: Path) -> dict[str, Any]:
    """What *file* has, which is YAML or JSON. Raises ``ValueError``."""
    try:
        text = file.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        raise ValueError(f"Could not read {file}: It isn't UTF-8 text.") from None
    except OSError as exc:
        raise ValueError(f"Could not read {file}: {exc.strerror}") from exc
    try:
        answers = load_yaml(text)
    except Exception as exc:
        mark = getattr(exc, "problem_mark", None)
        where = "" if mark is None else f" at line {mark.line + 1}, column {mark.column + 1}"
        why = f"{getattr(exc, 'problem', None) or exc}{where}"
        raise ValueError(f"{file} isn't valid YAML or JSON: {why}") from exc
    if not isinstance(answers, dict) or not all(isinstance(key, str) for key in answers):
        raise ValueError(
            f"{file} must have the path of a step and its answer on each line, "
            "as in 'prime.approve: publish'."
        )
    return answers


def _parts_after(key: str, path: Sequence[str]) -> list[str] | None:
    """What *key* names below the step at *path*, or None if it isn't below it. *key*
    needn't have the pass numbers of *path*, where ``ANY_PASS`` is each of them."""
    left = key.split(".")
    for part in path:
        if left and (left[0] == part or (part == ANY_PASS and PASS_KEY.match(left[0]))):
            del left[0]
        elif part != ANY_PASS and not PASS_KEY.match(part):
            return None
    return left
