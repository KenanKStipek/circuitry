"""What a document will ask, as far as it is known before it runs.

A run that takes the defaults of its questions doesn't start if one has none,
and an answer for a step that isn't there is an error, both before the first
step has done anything. electricity has a port in
``electricity-compiler/src/questions.rs``.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from dataclasses import dataclass, field, replace
from functools import partial
from pathlib import Path
from typing import Any

from ..core.cycle_check import (
    _ABSORBING_ON_ERROR,
    _child_lists,
    _parse_inline,
    _start,
    _text_in,
    _walk_effects,
    follow_use,
    load_orch,
)
from ..core.document_text import Document
from ..core.library_ref import build_registry
from ..core.resume import is_over
from ..secrets import env_secret_refs, secret_ref, variables_of_secrets
from .form import _did_you_mean
from .sources import ANY_PASS, Answers, _parts_after
from .step import is_ask, written_form

_ABSORBING = {**_ABSORBING_ON_ERROR, "tool": frozenset({"skip", "continue"})}
#: How many questions a message names.
_NAMED_QUESTIONS = 10


@dataclass(frozen=True)
class Question:
    #: The path of its step, with ``ANY_PASS`` for the passes of a loop.
    path: tuple[str, ...]
    #: Its fields that surely have no default.
    without_default: tuple[str, ...]
    is_single: bool
    #: Whether an ``on_error`` takes its failure.
    is_absorbed: bool
    #: How many parts of ``path`` a resumed run looks at: if a step there has
    #: finished, it doesn't ask again.
    reused_to: int

    @property
    def shown(self) -> str:
        return ".".join(part for part in self.path if part != ANY_PASS)


@dataclass
class Questions:
    asked: list[Question] = field(default_factory=list)
    #: The steps whose own steps are only known when they run.
    unknown: list[tuple[str, ...]] = field(default_factory=list)
    #: If a plan that is written during the run may ask.
    plans_may_ask: bool = False
    #: If a document is used that is only known when the run gets there.
    has_unseen: bool = False
    #: The secrets that the headers of its `http` steps name.
    secrets: set[str] = field(default_factory=set)
    #: The providers of its tool steps.
    tools: set[str] = field(default_factory=set)

    @property
    def is_empty(self) -> bool:
        return not self.asked and not self.plans_may_ask


@dataclass(frozen=True)
class _At:
    """Where a list of steps is in its document."""

    path: tuple[str, ...] = ()
    #: The path that a profile has for it: without passes, and without ``inner``.
    address: tuple[str, ...] = ()
    is_absorbed: bool = False
    #: ``reused_to`` of all questions in it. None: that of each is its own path.
    reused_to: int | None = None

    def runs_again(self) -> _At:
        """For steps that a resumed run runs again, unless what they are in has finished."""
        return self if self.reused_to is not None else replace(self, reused_to=len(self.path))


class _Walk:
    def __init__(self, runtime: dict[str, Any] | None, providers: Mapping[str, str]) -> None:
        self._runtime = runtime
        self._registry = build_registry(runtime)
        self._providers = providers
        #: What each file asks, by it and the folder it came in, from its own root.
        self._read: dict[tuple[Path, Path | None], Questions] = {}

    def document(
        self, document: Mapping[str, Any], folder: Path | None, came_in: Path | None, *, is_root: bool = False
    ) -> Questions:
        found = Questions()

        def visit(effects: Any, at: _At) -> None:
            for effect in effects if isinstance(effects, list) else []:
                if not isinstance(effect, dict):
                    continue
                kind, name = _text_in(effect, "type").lower(), _text_in(effect, "name")
                named = (name,) if name else ()
                on_error = _text_in(effect, "on_error").lower()
                own = replace(
                    at,
                    path=(*at.path, *named),
                    address=(*at.address, *named),
                    is_absorbed=at.is_absorbed or on_error in _ABSORBING.get(kind, ()),
                )
                found.plans_may_ask |= _lets_a_plan_ask(effect)
                if kind == "tool":
                    provider = self._providers.get(".".join(own.address)) if is_root else None
                    provider = str(provider or effect.get("provider")).strip().lower()
                    found.tools.add(provider)
                    if provider == "http":
                        found.secrets |= _named_in_headers(effect)
                    if is_ask(provider):
                        found.asked.append(_question(effect, own))
                elif kind == "reflector":
                    found.unknown.append(own.path)
                    # Its own steps run before each plan.
                    inner = replace(own.runs_again(), path=(*own.path, "inner"))
                    visit(effect.get("effects") or effect.get("steps"), inner)
                elif kind == "use":
                    self._add(found, self._used(effect, folder, came_in), own)
                else:
                    passes = (ANY_PASS,) if kind == "loop" and name else ()
                    inside = replace(own, path=(*own.path, *passes))
                    *body, cleanup = _child_lists(effect)
                    for children in body:
                        visit(children, inside)
                    visit(cleanup, inside.runs_again())

        visit(document.get("effects") or document.get("steps"), _At())
        visit(document.get("finally"), _At().runs_again())
        return found

    @staticmethod
    def _add(to: Questions, used: Questions, at: _At) -> None:
        to.plans_may_ask |= used.plans_may_ask
        to.has_unseen |= used.has_unseen
        to.secrets |= used.secrets
        to.tools |= used.tools
        to.unknown += [(*at.path, *below) for below in used.unknown]
        to.asked += [
            replace(
                each,
                path=(*at.path, *each.path),
                is_absorbed=at.is_absorbed or each.is_absorbed,
                reused_to=len(at.path) + each.reused_to if at.reused_to is None else at.reused_to,
            )
            for each in used.asked
        ]

    def _used(self, effect: dict[str, Any], folder: Path | None, came_in: Path | None) -> Questions:
        not_known = Questions(unknown=[()], has_unseen=True)
        inline = _text_in(effect, "inline")
        if inline:
            child = _parse_inline(inline)
            found = not_known if child is None else self.document(child, folder, came_in)
            if "{{" in inline:
                found.unknown.append(())
                found.has_unseen = True
            return found
        named = ((kind, _text_in(effect, kind)) for kind in ("ref", "path", "orchestration"))
        kind, value = next((each for each in named if each[1]), ("", ""))
        file = (
            None
            if not value or "{{" in value
            else follow_use(
                kind, value, parent_dir=folder, came_in=came_in, registry=self._registry,
                runtime=self._runtime,
            )
        )  # fmt: skip
        if file is None:
            return not_known
        key = (file.path, file.came_in)
        if key not in self._read:
            # A `use` that leads back to it is the run's own error.
            self._read[key] = not_known
            self._read[key] = self.document(load_orch(file.named), file.path.parent, file.came_in)
        return self._read[key]


def _named_in_headers(effect: Mapping[str, Any]) -> set[str]:
    params = effect.get("params")
    headers = params.get("headers") if isinstance(params, dict) else None
    values = headers.values() if isinstance(headers, dict) else ()
    return {ref.name for value in values if (ref := secret_ref(value))}


def variables_for_secrets(questions: Questions, runtime: Mapping[str, Any]) -> set[str]:
    """The environment variables from which the secrets come that these documents need.
    Where a step isn't known before it runs, it can need each of ``runtime.secrets``."""
    if questions.unknown:
        return variables_of_secrets(None, runtime)
    plugins = runtime.get("plugins")
    settings = [plugins.get(tool) for tool in questions.tools] if isinstance(plugins, dict) else []
    envs = [env_secret_refs(its.get("env")) for its in settings if isinstance(its, dict)]
    names = questions.secrets | {ref.name for env in envs for ref in env.values()}
    return variables_of_secrets(names, runtime)


