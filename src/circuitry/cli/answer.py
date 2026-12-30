"""``cof answer``: what waits for a person, and an answer to it (#1052).

A run that asks puts its questions into a folder (``ask.folder``), so any terminal of
the same user can answer them, whichever of the two engines runs it.
"""

from __future__ import annotations

import json
import os
import signal
import sys
from datetime import datetime
from pathlib import Path
from typing import TYPE_CHECKING, Any

import typer
from rich.markup import escape

from ..output import ResilientConsole
from .console import console

# Every command loads this module. So what only this one needs, CEL among it, is loaded
# by the functions that use it.
if TYPE_CHECKING:
    from ..ask.drawn import Clock
    from ..ask.folder import Outcome, WaitingQuestion, WaitingRun
    from ..ask.sources import PlacesOfRun

    Waiting = tuple[WaitingRun, WaitingQuestion]

err_console = ResilientConsole(stderr=True)

_SOURCE = "cof answer"
_POLL_S = 0.05


class CannotAnswer(Exception):
    """Why nothing is answered."""


def answer_cmd(
    run: str | None = typer.Argument(
        None, help="The run: its id or the beginning of it, its label, or the name of its document."
    ),
    answer: str | None = typer.Argument(
        None, help="The answer to a question, or a JSON object with a value for each field of a form. One that begins with - goes behind --."
    ),
    set_values: list[str] | None = typer.Option(
        None, "--set", metavar="NAME=VALUE", help="The answer to one field of a form. Repeat it for others."
    ),
    step: str | None = typer.Option(
        None, "--step", metavar="PATH", help="The step that asks, if several do. Without pass numbers, it is any pass."
    ),
    json_out: bool = typer.Option(False, "--json", help="Output machine-readable JSON only."),
) -> None:
    """Show what waits for an answer, and answer it.

    Without an answer, this lists the questions. In a terminal it then shows the form of one.
    """
    from ..ask.folder import FolderError

    try:
        if os.environ.get("CIRCUITRY_RUN_ID"):
            raise CannotAnswer("a step of a run can't answer a question: that is for a person")
        found = _found(run, step)
        given = _given(answer, set_values or [])
        if given is not None:
            question = _only_one(found)
            outcome, value = _send(*question, given)
            _tell(*question, outcome, value, json_out=json_out)
        elif json_out:
            console.print_json(json.dumps([_as_json(*each) for each in found]))
        elif not found:
            console.print("No run waits for an answer.")
        elif sys.stdin.isatty() and sys.stderr.isatty():
            _ask(found)
        else:
            _list(found)
    except (CannotAnswer, FolderError) as exc:
        if json_out:
            console.print_json(json.dumps({"ok": False, "error": str(exc)}))
        else:
            err_console.print(f"[red]Error:[/red] {escape(str(exc))}", highlight=False, soft_wrap=True)
        raise typer.Exit(1) from None


def _found(name: str | None, step: str | None) -> list[Waiting]:
    """The questions of the runs that *name* means, the oldest first."""
    from ..ask.folder import waiting_runs
    from ..ask.sources import is_path_of

    runs = waiting_runs()
    if name is not None:
        for names in (_id_is, _id_begins, _is_called):
            named = [run for run in runs if names(run, name)]
            if named:
                break
        else:
            raise CannotAnswer(f"no run that is called '{name}' waits for an answer")
        runs = named
    found = [(run, question) for run in runs for question in run.questions]
    if step is not None:
        found = [each for each in found if is_path_of(step, str(each[1].data.get("path")))]
        if not found:
            raise CannotAnswer(f"no step '{step}' waits for an answer")
    return sorted(found, key=lambda each: str(each[1].data.get("asked_at")))


def _id_is(run: WaitingRun, name: str) -> bool:
    return run.data.get("run_id") == name


def _id_begins(run: WaitingRun, name: str) -> bool:
    return bool(name) and str(run.data.get("run_id")).startswith(name)


def _is_called(run: WaitingRun, name: str) -> bool:
    document = Path(str(run.data.get("document")))
    return name in (run.data.get("label"), run.data.get("name"), document.name, document.stem, str(document))


