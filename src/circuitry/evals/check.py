"""What is wrong in the file of ``cof eval`` beside its document, all at once and before
anything runs: a step that isn't there, one that needs a stand-in and has none, a
condition on something that no run has."""

from __future__ import annotations

import copy
import difflib
import json
import re
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..core.document_text import Document, place_of
from ..core.finding import Finding, Replace
from ..core.stand_in import StandIns
from .file import Case, Evals, read_evals
from .secrets import Secrets
from .steps import Reach, Step, reach, read_steps, wrong_place

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.config import CircuitryConfig

__all__ = ["Checked", "check_evals", "stand_ins_of"]


@dataclass(frozen=True)
class Checked:
    evals: Evals
    #: The document that is measured, and its steps.
    orch: Mapping[str, Any]
    root: Step
    #: What a run ends after, as ``cof run --until`` takes it.
    until: str | None
    #: For each case, what its runs can get to.
    reaches: tuple[Reach, ...]
    #: The rules of the document that can't be proven. The runs don't try it again.
    not_proven: tuple[str, ...] = ()


def stand_ins_of(evals: Evals, case: Case) -> StandIns:
    """Those of one run of *case*."""
    return StandIns((case.stand_ins, evals.stand_ins), frozenset(evals.runs))


def check_evals(
    document: Document, data: Any, *, config: CircuitryConfig | None
) -> tuple[Checked | None, list[Finding], list[Finding]]:
    """What *data*, the content of the file at *document*, asks for, or all that is wrong
    in it; and what there is to say of the document that it measures."""
    from ..cli.orchestration_loader import load_orchestration_file
    from ..cli.runtime_shim import runtime_of_a_run, validate

    path = place_of(document)
    evals, wrong = read_evals(path, data)
    if evals is None:
        return None, wrong, []
    label = evals.document.name
    file_cache: dict[Path, bytes] = {}
    try:
        orch = load_orchestration_file(evals.document, file_cache=file_cache)
        if "effects" not in orch and "steps" not in orch:
            return None, [*wrong, Finding(f"of: {label} is no orchestration", "other", "of")], []
        report = validate(evals.document, config=config, skip_preflight=True, trust_document=True)
    except (OSError, ValueError) as exc:
        why = exc.strerror if isinstance(exc, OSError) and exc.strerror else str(exc)
        return None, [*wrong, Finding(f"of: {evals.of} can't be read: {why}", "other", "of")], []
    if not report["ok"]:
        says = "\n".join(f"  - {error}" for error in report["errors"])
        found = Finding(f"of: {label} has mistakes:\n{says}", "child-document", "of")
        return None, [*wrong, found], []
    runtime, _own = runtime_of_a_run(orch, config, trusted=True, document_name=label)
    root = read_steps(orch, root_path=evals.document, runtime=runtime, file_cache=file_cache)
    until, wrong_until = _until(evals, root)
    unknown = _unknown_names(evals, root)
    wrong += [*wrong_until, *unknown, *_wrong_inputs(evals, orch, root, label, wrong)]
    until_path = until.path if until is not None else None
    if until is None and evals.until is not None and not wrong_until:
        until_path = evals.until.removeprefix("prime.")
    reaches = tuple(reach(root, stand_ins_of(evals, case), until_path) for case in evals.cases)
    if until is not None and not all(each.gets_to_until for each in reaches):
        message = (
            f"until: no run ends after {evals.until!r}, as it is in a finally:, or in a step "
            "that has a stand-in"
        )
        wrong_until = [Finding(message, "invalid-value", "until")]
        wrong += wrong_until
    if not wrong_until and not unknown:
        # Otherwise it can be one of those that is meant.
        wrong += _missing_stand_ins(root, label, reaches)
        wrong += _questions_without_default(evals, reaches)
    for case, its in zip(evals.cases, reaches, strict=True):
        wrong += _wrong_places(case, root, its, ends=until is not None and not wrong_until)
    if wrong:
        return None, wrong, []
    ends_after = until.state_path if until is not None else until_path and f"prime.{until_path}"
    said = [Finding(f"{label}: {each}", "child-document") for each in report["warnings"]]
    not_proven = tuple(
        each["message"] for each in report["problems"] if each["code"] == "undecided-rule"
    )
    return Checked(evals, orch, root, ends_after, reaches, not_proven), [], said


