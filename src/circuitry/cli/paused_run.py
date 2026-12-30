"""A run that has died while a question was open, and how another one goes on with it (#1052).

Its folder (``ask.folder``) has its state, its questions with the answers that were
given since, and what repeats it, as ``last-run.json`` has it.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

from ..ask.folder import FolderError, WaitingRun, paused_runs, waiting_runs
from ..core.programs_of_run import RUN_ID


class CannotGoOn(Exception):
    """Why a run can't go on."""


def find_paused(run_id: str) -> WaitingRun | None:
    """The paused run with this id, or the beginning of it. None if there is none: it
    can be one of ``runtime.persistence``. Raises :class:`CannotGoOn` if the run is
    there, or if several begin like this."""
    if not run_id:
        return None
    try:
        there, paused = waiting_runs(), paused_runs()
    except FolderError as exc:
        raise CannotGoOn(str(exc)) from exc
    # A step's own run may have no question open, and isn't in the folder then.
    own = os.environ.get(RUN_ID, "")
    if own.startswith(run_id):
        raise CannotGoOn("This is a step of that run, so it can't go on with it.")
    named = [run for run in paused if str(run.data["run_id"]).startswith(run_id)]
    exact = [run for run in named if run.data["run_id"] == run_id]
    if len(exact or named) > 1:
        raise CannotGoOn(f"Several runs begin with '{run_id}': give more of the id.")
    if named:
        return (exact or named)[0]
    if any(str(run.data["run_id"]).startswith(run_id) for run in there):
        raise CannotGoOn(f"This run is still there, and waits: answer it with cof answer {run_id}")
    return None


def arguments_of(run: WaitingRun) -> dict[str, Any]:
    """What repeats *run*, for ``cof run``. Its state has the inputs and what an earlier
    run has left, so nothing of these is given again."""
    arguments = run.data.get("arguments")
    if not isinstance(arguments, dict) or not arguments.get("orchestration"):
        raise CannotGoOn("The program that started this run didn't save how to repeat it.")
    dropped = dict.fromkeys(("env_vars", "state", "from", "set", "from_run"))
    return {**arguments, **dropped, "cwd": run.data.get("cwd")}


def state_of(run: WaitingRun) -> dict[str, Any]:
    try:
        state = json.loads((run.folder / "state.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise CannotGoOn(f"The state of this run can't be read: {exc}") from exc
    if not isinstance(state, dict):
        raise CannotGoOn("The state of this run can't be read: it isn't a JSON object.")
    return state


def work_in_its_folder(run: WaitingRun) -> None:
    """The steps name their files from there."""
    folder = Path(str(run.data.get("cwd", "")))
    try:
        os.chdir(folder)
    except OSError as exc:
        raise CannotGoOn(f"The folder that this run worked in can't be used: {folder}: {exc.strerror}") from exc