def _given(answer: str | None, set_values: list[str]) -> str | dict[str, str] | None:
    if not set_values:
        return answer
    if answer is not None:
        raise CannotAnswer("give the answer or --set, not both")
    given = {}
    for pair in set_values:
        name, is_there, value = pair.partition("=")
        if not is_there:
            raise CannotAnswer(f"--set takes NAME=VALUE, not '{pair}'")
        given[name.strip()] = value
    return given


def _only_one(found: list[Waiting]) -> Waiting:
    if not found:
        raise CannotAnswer("no run waits for an answer")
    if len(found) > 1:
        several = "; ".join(f"{_id(run)} {question.data['path']}" for run, question in found)
        raise CannotAnswer(f"several questions wait: name one by its run and with --step ({several})")
    return found[0]


def _id(run: WaitingRun) -> str:
    return str(run.data.get("run_id"))[:8]


def _places(run: WaitingRun) -> PlacesOfRun:
    from ..ask.sources import PlacesOfRun

    return PlacesOfRun(str(run.data.get("cwd", "")))


def _send(run: WaitingRun, question: WaitingQuestion, given: Any) -> tuple[Outcome, Any]:
    from ..ask.folder import NEWER_VERSION, FolderError, send
    from ..ask.form import check_answer, joined
    from ..ask.sources import object_in

    if question.is_of_a_newer_version:
        raise FolderError(NEWER_VERSION)
    form = question.data["form"]
    if form["single"] and isinstance(given, dict):
        raise CannotAnswer("this question has no fields: give its answer without --set")
    if not form["single"] and isinstance(given, str):
        try:
            given = object_in(given, form)
        except ValueError as exc:
            raise CannotAnswer(f"the answer can't be taken: {exc}") from None
    value, problems = check_answer(form, given, places=_places(run))
    if problems:
        why = joined(problem.sentence() for problem in problems)
        raise CannotAnswer(f"the answer can't be taken: {why}")
    return send(run, question, given, source=_SOURCE), value


def _tell(run: WaitingRun, question: WaitingQuestion, outcome: Outcome, value: Any, *, json_out: bool) -> None:
    from ..ask.form import joined
    from ..ask.plain import has_its_answer

    path = question.data["path"]
    is_taken = outcome.kind == "taken"
    # Only an answer that was taken has a value to show.
    said = has_its_answer(path, question.data["form"], value) if is_taken else {
        "refused": f"The run hasn't taken the answer: {joined(outcome.errors or ['it gave no reason'])}",
        "another": f"{path} has an answer from somebody else already.",
        "gone": "The run has ended, and hasn't taken the answer.",
        "waits": "The run hasn't looked at the answer yet. It will once it goes on.",
    }[outcome.kind]
    if json_out:
        told = {"ok": is_taken, "outcome": outcome.kind, "run_id": run.data.get("run_id"), "path": path}
        console.print_json(json.dumps({**told, **({} if is_taken else {"error": said})}))
    else:
        (console if is_taken else err_console).print(escape(said), highlight=False, soft_wrap=True)
    if not is_taken:
        raise typer.Exit(1)


def _as_json(run: WaitingRun, question: WaitingQuestion) -> dict[str, Any]:
    kept = ("run_id", "document", "name", "label", "engine", "cwd", "started_at")
    left = question.remaining_ms()
    clock = {} if left is None else {"remaining_ms": left[0], "stands": left[1]}
    asked = {key: value for key, value in question.data.items() if key != "v"}
    return {**{key: run.data[key] for key in kept if key in run.data}, **asked, **clock}


def _list(found: list[Waiting]) -> None:
    from ..ask.plain import duration

    for number, (run, question) in enumerate(found, 1):
        form, label = question.data.get("form") or {}, run.data.get("label")
        about = [f"Run {_id(run)}{f' ({label})' if label else ''}", f"asked at {_time(question.data.get('asked_at'))}"]
        left = question.remaining_ms()
        if left is not None:
            about.append("the countdown stands" if left[1] else f"{duration(left[0])} left")
        lines = (
            f"{number}. {question.data.get('document')} asks at {question.data.get('path')}: {form.get('title')}",
            f"   {', '.join(about)}",
        )
        for line in lines:
            console.print(escape(line), highlight=False, soft_wrap=True)


