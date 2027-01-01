"""Where the answer to an ``ask`` step comes from.

``cof run --answers FILE`` gives answers by the path of the step, which is the
one in ``--events``. A pass number can be left out (``prime.fix.approve`` for
``prime.fix.iter_0.approve``): the answer is then for each pass. A list has one
answer for each time that the question is asked, in order. ``--no-ask`` takes
the defaults. Else each line of stdin is one answer, and after the last one a person
is asked. electricity has a port in ``electricity-ask/src/sources.rs``.
"""

from __future__ import annotations

import json
import os
import threading
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal

from ..core.cancellation import get_token
from ..core.loop import PASS_KEY
from ..core.resume import is_over
from ..core.tree_passes import begun_passes, has_finished_passes
from ..core.yaml_load import load_yaml
from .form import Form, Places, check_answer, default_answer, joined
from .lines import Lines
from .waiting import People, Question, Waited, say

NOBODY_ANSWERS = (
    "nobody can answer this question: give the answer with --answers "
    "or as a line on stdin, or take its default with --no-ask"
)
_LINE_REFUSED = "the line on stdin can't be taken"

#: In the path of a step that isn't known before the run: any pass of a loop.
ANY_PASS = "iter_*"


@dataclass(frozen=True)
class Answer:
    #: ``answers``, ``stdin``, ``default``, or where a person answered.
    source: str
    #: The text of the line for ``stdin``, and None for ``default``.
    given: Any = None
    #: If somebody was waited for.
    waited: Waited | None = None


class Answers:
    """The answers that a run has, by the paths of its steps. A question that has
    none, and isn't to take its default, takes the next of *lines*, and *people*
    are asked after the last one."""

    def __init__(
        self,
        given: Mapping[str, Any] | None = None,
        *,
        no_ask: bool,
        lines: Lines | None = None,
        people: People | None = None,
    ) -> None:
        self.given = dict(given or {})
        self.no_ask = no_ask
        self._lines = lines
        self._people = people
        self._asked: dict[str, int] = {}
        self._lock = threading.Lock()

    def go_on_from(self, state: Mapping[str, Any], root: str, *, since: str) -> None:
        """The run goes on with *state*, whose steps are below *root*. What of a list those
        have had that aren't done again isn't given again, whether they could take it or
        not. *since* is ``core.resume.try_since``."""
        for path in _answered_from_the_file(state.get(root), [root], since):
            key = self.key_of(path)
            if key is not None:
                self._asked[key] = self._asked.get(key, 0) + 1

    def key_of(self, path: Sequence[str]) -> str | None:
        """The path that has the answer for the step at *path*: of several, the
        one with the most pass numbers."""
        fitting = [key for key in self.given if _parts_after(key, path) == []]
        return max(fitting, key=lambda key: key.count("."), default=None)

    def step_begins(self, path: str, goes_on: bool, asked: str | None, began_again: str) -> None:
        """:meth:`.waiting.People.step_begins`"""
        if self._people is not None:
            self._people.step_begins(path, goes_on=goes_on, asked=asked, began_again=began_again)

    def take(self, path: str, question: Question) -> Answer | None:
        """The next answer for the step at *path*, which asks *question*, or None if
        there is none. It may wait for a line, or for a person."""
        answer = self._take(path, question)
        if self._people is not None and answer is not None and answer.waited is None:
            self._people.needs_no_person(path)
        return answer

    def _take(self, path: str, question: Question) -> Answer | None:
        if self._people is not None and self._people.has_answer(path, question):
            waited = self._people.wait(path, question)
            if waited is not None:
                return Answer(waited.source, waited.given, waited)
        key = self.key_of(path.split("."))
        if key is not None:
            return Answer("answers", self._next(key))
        if self.no_ask or _cleans_up_after_a_stop():
            return Answer("default")
        try:
            line = None if self._lines is None else self._lines.next(lambda: say(_waits_for_a_line(path, question.form.data)))
        except ValueError as exc:
            raise ValueError(f"{_LINE_REFUSED}: {exc}") from exc
        if line is not None:
            return Answer("stdin", line)
        # The stop can have come while this waited.
        if _cleans_up_after_a_stop():
            return Answer("default")
        if self._people is None:
            return None
        waited = self._people.wait(path, question)
        if waited is None:
            return Answer("default")
        return Answer(waited.source, waited.given, waited)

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


def _answered_from_the_file(node: Any, path: list[str], since: str) -> Iterator[list[str]]:
    """The paths of the steps in *node* that have ended with an answer of ``--answers``."""
    if not isinstance(node, Mapping):
        return
    meta = node.get("meta")
    meta = meta if isinstance(meta, Mapping) else {}
    question = meta.get("question")
    if isinstance(question, Mapping) and question.get("from") == "answers" and is_over(node, since):
        yield path
    is_tree = has_finished_passes(meta)
    if "iter_1" in node and "completed_passes" not in meta and not is_tree:
        # Its passes run at the same time (`flow: tree`), and an older version left it, so
        # it begins again.
        return
    begun = {f"iter_{number}" for number in begun_passes(meta)}
    # The last pass of a loop is there a second time.
    others = {"value", "meta", *({"last"} if "iter_0" in node or is_tree else ())}
    for name, below in node.items():
        if name not in others and (name in begun or not is_tree):
            yield from _answered_from_the_file(below, [*path, str(name)], since)


class PlacesOfRun:
    """The files of this computer, from the *folder* that the run works in."""

    def __init__(self, folder: str = "") -> None:
        self._folder = folder

    def kind(self, path: str) -> Literal["file", "folder"] | None:
        path = os.path.join(self._folder, path)
        if "\0" in path or not os.path.exists(path):
            return None
        return "folder" if os.path.isdir(path) else "file"

    def home(self) -> str | None:
        home = os.path.expanduser("~")
        return None if home == "~" else home

    def inside(self, folder: str) -> list[tuple[str, bool]]:
        try:
            with os.scandir(os.path.join(self._folder, folder)) as entries:
                # A name that isn't UTF-8 can't be in an answer.
                return [(entry.name, entry.is_dir()) for entry in entries if _is_utf_8(entry.name)]
        except (OSError, ValueError):
            return []


def _is_utf_8(name: str) -> bool:
    return name.encode("utf-8", "replace").decode() == name


def _waits_for_a_line(path: str, form: Mapping[str, Any]) -> str:
    line = "one line" if form["single"] else "one line of JSON"
    return (
        f"{path} waits for an answer on stdin: {form['title']}\n"
        f"Give it there as {line}, or start the run with --answers.\n"
    )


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
        where = "" if answer.waited is not None else " in --answers"
        what = f"the answer{where} can't be taken"
    if problems:
        raise ValueError(f"{what}: {joined(problem.sentence() for problem in problems)}")
    return value


def _object_in(line: str, form: Form) -> Any:
    try:
        return object_in(line, form.data)
    except ValueError as exc:
        raise ValueError(f"{_LINE_REFUSED}: {exc}") from None


def object_in(text: str, form: Mapping[str, Any]) -> Any:
    """The answer to a *form* with fields, as text."""
    try:
        return json.loads(text)
    except (ValueError, RecursionError):
        names = ", ".join(field["name"] for field in form["fields"])
        raise ValueError(f"it must be a JSON object with a value for each field ({names})") from None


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


def is_path_of(key: str, path: str) -> bool:
    """Whether *key*, with or without its pass numbers, is the step at *path*."""
    return _parts_after(key, path.split(".")) == []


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
