"""A run that has died while a question was open, and how another one goes on with it (#1052).

Its folder (``ask.folder``) has its state, its questions with the answers that were
given since, and what repeats it, as ``last-run.json`` has it.
"""

from __future__ import annotations

import json
import os
from collections.abc import Collection
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..core.programs_of_run import RUN_ID

# Every command loads this module, and only few of them the questions.
if TYPE_CHECKING:
    from ..ask.folder import WaitingRun
    from .document_consent import EarlierRun


class CannotGoOn(Exception):
    """Why a run can't go on."""


def find_paused(run_id: str) -> WaitingRun | None:
    """The paused run with this id, or the beginning of it. None if there is none: it
    can be one of ``runtime.persistence``. Raises :class:`CannotGoOn` if the run is
    there, or if several begin like this, and ``FolderError`` if the folder for questions
    can't be used."""
    if not run_id:
        return None
    from ..ask.folder import all_runs

    runs = all_runs()
    # A step's own run may have no question open, and isn't in the folder then.
    own = os.environ.get(RUN_ID, "")
    if own.startswith(run_id):
        raise CannotGoOn("This is a step of that run, so it can't go on with it.")
    runs = [run for run in runs if str(run.data["run_id"]).startswith(run_id)]
    named = [run for run in runs if run.is_paused]
    exact = [run for run in named if run.data["run_id"] == run_id]
    if len(exact or named or runs) > 1:
        raise CannotGoOn(f"Several runs begin with '{run_id}': give more of the id.")
    if named:
        return (exact or named)[0]
    if runs:
        raise CannotGoOn(f"This run is still there, and waits: answer it with cof answer {str(runs[0].data['run_id'])[:8]}")
    return None


def arguments_of(run: WaitingRun) -> dict[str, Any]:
    """What repeats *run*, for ``cof run``. Its state has the inputs and what an earlier
    run has left, so nothing of these is given again. How it is shown is for the terminal
    in which it goes on."""
    arguments = run.data.get("arguments")
    if not isinstance(arguments, dict) or not arguments.get("orchestration"):
        raise CannotGoOn("The program that started this run didn't save how to repeat it.")
    dropped = dict.fromkeys(("env_vars", "state", "from", "set", "from_run"))
    shown = ("json_out", "print_state", "quiet", "tail")
    kept = {key: value for key, value in arguments.items() if key not in shown}
    return {**kept, **dropped, "cwd": run.data.get("cwd")}


def state_of(run: WaitingRun) -> dict[str, Any]:
    from ..ask.folder import GoesOnAlready

    try:
        state = json.loads((run.folder / "state.json").read_text(encoding="utf-8"))
    except FileNotFoundError as exc:
        # It was there when this run was found.
        raise CannotGoOn(str(GoesOnAlready())) from exc
    except (OSError, ValueError) as exc:
        raise CannotGoOn(f"The state of this run can't be read: {exc}") from exc
    if not isinstance(state, dict):
        raise CannotGoOn("The state of this run can't be read: it isn't a JSON object.")
    since = run.data.get("done_since")
    since = since if isinstance(since, str) else ""
    _forget_what_ended_before(since, state.get(run.data.get("name") or "prime"))
    return state


def _forget_what_ended_before(since: str, node: Any) -> bool:
    """Of a step that an earlier run has done, *node* keeps only what it produced: the
    run began with that (``--state``), and still has to do the step. Whether a step in *node*
    has begun since."""
    from ..core.loop import PASS_KEY
    from ..core.saved_state import LAST_REF_KEY
    from ..core.tree_passes import finished_passes

    if not isinstance(node, dict):
        return False
    meta = node.get("meta")
    meta = meta if isinstance(meta, dict) else {}
    # Both engines write these in UTC, so that their order is the one of the texts.
    is_older = "" < str(meta.get("completed_at") or meta.get("created_at") or "") < since
    if is_older:
        del node["meta"]
    has_begun = bool(meta) and not is_older
    ended = (meta.get(field) or [] for field in ("completed_passes", "failed_passes"))
    finished = {*(number for passes in ended for number in passes), *finished_passes(meta)}
    passes = {f"iter_{number}" for number in finished}
    not_begun = []
    for name, below in node.items():
        if name in ("value", "meta"):
            continue
        if _forget_what_ended_before(since, below):
            has_begun = True
        elif below and PASS_KEY.match(name) and name not in passes:
            not_begun.append(name)
    if meta and not is_older:
        # The loop hasn't got to these passes, and asks its `while` before each.
        for name in not_begun:
            del node[name]
            if node.get("last") == {LAST_REF_KEY: name}:
                del node["last"]
    return has_begun


def work_in_its_folder(run: WaitingRun) -> None:
    """The steps name their files from there."""
    folder = Path(str(run.data.get("cwd", "")))
    try:
        os.chdir(folder)
    except OSError as exc:
        raise CannotGoOn(f"The folder that this run worked in can't be used: {folder}: {exc.strerror}") from exc


def variables_in_run_json(needed: Collection[str]) -> dict[str, Any]:
    """What ``run.json`` has of the environment variables that a run has *needed*: the names
    of those that are set, and no value. One that never was set stops nobody later."""
    names = sorted(name for name in needed if os.environ.get(name))
    return {"variables": names} if names else {}


