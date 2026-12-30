"""``cof answer``: what waits for a person, and an answer to it (#1052).

A run that asks puts its questions into a folder (``ask.folder``), so any terminal of
the same user can answer them, whichever of the two engines runs it. A run that has died
meanwhile goes on in this terminal once it has an answer (``cli.paused_run``).
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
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

    #: Without a question, it is a paused run that waits for no answer any more.
    Waiting = tuple[WaitingRun, WaitingQuestion | None]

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
    no_start: bool = typer.Option(
        False, "--no-start", help="Leave the answer of a paused run beside its question, and don't let the run go on now."
    ),
    forget: bool = typer.Option(
        False, "--forget", help="Remove a paused run, with its questions and what it has done so far."
    ),
    yes: bool = typer.Option(False, "--yes", help="With --forget: don't ask first."),
    json_out: bool = typer.Option(False, "--json", help="Output machine-readable JSON only. A paused run doesn't go on then."),
) -> None:
    """Show what waits for an answer, and answer it.

    Without an answer, this lists the questions. In a terminal it then shows the form of one.
    A run that isn't there any more, because the computer has restarted, goes on in this
    terminal after the answer.
    """
    from ..ask.folder import FolderError

    try:
        if os.environ.get("CIRCUITRY_RUN_ID"):
            raise CannotAnswer("a step of a run can't answer a question: that is for a person")
        found = _found(run, step)
        given = _given(answer, set_values or [])
        goes_on: WaitingRun | None = None
        if yes and not forget:
            raise CannotAnswer("--yes is only for --forget")
        if forget:
            if given is not None or no_start or step is not None:
                raise CannotAnswer("--forget is for a whole run, and takes no answer")
            _forget(run, found, yes=yes, json_out=json_out)
        elif given is not None:
            goes_on = _answer(*_only_one(found), given, starts=not no_start, json_out=json_out)
        elif json_out:
            console.print_json(json.dumps([_as_json(*each) for each in found]))
        elif not found:
            console.print("No run waits for an answer.")
        elif run is not None and [question for _run, question in found] == [None]:
            goes_on = _checked(found[0][0])
        elif sys.stdin.isatty() and sys.stderr.isatty():
            goes_on = _ask(found, starts=not no_start)
        else:
            _list(found)
    except (CannotAnswer, FolderError) as exc:
        if json_out:
            console.print_json(json.dumps({"ok": False, "error": str(exc)}))
        else:
            err_console.print(f"[red]Error:[/red] {escape(str(exc))}", highlight=False, soft_wrap=True)
        raise typer.Exit(1) from None
    if goes_on is not None and no_start:
        engine = goes_on.data.get("engine", "cof")
        console.print(f"The run goes on with: {engine} run --resume {_id(goes_on)}", highlight=False)
    elif goes_on is not None:
        _go_on(goes_on)


def _found(name: str | None, step: str | None) -> list[Waiting]:
    """The questions of the runs that *name* means, the oldest first."""
    from ..ask.folder import all_runs
    from ..ask.sources import is_path_of

    runs = all_runs()
    if name is not None:
        for names in (_id_is, _id_begins, _is_called):
            named = [run for run in runs if names(run, name)]
            if named:
                break
        else:
            raise CannotAnswer(f"no run that is called '{name}' waits for an answer")
        runs = named
    found: list[Waiting] = []
    for run in runs:
        # That of a run that is there looks at its answer just now.
        waits = [it for it in run.questions if not (run.is_paused and it.is_answered)]
        found += [(run, question) for question in waits] or [(run, None)]
    if step is not None:
        found = [(run, it) for run, it in found if it is not None and is_path_of(step, str(it.data.get("path")))]
        if not found:
            raise CannotAnswer(f"no step '{step}' waits for an answer")
    return sorted(found, key=_since)


def _since(waiting: Waiting) -> str:
    run, question = waiting
    return str(run.data.get("started_at") if question is None else question.data.get("asked_at"))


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


def _only_one(found: list[Waiting]) -> tuple[WaitingRun, WaitingQuestion]:
    asked = [(run, question) for run, question in found if question is not None]
    if not asked and found:
        run = found[0][0]
        raise CannotAnswer(f"{_id(run)} waits for no answer any more. It goes on with: cof answer {_id(run)}")
    if not asked:
        raise CannotAnswer("no run waits for an answer")
    if len(asked) > 1:
        several = "; ".join(f"{_id(run)} {question.data['path']}" for run, question in asked)
        raise CannotAnswer(f"several questions wait: name one by its run and with --step ({several})")
    return asked[0]


def _checked(run: WaitingRun) -> WaitingRun:
    """*run*, if it can go on as far as that is known."""
    from .paused_run import why_not

    why = why_not(run)
    if why is not None:
        raise CannotAnswer(f"this run can't go on: {why}")
    return run


def _answer(
    run: WaitingRun, question: WaitingQuestion, given: Any, *, starts: bool, json_out: bool
) -> WaitingRun | None:
    """The run, if it is a paused one that goes on now."""
    from ..ask.folder import leave_answer, send
    from ..ask.plain import has_its_answer

    given, value = _valid(run, question, given)
    if not run.is_paused:
        outcome = send(run, question, given, source=_SOURCE)
        _tell(run, question, outcome, value, json_out=json_out)
        return None
    if starts:
        _checked(run)
    outcome = leave_answer(question, given, source=_SOURCE)
    if outcome.kind != "waits":
        _tell(run, question, outcome, value, json_out=json_out)
    if json_out:
        told = {"ok": True, "outcome": "waits", "run_id": run.data["run_id"], "path": question.data["path"]}
        console.print_json(json.dumps({**told, "goes_on_with": _command(run)[0]}))
        return None
    said = has_its_answer(question.data["path"], question.data["form"], value)
    err_console.print(escape(said), highlight=False, soft_wrap=True)
    return run


def _command(run: WaitingRun) -> tuple[list[str], str]:
    """What goes on with *run*, and what to say of it. The engine is its own, if it is
    installed here."""
    command = ["run", "--resume", str(run.data["run_id"])]
    is_electricity = run.data.get("engine") == "electricity"
    electricity = shutil.which("electricity") if is_electricity else None
    # Windows finds one in this folder first, and it can be anybody's.
    if electricity is not None and os.path.isabs(electricity):
        return [electricity, *command], "goes on in this terminal"
    said = "goes on in this terminal"
    if is_electricity:
        said += ", with cof, because electricity isn't installed here"
    return [*_own_program(), *command], said


#: `python -m` would look into the folder that somebody answers from before anything else,
#: and import a `yaml.py` that is there. `-P` against that isn't in Python 3.10.
_WITHOUT_THIS_FOLDER = (
    "import sys; sys.path[:] = [folder for folder in sys.path if folder]; sys.argv[0] = 'cof'; "
    "from circuitry.cli.app import main; main()"
)


def _own_program() -> list[str]:
    """What starts the `cof` that this is."""
    # Not by its name alone: that can be another one. Windows gives it without its ending.
    installed = shutil.which(os.path.abspath(sys.argv[0]))
    if installed is not None and Path(installed).stem == "cof":
        return [installed]
    return [sys.executable, "-c", _WITHOUT_THIS_FOLDER]


def _go_on(run: WaitingRun) -> None:
    """This program becomes the one that goes on with *run*."""
    command, said = _command(run)
    err_console.print(escape(f"{_document(run)} {said}."), highlight=False, soft_wrap=True)
    sys.stdout.flush()
    sys.stderr.flush()
    if os.name == "posix":
        os.execv(command[0], command)
    process = subprocess.Popen(command)
    while True:
        try:
            raise typer.Exit(process.wait())
        except KeyboardInterrupt:
            continue  # It is for the run.


def _forget(name: str | None, found: list[Waiting], *, yes: bool, json_out: bool) -> None:
    from ..ask.folder import forget

    runs = {str(run.folder): run for run, _question in found}
    if name is None or len(runs) != 1:
        raise CannotAnswer("--forget needs the id of one run")
    [run] = runs.values()
    if not run.is_paused:
        raise CannotAnswer("this run is still there: Ctrl-C in its terminal stops it")
    lost = (
        f"{_document(run)} from {_time(run.data.get('started_at'))} is forgotten then: its questions, their "
        "answers, and what it has done so far. What its finally: would do isn't done."
    )
    if not json_out:
        err_console.print(escape(lost), highlight=False, soft_wrap=True)
    if not yes:
        if json_out or not sys.stdin.isatty():
            raise CannotAnswer("--forget asks first: say --yes if nobody is there")
        if not typer.confirm("Forget it?", default=False, err=True):
            return
    forget(run)
    if json_out:
        console.print_json(json.dumps({"ok": True, "outcome": "forgotten", "run_id": run.data["run_id"]}))
    else:
        console.print("Forgotten.")


def _id(run: WaitingRun) -> str:
    return str(run.data.get("run_id"))[:8]


def _document(run: WaitingRun) -> str:
    return Path(str(run.data.get("document"))).name


def _places(run: WaitingRun) -> PlacesOfRun:
    from ..ask.sources import PlacesOfRun

    return PlacesOfRun(str(run.data.get("cwd", "")))


def _valid(run: WaitingRun, question: WaitingQuestion, given: Any) -> tuple[Any, Any]:
    """The answer to send, and the value that it comes to."""
    from ..ask.folder import NEWER_VERSION, FolderError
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
    return given, value


def _tell(run: WaitingRun, question: WaitingQuestion, outcome: Outcome, value: Any, *, json_out: bool) -> None:
    from ..ask.form import joined
    from ..ask.plain import has_its_answer

    path = question.data["path"]
    is_taken = outcome.kind == "taken"
    # Only an answer that was taken has a value to show.
    said = has_its_answer(path, question.data["form"], value) if is_taken else {
        "refused": f"The run hasn't taken the answer: {joined(outcome.errors or ['it gave no reason'])}",
        "another": f"{path} has an answer from somebody else already.",
        "gone": "Somebody else goes on with this run already, and the question isn't open there."
        if run.is_paused
        else f"The run isn't there any more, but it has the answer. It goes on with: cof answer {_id(run)}"
        if question.is_answered and _is_paused_now(run)
        else "The run has ended, and hasn't taken the answer.",
        "waits": "The run hasn't looked at the answer yet. It will once it goes on.",
    }[outcome.kind]
    if json_out:
        told = {"ok": is_taken, "outcome": outcome.kind, "run_id": run.data.get("run_id"), "path": path}
        console.print_json(json.dumps({**told, **({} if is_taken else {"error": said})}))
    else:
        (console if is_taken else err_console).print(escape(said), highlight=False, soft_wrap=True)
    if not is_taken:
        raise typer.Exit(1)


def _is_paused_now(run: WaitingRun) -> bool:
    from ..ask.folder import all_runs

    return any(other.is_paused and other.folder == run.folder for other in all_runs())


def _as_json(run: WaitingRun, question: WaitingQuestion | None) -> dict[str, Any]:
    from .paused_run import why_not

    kept = ("run_id", "document", "name", "label", "engine", "cwd", "started_at")
    told: dict[str, Any] = {key: run.data[key] for key in kept if key in run.data}
    if question is not None:
        told |= {key: value for key, value in question.data.items() if key != "v"}
        left = question.remaining_ms()
        told |= {} if left is None else {"remaining_ms": left[0], "stands": left[1]}
    if run.is_paused:
        why = why_not(run)
        told |= {"paused": True, **({} if why is None else {"cannot_go_on": why})}
    return told


def _list(found: list[Waiting]) -> None:
    from ..ask.plain import duration
    from .paused_run import why_not

    for number, (run, question) in enumerate(found, 1):
        label = run.data.get("label")
        about = [f"Run {_id(run)}{f' ({label})' if label else ''}"]
        if run.is_paused:
            about.append("paused, not running")
        if question is None:
            lines = [f"{number}. {_document(run)} waits for no answer any more, and can go on: cof answer {_id(run)}"]
            about.append(f"started at {_time(run.data.get('started_at'))}")
        else:
            form = question.data.get("form") or {}
            asks = f"{question.data.get('document')} asks at {question.data.get('path')}"
            lines = [f"{number}. {asks}: {form.get('title')}"]
            about.append(f"asked at {_time(question.data.get('asked_at'))}")
            left = question.remaining_ms()
            if left is not None:
                about.append("the countdown stands" if left[1] else f"{duration(left[0])} left")
        lines.append(f"   {', '.join(about)}")
        why = why_not(run) if run.is_paused else None
        if why is not None:
            lines.append(f"   It can't go on: {why}")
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


def _ask(found: list[Waiting], *, starts: bool = True) -> WaitingRun | None:
    """Show the form of one of them in this terminal, until it has an answer. The run, if
    it is a paused one that goes on now."""
    from ..ask.folder import (
        NEWER_VERSION,
        FolderError,
        Outcome,
        hold,
        leave_answer,
        let_go,
        send,
    )
    from ..ask.form import check_answer, joined
    from ..ask.plain import PlainForm, has_its_answer, introduction
    from ..ask.terminal import LATER_KEY, Asked, own_terminal

    # Nothing goes on that nobody has named.
    if len(found) > 1 or found[0][1] is None:
        _list(found)
        typed = typer.prompt("The number of the one to answer", default="", show_default=False, err=True).strip()
        if not typed:
            return None
        if not typed.isdecimal() or not 1 <= int(typed) <= len(found):
            raise CannotAnswer(f"there is no question {typed}")
        found = [found[int(typed) - 1]]
    [(run, question)] = found
    if run.is_paused and (starts or question is None):
        _checked(run)
    if question is None:
        return run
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
        form=PlainForm(form, places=places, filled_in=data.get("filled_in")),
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
                err_console.print("The question stays open." if run.is_paused else "The run waits on.")
                return None
            if typed_now is not None and typed_now.is_answered:
                if run.is_paused:
                    outcome = leave_answer(question, typed_now.answer, source=_SOURCE)
                    if outcome.kind == "waits":
                        value, _problems = check_answer(form, typed_now.answer, places=places)
                        terminal.close(asked, has_its_answer(data["path"], form, value))
                        return run
                else:
                    outcome = send(run, question, typed_now.answer, source=_SOURCE)
                if outcome.kind != "refused":
                    value, _problems = check_answer(form, typed_now.answer, places=places)
                    _tell(run, question, outcome, value, json_out=False)
                    return None
                terminal.refused(asked, joined(outcome.errors or ["it gave no reason"]))
            elif typed_now is not None and left is not None and not run.is_paused:
                is_held = True  # First, because Ctrl-C can come in between.
                hold(question, by=_SOURCE)
            terminal.wait(asked, _POLL_S)
        terminal.close(asked, None)
        gone = Outcome("another" if run.is_there() else "gone")
        _tell(run, question, gone, None, json_out=False)
        return None
    finally:
        terminal.stop()
        if is_held:
            let_go(question)
        for signum, handler in before.items():
            signal.signal(signum, handler)