def _until(evals: Evals, root: Step) -> tuple[Step | None, list[Finding]]:
    """The step that the runs end after. None without one, and for one that only a run
    can know."""
    if evals.until is None:
        return None, []
    path = evals.until.removeprefix("prime.")
    found = root.at(path)
    if "." not in evals.until:
        found = [step for step in root.inside() if step.name == path]
        paths = sorted({step.path for step in found})
        if len(paths) > 1:
            which = ", ".join(f"prime.{each}" for each in paths)
            message = f"until: there are several steps {path!r}: write one of {which}"
            return None, [Finding(message, "invalid-value", "until")]
    if found:
        return found[0], []
    if root.may_have(path):
        return None, []
    return None, [_no_such_step(root, path, "until", key=None)]


def _unknown_names(evals: Evals, root: Step) -> list[Finding]:
    wrong = [
        _no_such_step(root, name, f"runs[{index}]", key=None)
        for index, name in enumerate(evals.runs)
        if not root.may_have(name)
    ]
    places = [("stand_ins", evals.stand_ins)]
    places += [(f"{case.place}.stand_ins", case.stand_ins) for case in evals.cases]
    for place, values in places:
        wrong += [
            _no_such_step(root, name, place, key=name) for name in values if not root.may_have(name)
        ]
    for index, name in enumerate(evals.runs):
        if name in evals.stand_ins:
            message = f"runs[{index}]: {name!r} has a stand-in, so it doesn't run"
            wrong.append(Finding(message, "invalid-value", f"runs[{index}]"))
    return wrong


def _wrong_inputs(
    evals: Evals, orch: Mapping[str, Any], root: Step, label: str, known: Iterable[Finding]
) -> list[Finding]:
    """Inputs that the document doesn't have, so that a slip doesn't measure something
    else; and those that it needs, or needs to be of another kind."""
    from ..core.document_check import only_close_name
    from ..core.interface_inputs import check_interface_inputs

    interface = orch.get("interface")
    declared = interface.get("inputs") if isinstance(interface, Mapping) else None
    names = set(declared) if isinstance(declared, Mapping) else set()
    text = json.dumps(orch, default=str, ensure_ascii=False)
    names |= set(re.findall(r"\binput\.([A-Za-z_]\w*)", text))
    # Without an interface, something may take all of them, whatever they are called.
    takes_any = not declared and (
        re.search(r"\binput\b(?!\.\w)", text) is not None
        or any(step.kind in ("use", "reflector") for step in root.inside())
    )
    not_read = {finding.path for finding in known}
    wrong = []
    for case in evals.cases:
        place = f"{case.place}.inputs"
        unknown = [] if takes_any else [name for name in case.inputs if name not in names]
        left = names - set(case.inputs)
        for name in unknown:
            # A short name is less like the one that was meant.
            looks_like = difflib.get_close_matches(name, left, n=2, cutoff=0.7)
            meant = looks_like[0] if len(looks_like) == 1 else only_close_name(name, left)
            hint = f" — did you mean {meant!r}?" if meant is not None else ""
            message = f"{place}: {label} has no input {name!r}{hint}"
            wrong.append(Finding(message, "other", place, key=name))
        if unknown or place in not_read:
            continue
        try:
            check_interface_inputs(interface, copy.deepcopy(dict(case.inputs)), label="")
        except ValueError as exc:
            message = f"{place}: {Secrets(case.inputs).hidden(str(exc))}"
            wrong.append(Finding(message, "invalid-value", place if case.inputs else case.place))
    return wrong