def _lacks_variables(run: WaitingRun) -> str | None:
    """What is missing here of :func:`variables_in_run_json`."""
    names = run.data.get("variables")
    names = [name for name in names if isinstance(name, str)] if isinstance(names, list) else []
    missing = [name for name in names if not os.environ.get(name)]
    if not missing:
        return None
    if len(missing) == 1:
        return f"It needs the environment variable {missing[0]}, which isn't set here."
    return f"It needs these environment variables, which aren't set here: {', '.join(missing)}"


def check_variables_of(run: WaitingRun) -> None:
    """Before anything of the run begins. Raises :class:`CannotGoOn`."""
    lacks = _lacks_variables(run)
    if lacks is not None:
        raise CannotGoOn(f"This run can't go on: {lacks}")


def why_not(run: WaitingRun) -> str | None:
    """Why *run* can't go on, as far as that shows without starting it."""
    folder = str(run.data.get("cwd", ""))
    try:
        arguments = arguments_of(run)
    except CannotGoOn as exc:
        return str(exc)
    if not os.path.isdir(folder):
        return f"The folder that this run worked in has gone: {folder}"
    text = Path(folder, str(arguments["orchestration"]))
    if not text.is_file():
        return f"Its document has gone: {text}"
    # What stands for another document is only compared when the run goes on.
    if not arguments.get("as") and _has_changed(text, run.data.get("document_hash")):
        return f"{text} has changed since. To go on all the same: {_resumes(run)} --force"
    return _lacks_variables(run)


def _resumes(run: WaitingRun) -> str:
    return f"cof run --resume {str(run.data['run_id'])[:8]}"


def begins_again(run: WaitingRun) -> list[str]:
    """What a person has to know about a *run* that goes on: which documents that it uses,
    and had begun, have changed since."""
    files = dict.fromkeys(file for file, _entry in _begun_and_changed(run))
    return [f"{file} has changed since. It begins again, and asks its questions again." for file in files]


def _begun_and_changed(run: WaitingRun, runtime: dict[str, Any] | None = None) -> list[tuple[Path, Path | None]]:
    from .kept_steps import begun_and_changed

    try:
        state = state_of(run)
    except CannotGoOn:
        return []
    root = state.get(run.data.get("name") or "prime")
    return list(begun_and_changed(root, Path(str(run.data.get("cwd", ""))), runtime))


def allowed_in_run_json(capabilities: Collection[str], documents: dict[str, str]) -> dict[str, Any]:
    """What ``run.json`` has of ``--allow-capabilities``, and of the *documents* that were
    asked about then, each with its digest."""
    return {"allowed": {"capabilities": sorted(capabilities), "documents": documents}} if capabilities else {}


def consent_of(run: WaitingRun, runtime: dict[str, Any] | None) -> EarlierRun:
    """What *run* was given (:func:`allowed_in_run_json`), for the one that goes on with it."""
    from .document_consent import EarlierRun

    allowed = run.data.get("allowed")
    allowed = allowed if isinstance(allowed, dict) else {}
    capabilities, documents = allowed.get("capabilities"), allowed.get("documents")
    capabilities = [str(name) for name in capabilities] if isinstance(capabilities, list) else []
    document = Path(str(run.data.get("cwd", "")), str(arguments_of(run)["orchestration"]))
    is_another = not arguments_of(run).get("as") and _has_changed(document, run.data.get("document_hash"))
    entries = (entry for _file, entry in _begun_and_changed(run, runtime) if entry is not None)
    return EarlierRun(
        capabilities=frozenset(capabilities),
        documents=documents if isinstance(documents, dict) else {},
        changed=list(dict.fromkeys(entries)) if capabilities else [],
        command=_resumes(run) + (" --force" if is_another else ""),
    )


def _has_changed(document: Path, digest: Any) -> bool:
    """False if that can't be told: the run says why itself."""
    from ..core.prompt_compose import document_content_digest
    from ..core.prompt_files import document_folder
    from .library_sources import LibraryRegistry, confinement_root_for_document
    from .orchestration_loader import load_orchestration_file

    registry = LibraryRegistry.default()
    try:
        root = confinement_root_for_document(
            document,
            document_folder(document),
            library_registry=registry,
            is_cache_path=registry.is_cache_path(document),
        )
        now = document_content_digest(document, load_orchestration_file(document), confinement_root=root)
    except Exception:
        return False
    return isinstance(digest, str) and now != digest


def as_finished(node: Any, since: str) -> Any:
    """A copy of *node* for ``until_error``, which asks what a resumed run reuses: what had
    failed in the try since *since* looks finished, because it isn't run again either."""
    from ..core.resume import has_ended

    if not isinstance(node, dict):
        return node
    meta = node.get("meta")
    copy = {
        key: below if key in ("value", "meta") else as_finished(below, since)
        for key, below in node.items()
    }
    if not isinstance(meta, dict):
        return copy
    passes = [*(meta.get("completed_passes") or []), *(meta.get("failed_passes") or [])]
    records = meta.get("unnamed")
    copy["meta"] = {**meta, **({"completed_passes": passes} if passes else {})}
    if has_ended(node, since):
        copy["meta"]["error"] = None
    if isinstance(records, dict):
        copy["meta"]["unnamed"] = {
            place: as_finished({"meta": record}, since)["meta"] for place, record in records.items()
        }
    return copy