def questions_of(
    document: Mapping[str, Any],
    *,
    root_name: str,
    root_path: Document | None,
    came_in: Path | None,
    runtime: dict[str, Any] | None,
    providers: Mapping[str, str],
) -> Questions:
    """What *document* and those that it uses ask. *providers* are those that a
    profile gives to steps, by their paths there; *came_in* as in
    :func:`~circuitry.core.cycle_check.iter_use_children`."""
    walk = _Walk(runtime, providers)
    folder, came_in = _start(root_path, came_in, registry=walk._registry, runtime=runtime)
    found = Questions()
    own = walk.document(document, folder, came_in, is_root=True)
    walk._add(found, own, _At((root_name,)))
    return found


def asks_itself(document: Mapping[str, Any]) -> bool:
    """Whether *document* asks something, or lets a plan do it, those that it uses
    left aside."""
    steps = [*_walk_effects(document.get("effects") or document.get("steps"))]
    steps += _walk_effects(document.get("finally"))
    return any(is_ask(step.get("provider")) or _lets_a_plan_ask(step) for step in steps)


def _lets_a_plan_ask(effect: Mapping[str, Any]) -> bool:
    allowed = effect.get("allow_tools")
    return isinstance(allowed, list) and any(is_ask(tool) for tool in allowed)


