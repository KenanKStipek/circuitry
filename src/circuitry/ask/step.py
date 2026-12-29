"""An ``ask`` step as the document has it: which keys it takes, and its form.

The same check runs when the document is compiled, where what has a tag in it
is left open, and when the step runs, when everything is known.
"""

from __future__ import annotations

from collections.abc import Collection, Mapping
from typing import Any

from ..core.finding import Finding, Rename
from .form import Places, Problem, Reading, joined, read_form

PROVIDER = "ask"

#: The keys that other tools take beside ``params``, and why this one doesn't.
REFUSED_STEP_KEYS: dict[str, str] = {
    "timeout_ms": "it waits as long as it takes; 'countdown' in its params sets a time",
    "retries": "a question is asked once",
    "group": "it takes no place from other steps",
    "prompt": "write 'question' in its params",
    "model": "a person answers it",
}


def is_ask(provider: object) -> bool:
    return isinstance(provider, str) and provider.strip().lower() == PROVIDER


def known_when_it_runs(value: Any) -> bool:
    """If *value* is a ``{from: ...}`` or a text with a tag in it."""
    from ..core.tool import param_reference

    if isinstance(value, str):
        return "{{" in value
    return param_reference(value) is not None


def refused_step_keys(given: Collection[str]) -> list[Problem]:
    """What is wrong with these keys of the step itself."""
    return [
        Problem("", f"an 'ask' step takes no '{key}': {why}", key=key)
        for key, why in REFUSED_STEP_KEYS.items()
        if key in given
    ]


def written_form(params: Mapping[Any, Any], *, step: str, has_params_json: bool) -> Reading:
    """What is known of the form before the step runs."""
    return read_form(params, step=step, is_open=known_when_it_runs, more_to_come=has_params_json)


def form_of_run(params: Mapping[Any, Any], *, step: str, places: Places) -> Reading:
    """The form of rendered *params*."""
    return read_form(params, step=step, places=places)


def step_mistake(effect: Mapping[str, Any], *, name: str, effect_path: str) -> ValueError | None:
    """The error of ``cof check`` for a wrong ``ask`` step. Its sentence has all
    of the mistakes, and its finding each by itself, with its own place."""
    params = effect.get("params")
    params = params if isinstance(params, dict) else {}
    has_params_json = effect.get("params_json") is not None
    given = [key for key in REFUSED_STEP_KEYS if effect.get(key) is not None]
    about_step = refused_step_keys(given)
    about_params = written_form(params, step=name, has_params_json=has_params_json).problems
    if not about_step and not about_params:
        return None
    owner = f"Tool effect '{name}' (ask) at '{effect_path}': "
    parts = [Finding(owner + p.message, "misplaced-key", None, key=p.key) for p in about_step]
    for problem in about_params:
        is_typo = problem.message.startswith("unknown key")
        parts.append(
            Finding(
                owner + problem.sentence("params"),
                "unknown-key" if is_typo else "invalid-params",
                None,
                at=f"params.{problem.at}" if problem.at else "params",
                key=problem.key,
                fix=Rename(problem.meant) if problem.meant is not None else None,
            )
        )
    sentences = [part.removeprefix(owner) for part in parts]
    return ValueError(
        Finding(owner + joined(sentences), "invalid-params", None, at="params", parts=parts)
    )
