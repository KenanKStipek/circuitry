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
import time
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
#: Fewer characters could be a number of the list, and are the beginning of many ids.
_SHORTEST_BEGINNING = 4
_MAX_TITLE = 40
#: How long a step takes at most, as a rule, from when it begins until it has asked.
_ASKS_WITHIN_S = 3.0
_GOES_ON_ELSEWHERE = "somebody else goes on with this run just now. Send it again in a moment"


class CannotAnswer(Exception):
    """Why nothing is answered."""


def answer_cmd(
    run: str | None = typer.Argument(
        None, help="The run: its label, the name of its document, or its id or at least the first 4 characters of it."
    ),
    answer: str | None = typer.Argument(
        None, help="The answer to a question, or a JSON object with a value for each field of a form. One that begins with - goes behind --."
    ),
    set_values: list[str] | None = typer.Option(
        None, "--set", metavar="NAME=VALUE", help="The answer to one field of a form. Repeat it for others."
    ),
    step: str | None = typer.Option(
        None, "--step", metavar="PATH", help="The step that asks, if several do. Without pass numbers, it is any pass. PATH#2 is one of several questions at one path, as the list has them."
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
        from .paused_run import begins_again, why_not

        engine, why = goes_on.data.get("engine", "cof"), why_not(goes_on)
        how = f"goes on with: {engine} run --resume {_id(goes_on)}" if why is None else f"can't go on: {why}"
        for line in (f"{_which(goes_on)} {how}", *begins_again(goes_on)):
            console.print(escape(line), highlight=False, soft_wrap=True)
    elif goes_on is not None:
        _go_on(goes_on)


def _found(name: str | None, step: str | None) -> list[Waiting]:
    """The questions of the runs that *name* means, the oldest first."""
    from ..ask.folder import all_runs

    runs = all_runs()
    if name is not None:
        for names in (_id_is, _is_called, _id_begins):
            named = [run for run in runs if names(run, name)]
            if named:
                break
        else:
            raise CannotAnswer(_why_none_is_called(name, runs))
        runs = named
    found: list[Waiting] = []
    for run in runs:
        # That of a run that is there looks at its answer just now.
        waits = [it for it in run.questions if not (run.is_paused and it.is_answered)]
        found += [(run, question) for question in waits] or [(run, None)]
    if step is not None:
        found = [(run, it) for run, it in found if it is not None and _is_asked_by(it, step)]
        if not found:
            raise CannotAnswer(f"no step '{step}' waits for an answer")
    return sorted(found, key=_since)


def _since(waiting: Waiting) -> str:
    run, question = waiting
    return str(run.data.get("started_at") if question is None else question.data.get("asked_at"))


def _id_is(run: WaitingRun, name: str) -> bool:
    return run.data.get("run_id") == name


def _id_begins(run: WaitingRun, name: str) -> bool:
    return len(name) >= _SHORTEST_BEGINNING and str(run.data.get("run_id")).startswith(name)


def _is_called(run: WaitingRun, name: str) -> bool:
    document = Path(str(run.data.get("document")))
    return name in (run.data.get("label"), run.data.get("name"), document.name, document.stem, str(document))


def _why_none_is_called(name: str, runs: list[WaitingRun]) -> str:
    if len(name) >= _SHORTEST_BEGINNING or not runs:
        return f"no run that is called '{name}' waits for an answer"
    why = (
        "a number of the list doesn't name a run, because the list can have changed"
        if name.isdecimal()
        else f"no label, name or document of a run is '{name}'"
    )
    return (
        f"{why}. Name the run by its label, its document, or at least {_SHORTEST_BEGINNING} characters "
        f"of its id. There is: {', '.join(map(_which, runs))}"
    )


def _is_asked_by(question: WaitingQuestion, step: str) -> bool:
    """*step* is a path, or one of the questions at it, as :func:`_step` has them."""
    from ..ask.sources import is_path_of

    path, mark, number = step.partition("#")
    return is_path_of(path, str(question.data.get("path"))) and (not mark or number == question.folder.name)


def _step(run: WaitingRun, question: WaitingQuestion) -> str:
    """The path of the step that asks. If several ask there, each has the number that its
    folder has, which stays the same as long as the question is open."""
    path = str(question.data.get("path"))
    is_one_of_several = sum(it.data.get("path") == path for it in run.questions) > 1
    return f"{path}#{question.folder.name}" if is_one_of_several else path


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
        raise CannotAnswer(f"{_which(run)} waits for no answer any more. {_how_it_goes_on(run)}")
    if not asked:
        raise CannotAnswer("no run waits for an answer")
    if len(asked) > 1:
        several = "; ".join(f"{_which(run)} {_step_and_title(run, question)}" for run, question in asked)
        raise CannotAnswer(f"several questions wait: name one by its run and with --step ({several})")
    return asked[0]


def _step_and_title(run: WaitingRun, question: WaitingQuestion) -> str:
    """The title only if the path doesn't tell which question it is."""
    step = _step(run, question)
    if step == question.data.get("path"):
        return step
    title = str((question.data.get("form") or {}).get("title"))
    shown = title if len(title) <= _MAX_TITLE else f"{title[:_MAX_TITLE]}…"
    return f'{step} "{shown}"'


def _how_it_goes_on(run: WaitingRun) -> str:
    from .paused_run import why_not

    why = why_not(run)
    return f"It goes on with: cof answer {_id(run)}" if why is None else f"It can't go on: {why}"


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
    from .paused_run import begins_again, why_not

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
        why = why_not(run)
        how: dict[str, Any] = {"goes_on_with": _command(run)[0]} if why is None else {"cannot_go_on": why}
        how |= {"begins_again": again} if (again := begins_again(run)) else {}
        console.print_json(json.dumps({"ok": True, "outcome": "waits", **_names_of(run, question), **how}))
        return None
    err_console.print(escape(_has_its_answer(run, question, value)), highlight=False, soft_wrap=True)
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
        several = f": {', '.join(map(_which, runs.values()))}" if name is not None else ""
        raise CannotAnswer(f"--forget needs the id of one run{several}")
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


def _which(run: WaitingRun) -> str:
    return f"{_document(run)} ({_id(run)})"


def _names_of(run: WaitingRun, question: WaitingQuestion) -> dict[str, Any]:
    """For a program."""
    return {"run_id": run.data.get("run_id"), "document": _document(run), "path": question.data["path"]}


def _has_its_answer(run: WaitingRun, question: WaitingQuestion, value: Any) -> str:
    from ..ask.plain import has_its_answer

    return has_its_answer(f"{_which(run)}: {_step(run, question)}", question.data["form"], value)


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
    is_taken = outcome.kind == "taken"
    # Only an answer that was taken has a value to show.
    said = _has_its_answer(run, question, value) if is_taken else _why_not_taken(run, question, outcome)
    if json_out:
        told = {"ok": is_taken, "outcome": outcome.kind, **_names_of(run, question)}
        console.print_json(json.dumps({**told, **({} if is_taken else {"error": said})}))
    else:
        (console if is_taken else err_console).print(escape(said), highlight=False, soft_wrap=True)
    if not is_taken:
        raise typer.Exit(1)


def _why_not_taken(run: WaitingRun, question: WaitingQuestion, outcome: Outcome) -> str:
    from ..ask.form import joined

    which = _which(run)
    if outcome.kind == "refused":
        return f"{which} hasn't taken the answer: {joined(outcome.errors or ['it gave no reason'])}"
    if outcome.kind == "another":
        return f"{which}: {_step(run, question)} has an answer from somebody else already."
    if outcome.kind == "waits":
        return f"{which} hasn't looked at the answer yet. It will once it goes on."
    if run.is_paused or _who_goes_on_with(run) is not None:
        return _why_not_there(run, question)
    if question.is_answered and _is_paused_now(run):
        return f"{which} isn't there any more, but it has the answer. {_how_it_goes_on(run)}"
    return f"{which} has ended, and hasn't taken the answer."


def _why_not_there(run: WaitingRun, question: WaitingQuestion) -> str:
    """Of a run that isn't there, and whose questions have gone, too."""
    path = question.data["path"]
    now, goes_on = _where_it_is_now(run, question), _who_goes_on_with(run)
    if goes_on is None:
        return f"{_which(run)}: {path} doesn't wait for this answer any more."
    said = f"Somebody else goes on with this run already, as {_which(goes_on)}."
    if now is None:
        return f"{said} {_what_it_asks_instead(run, question)}"
    goes_on, asked = now
    if asked is None:
        return f"{said} It hasn't asked at {path} again yet."
    return f"{said} The question is open there: {_command_for(goes_on, asked)}"


def _what_it_asks_instead(run: WaitingRun, question: WaitingQuestion) -> str:
    """Of a question that nobody goes on with, because what is around its step has begun
    again. The new one has another number, and can be about something else."""
    path = question.data["path"]
    deadline = time.monotonic() + _ASKS_WITHIN_S
    while True:
        goes_on = _who_goes_on_with(run)
        there = [] if goes_on is None else [it for it in goes_on.questions if it.data.get("path") == path]
        same = [it for it in there if _is_the_same(it, question)]
        if goes_on is None or same or time.monotonic() >= deadline:
            break
        time.sleep(_POLL_S)
    if goes_on is None or not there:
        return f"{path} doesn't wait for this answer any more."
    if len(same or there) > 1:
        return f"It has asked at {path} again: cof answer {_id(goes_on)}"
    return f"It has asked at {path} again: {_command_for(goes_on, *(same or there))}"


def _command_for(run: WaitingRun, question: WaitingQuestion) -> str:
    step = _step(run, question)
    # A shell can take what is behind a # for a comment.
    return f"cof answer {_id(run)} --step " + (f"'{step}'" if "#" in step else step)


def _who_goes_on_with(run: WaitingRun) -> WaitingRun | None:
    from ..ask.folder import run_that_goes_on_with

    return run_that_goes_on_with(run)


def _where_it_is_now(
    run: WaitingRun, question: WaitingQuestion
) -> tuple[WaitingRun, WaitingQuestion | None] | None:
    """The run that goes on with *run*, and the same question there: it keeps its number.
    None for the question if that run hasn't asked it again yet, and None if nobody will
    ask it."""
    goes_on = _who_goes_on_with(run)
    if goes_on is None or not (goes_on.folder / question.folder.name).exists():
        return None
    for asked in goes_on.questions:
        if asked.folder.name == question.folder.name and _is_the_same(asked, question):
            return goes_on, asked
    return goes_on, None


def _is_the_same(asked: WaitingQuestion, before: WaitingQuestion) -> bool:
    return all(asked.data.get(key) == before.data.get(key) for key in ("path", "form"))


def _is_paused_now(run: WaitingRun) -> bool:
    from ..ask.folder import all_runs

    return any(other.is_paused and other.folder == run.folder for other in all_runs())


def _as_json(run: WaitingRun, question: WaitingQuestion | None) -> dict[str, Any]:
    from .paused_run import begins_again, why_not

    kept = ("run_id", "document", "name", "label", "engine", "cwd", "started_at")
    told: dict[str, Any] = {key: run.data[key] for key in kept if key in run.data}
    if question is not None:
        told |= {key: value for key, value in question.data.items() if key != "v"}
        left = question.remaining_ms()
        told |= {} if left is None else {"remaining_ms": left[0], "stands": left[1]}
    if run.is_paused:
        why = why_not(run)
        told |= {"paused": True, **({} if why is None else {"cannot_go_on": why})}
        told |= {"begins_again": again} if (again := begins_again(run)) else {}
    return told


def _list(found: list[Waiting]) -> None:
    from ..ask.plain import duration
    from .paused_run import begins_again, why_not

    for number, (run, question) in enumerate(found, 1):
        label = run.data.get("label")
        about = [f"Run {_id(run)}{f' ({label})' if label else ''}"]
        if run.is_paused:
            about.append("paused, not running")
        why = why_not(run) if run.is_paused else None
        if question is None:
            how = f", and can go on: cof answer {_id(run)}" if why is None else ""
            lines = [f"{number}. {_document(run)} waits for no answer any more{how}"]
            about.append(f"started at {_time(run.data.get('started_at'))}")
        else:
            form = question.data.get("form") or {}
            asks = f"{question.data.get('document')} asks at {_step(run, question)}"
            lines = [f"{number}. {asks}: {form.get('title')}"]
            about.append(f"asked at {_time(question.data.get('asked_at'))}")
            left = question.remaining_ms()
            if left is not None:
                about.append("the countdown stands" if left[1] else f"{duration(left[0])} left")
        lines.append(f"   {', '.join(about)}")
        if why is not None:
            lines.append(f"   It can't go on: {why}")
        lines += [f"   {again}" for again in (begins_again(run) if run.is_paused else [])]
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
    from ..core.cancellation import (
        defer_first_signal_exception,
        is_deferring_first_signal,
        process_token,
    )

    interrupts = 0

    def end(signum: int, _frame: Any) -> None:
        raise SystemExit(128 + signum)

    def interrupt(signum: int, frame: Any) -> None:
        nonlocal interrupts
        if process_token().leaves_alone(signum):
            return
        interrupts += 1
        if interrupts == 1 and is_deferring_first_signal():
            # Else the terminal doesn't know what it has just written.
            defer_first_signal_exception(KeyboardInterrupt())
        elif interrupts != 2:
            # The second one comes while this program says its last line. A third one is
            # for one that hangs.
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
    from ..ask.folder import NEWER_VERSION, FolderError
    from .paused_run import begins_again

    # Nothing goes on that nobody has named.
    was_listed = len(found) > 1 or found[0][1] is None
    if was_listed:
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
    if run.is_paused and not was_listed:
        for again in begins_again(run):
            err_console.print(escape(again), highlight=False, soft_wrap=True)
    if question is None:
        return run
    if question.is_of_a_newer_version:
        raise FolderError(NEWER_VERSION)
    return _fill_in(run, question)


def _fill_in(run: WaitingRun, question: WaitingQuestion) -> WaitingRun | None:
    """The form of *question*. It goes along with it if another run goes on with *run*."""
    from ..ask.folder import Outcome, hold, leave_answer, let_go, send
    from ..ask.form import check_answer, joined
    from ..ask.plain import PlainForm, introduction
    from ..ask.terminal import LATER_KEY, Asked, own_terminal

    terminal = own_terminal()
    if terminal is None:
        raise CannotAnswer("this terminal can't be used")
    left = question.remaining_ms()
    data = question.data if left is None else {**question.data, "countdown_ms": left[0]}
    form, places = question.data["form"], _places(run)
    how = f"{LATER_KEY} leaves the question open, and so does Ctrl-C."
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
        ctrl_c="Quit",
    )
    terminal.ask(asked)
    # A paused run has no countdown that could stand: that of the one that goes on has to.
    has_to_hold = is_held = False
    before = _end_with_cleanup()
    try:
        while True:
            is_open = os.path.exists(question.folder / "question.json")
            if not is_open:
                now = _where_it_is_now(run, question)
                if now is None:
                    break
                if now[1] is not None:
                    run, question = now[0], now[1]
                    is_open = True
            typed_now = terminal.turn(asked)
            has_to_hold = has_to_hold or typed_now is not None
            if typed_now is not None and typed_now.is_put_off:
                _say_that_it_waits(run, question, was_held=is_held)
                return None
            if typed_now is not None and typed_now.is_answered:
                value, _problems = check_answer(form, typed_now.answer, places=places)
                if not is_open:
                    outcome = Outcome("gone")
                elif run.is_paused:
                    outcome = leave_answer(question, typed_now.answer, source=_SOURCE)
                    if outcome.kind == "waits":
                        terminal.close(asked, _has_its_answer(run, question, value))
                        return run
                else:
                    outcome = send(run, question, typed_now.answer, source=_SOURCE)
                if outcome.kind == "refused":
                    terminal.refused(asked, joined(outcome.errors or ["it gave no reason"]))
                elif outcome.kind == "gone" and _where_it_is_now(run, question) is not None:
                    # The next look says where the question is now. What was typed stays.
                    terminal.refused(asked, _GOES_ON_ELSEWHERE)
                else:
                    terminal.close(asked, None)
                    _tell(run, question, outcome, value, json_out=False)
                    return None
            elif has_to_hold and is_open and not run.is_paused and question.remaining_ms() is not None:
                has_to_hold = False
                is_held = True  # First, because Ctrl-C can come in between.
                hold(question, by=_SOURCE)
            terminal.wait(asked, _POLL_S)
        terminal.close(asked, None)
        gone = Outcome("another" if run.is_there() else "gone")
        _tell(run, question, gone, None, json_out=False)
        return None
    except KeyboardInterrupt:
        terminal.close(asked, None)
        _say_that_it_waits(run, question, was_held=is_held)
        raise
    finally:
        terminal.stop()
        if is_held:
            let_go(question)
        for signum, handler in before.items():
            signal.signal(signum, handler)


def _say_that_it_waits(run: WaitingRun, question: WaitingQuestion, *, was_held: bool) -> None:
    """The question is left open. *was_held* if its countdown stood because of this program."""
    err_console.print(escape(_waits_on(run, question, was_held=was_held)), highlight=False, soft_wrap=True)


def _waits_on(run: WaitingRun, question: WaitingQuestion, *, was_held: bool) -> str:
    from ..ask.form import default_answer
    from ..ask.plain import duration, shown_value
    from .paused_run import why_not

    which = _which(run)
    if question.is_answered:
        return f"{which} has an answer already."
    if not os.path.exists(question.folder / "question.json"):
        return _why_not_there(run, question)
    if not run.is_there():
        why = why_not(run)
        if why is not None:
            return f"{which} still waits, but it can't go on: {why}"
        return f"{which} still waits. It is paused, and goes on once it has an answer."
    left = question.remaining_ms()
    if left is None:
        return f"{which} still waits."
    if left[1] and not was_held:
        return f"{which} still waits. Its countdown stands still while somebody types."
    form = question.data["form"]
    value, problems = default_answer(form, places=_places(run))
    if problems:
        ends = "this step fails"
    elif not form["single"]:
        ends = "the defaults count"
    elif value in (None, []):
        ends = "it goes on without an answer"
    else:
        ends = f'"{shown_value(form["fields"][0], value)}" counts'
    return f"{which} still waits: {ends} in {duration(left[0])}."