def _question(effect: dict[str, Any], at: _At) -> Question:
    params = effect.get("params")
    params = params if isinstance(params, dict) else {}
    has_params_json = effect.get("params_json") is not None
    form = written_form(params, step=at.path[-1] if at.path else "", has_params_json=has_params_json)
    return Question(
        at.path,
        tuple(form.without_default),
        is_single="fields" not in params,
        is_absorbed=at.is_absorbed,
        reused_to=len(at.path) if at.reused_to is None else at.reused_to,
    )


def unknown_answer(questions: Questions, answers: Answers) -> str | None:
    """Why one of the paths of *answers* can't be that of a question, or None."""
    paths = [question.path for question in questions.asked]
    for key in answers.given:
        if any(_parts_after(key, path) == [] for path in paths) or any(
            _parts_after(key, path) for path in questions.unknown
        ):
            continue
        names = list(dict.fromkeys(question.shown for question in questions.asked))
        hint, _meant = _did_you_mean(key, names)
        if not hint and names:
            more = len(names) - _NAMED_QUESTIONS
            hint = f" There are: {', '.join(names[:_NAMED_QUESTIONS])}"
            hint += f" and {more} more." if more > 0 else "."
        return f"--answers: No step asks a question at {key}.{hint}"
    return None


def without_answer(
    questions: Questions, answers: Answers, *, finished: Mapping[str, Any], since: str | None = None
) -> tuple[str | None, str | None]:
    """The questions that have neither an answer nor a default: why the run can't
    start, and a warning about those whose failure an ``on_error`` takes. Those
    that a resumed run has answered before (*finished*) aren't asked again; after a restart, also not
    those of a group that has failed in this try (*since*: ``core.resume.try_since``)."""
    is_finished = partial(is_over, since=since)
    hard, soft = (
        list(
            dict.fromkeys(
                _named(question)
                for question in questions.asked
                if question.without_default
                and question.is_absorbed is absorbed
                and answers.key_of(question.path) is None
                and not _is_finished(finished, question.path[: question.reused_to], is_finished)
            )
        )
        for absorbed in (False, True)
    )
    return (
        f"Nobody is asked in this run, and these questions have no default: {', '.join(hard)}. "
        "Give each a 'default', or an answer with --answers."
        if hard
        else None,
        f"Nobody is asked in this run, and these questions have no default: {', '.join(soft)}. "
        "Their steps fail, and the run goes on."
        if soft
        else None,
    )


def _named(question: Question) -> str:
    fields = "" if question.is_single else f" ({', '.join(question.without_default)})"
    return question.shown + fields


def _is_finished(state: Any, path: tuple[str, ...], is_finished: Callable[[Any], bool]) -> bool:
    """Whether the step at *path*, or a group that it is in, has finished. The
    document itself always runs."""
    root, *parts = path
    state = state.get(root)
    for part in parts:
        state = state.get(part) if isinstance(state, Mapping) else None
        if is_finished(state):
            return True
    return False