def _no_such_step(root: Step, name: str, place: str, *, key: str | None) -> Finding:
    from ..core.document_check import only_close_name

    steps = [step for step in root.inside() if step.name is not None]
    bare = name.removeprefix("prime.")
    if bare != name and root.may_have(bare):
        meant: str | None = bare
    else:
        known = {step.path for step in steps} if "." in name else {str(step.name) for step in steps}
        meant = only_close_name(name, known)
    hint = f" — did you mean {meant!r}?" if meant is not None else ""
    fix = Replace(meant) if meant is not None and key is None else None
    return Finding(f"{place}: there is no step {name!r}{hint}", "other", place, key=key, fix=fix)


def _missing_stand_ins(root: Step, label: str, reaches: Iterable[Reach]) -> list[Finding]:
    """One mistake for all of them, with the lines to add."""
    missing: dict[int, Step] = {}
    for its in reaches:
        missing.update((id(step), step) for step in its.missing)
    steps = list(missing.values())
    wrong = []
    for step in steps:
        if step.name is None:
            around = f" in {step.path!r}" if step.path else ""
            message = (
                f"stand_ins: a step of type {step.kind!r}{around} of {label} can do something "
                "outside of a run, and has no name. Name it in the document: then it can have "
                "a stand-in, or be named under runs:"
            )
            wrong.append(Finding(message, "missing-key", "stand_ins"))
    named = {step.path: step for step in steps if step.name is not None}
    if named:
        add = {_key_of(path, root): step for path, step in named.items()}
        width = max(map(len, add)) + 5
        lines = [f"    {f'{key}: ' + chr(34) * 2:{width}} # {step.what}" for key, step in add.items()]
        message = "\n".join(
            [
                (
                    f"stand_ins: these steps of {label} can do something outside of a run. In an "
                    "eval they don't run. Give each the value that it has instead:"
                ),
                "  stand_ins:",
                *lines,
                f"Or let one run for real, each time: runs: [{next(iter(add))}]",
            ]
        )
        wrong.append(Finding(message, "missing-key", "stand_ins"))
    return wrong


def _questions_without_default(evals: Evals, reaches: Iterable[Reach]) -> list[Finding]:
    """Nobody is asked in an eval, also by a step that runs for real."""
    from ..ask.step import written_form

    wrong = []
    asks = {id(step): step for its in reaches for step in its.runs if step.is_question}
    missing = {id(step) for its in reaches for step in its.missing}
    for step in (step for key, step in asks.items() if key not in missing):
        params = step.effect.get("params")
        form = written_form(
            params if isinstance(params, dict) else {},
            step=step.name or "",
            has_params_json=step.effect.get("params_json") is not None,
        )
        if form.without_default:
            index = next(
                (at for at, name in enumerate(evals.runs) if name in (step.path, step.name)), 0
            )
            message = (
                f"runs[{index}]: {step.path!r} asks a person. Nobody is asked in an eval, and the "
                "question has no default: give it one, or a stand-in"
            )
            wrong.append(Finding(message, "missing-key", f"runs[{index}]"))
    return wrong


def _key_of(path: str, root: Step) -> str:
    """The name of the step, if no other has it."""
    name = path.rpartition(".")[2]
    return path if len({step.path for step in root.inside() if step.name == name}) > 1 else name


def _wrong_places(case: Case, root: Step, its: Reach, *, ends: bool) -> list[Finding]:
    from ..core.cel_eval import CelError, state_paths

    stands_in = {id(step) for step in its.stand_ins}
    can_begin = stands_in | {id(step) for step in its.runs}
    wrong = []
    for index, expr in enumerate(case.expect):
        place = case.place_of_expect(index)
        try:
            paths = state_paths(expr)
        except CelError:
            continue  # That has been said.
        for path in dict.fromkeys(paths):
            if path.split(".")[1] != "prime":
                continue
            why = wrong_place(root, path, stands_in, can_begin if ends else None)
            if why is not None:
                message = f"{place}: no run has {path}: {why}"
                wrong.append(Finding(message, "unknown-state-path", place))
    return wrong