def _time(text: Any) -> str:
    try:
        return datetime.fromisoformat(text).astimezone().strftime("%Y-%m-%d %H:%M")
    except (TypeError, ValueError):
        return "an unknown time"


def _clock(question: WaitingQuestion) -> Clock:
    from ..ask.drawn import Clock

    left = question.remaining_ms()
    remaining_ms, stands = (None, False) if left is None else left
    try:
        since = datetime.fromisoformat(str(question.data.get("asked_at")))
        waited_s = max(0, int((datetime.now(since.tzinfo) - since).total_seconds()))
    except ValueError:
        waited_s = 0
    return Clock(waited_s, remaining_ms, stands)


def _end_with_cleanup() -> dict[signal.Signals, Any]:
    """A signal that would end this program at once ends it with its ``finally:``: the
    terminal has the settings of the form. And Ctrl-C in an editor is for the editor.
    What the signals did before."""
    from ..core.cancellation import process_token

    def end(signum: int, _frame: Any) -> None:
        raise SystemExit(128 + signum)

    def interrupt(signum: int, frame: Any) -> None:
        if not process_token().leaves_alone(signum):
            signal.default_int_handler(signum, frame)

    signums = [signal.SIGINT, signal.SIGTERM, *([signal.SIGHUP] if hasattr(signal, "SIGHUP") else [])]
    before = {signum: signal.getsignal(signum) for signum in signums}
    # Under `nohup`, a hangup changes nothing.
    before = {signum: handler for signum, handler in before.items() if handler is not signal.SIG_IGN}
    for signum in before:
        signal.signal(signum, interrupt if signum == signal.SIGINT else end)
    return before


def _ask(found: list[Waiting]) -> None:
    """Show the form of one of them in this terminal, until it has an answer."""
    from ..ask.folder import NEWER_VERSION, FolderError, Outcome, hold, let_go, send
    from ..ask.form import check_answer, joined
    from ..ask.plain import PlainForm, introduction
    from ..ask.terminal import LATER_KEY, Asked, own_terminal

    if len(found) > 1:
        _list(found)
        typed = typer.prompt("The number of the one to answer", default="", show_default=False, err=True).strip()
        if not typed:
            return None
        if not typed.isdecimal() or not 1 <= int(typed) <= len(found):
            raise CannotAnswer(f"there is no question {typed}")
        found = [found[int(typed) - 1]]
    [(run, question)] = found
    if question.is_of_a_newer_version:
        raise FolderError(NEWER_VERSION)
    terminal = own_terminal()
    if terminal is None:
        raise CannotAnswer("this terminal can't be used")
    left = question.remaining_ms()
    data = question.data if left is None else {**question.data, "countdown_ms": left[0]}
    form, places = question.data["form"], _places(run)
    how = f"{LATER_KEY} leaves the question open."
    asked = Asked(
        path=data["path"],
        title=form["title"],
        introduction=introduction(data, how=how, places=places),
        form=PlainForm(form, places=places),
        elsewhere=None,
        was_announced=True,
        question=data,
        places=places,
        clock=lambda: _clock(question),
    )
    terminal.ask(asked)
    is_held = False
    before = _end_with_cleanup()
    try:
        while os.path.exists(question.folder / "question.json"):
            typed_now = terminal.turn(asked)
            if typed_now is not None and typed_now.is_put_off:
                err_console.print("The run waits on.")
                return None
            if typed_now is not None and typed_now.is_answered:
                outcome = send(run, question, typed_now.answer, source=_SOURCE)
                if outcome.kind != "refused":
                    value, _problems = check_answer(form, typed_now.answer, places=places)
                    return _tell(run, question, outcome, value, json_out=False)
                terminal.refused(asked, joined(outcome.errors or ["it gave no reason"]))
            elif typed_now is not None and left is not None:
                is_held = True  # First, because Ctrl-C can come in between.
                hold(question, by=_SOURCE)
            terminal.wait(asked, _POLL_S)
        terminal.close(asked, None)
        gone = Outcome("another" if run.is_there() else "gone")
        _tell(run, question, gone, None, json_out=False)
    finally:
        terminal.stop()
        if is_held:
            let_go(question)
        for signum, handler in before.items():
            signal.signal(signum, handler)
