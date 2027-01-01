"""``cof eval``: how often an orchestration is right, with each model (#1319).

What it does is in ``circuitry.evals``: the file (``file``, ``check``), what it is about to
do (``steps``, ``plan``), the runs (``runs``) and what came out (``results``, ``table``).
"""

from __future__ import annotations

import json
import sys
from collections.abc import Sequence
from dataclasses import replace
from pathlib import Path
from typing import TYPE_CHECKING, Any, NoReturn

import typer

from ..output import ResilientConsole, print_text
from .config import ConfigError, resolve_config
from .interrupts import sigterm_as_interrupt

if TYPE_CHECKING:
    from ..evals.check import Checked
    from ..evals.plan import Plan, Settings
    from ..evals.results import Changes, Results
    from ..evals.runs import Outcome
    from .config import CircuitryConfig

__all__ = ["register_eval"]

#: Nothing has run: a mistake in the file, or nothing could begin.
_NOTHING_RAN = 2

console = ResilientConsole()
err_console = ResilientConsole(stderr=True)


def register_eval(app: typer.Typer) -> None:
    @app.command(
        "eval",
        help=(
            "Count how often an orchestration is right: run the cases of a file several "
            "times, with each model, and compare."
        ),
    )
    def eval_cmd(
        evals: Path = typer.Argument(
            ..., exists=True, dir_okay=False, readable=True, metavar="EVALS",
            help="The file with the cases (of:, cases:, ...).",
        ),
        model: list[str] | None = typer.Option(
            None, "--model", "-m", metavar="ADAPTER/MODEL",
            help="A model to try, more than once to compare several. Instead of 'models' of the file.",
        ),
        repeat: int | None = typer.Option(
            None, "--repeat", min=1,
            help="How often each case runs. Instead of 'repeat' of the file, which is 5 without it.",
        ),
        case: list[str] | None = typer.Option(
            None, "--case", metavar="NAME", help="Only this case. More than once for several."
        ),
        at_once: int | None = typer.Option(
            None, "--at-once", min=1,
            help="How many runs at the same time. Without it 4 if prompts are known to leave this computer, otherwise 1.",
        ),
        yes: bool = typer.Option(
            False, "--yes", "-y", help="Don't ask before prompts are sent to another computer, or can be."
        ),
        out: Path | None = typer.Option(
            None, "--out", "-o", dir_okay=False, readable=False,
            help="Write the counts and the answers to this JSON file.",
        ),
        against: Path | None = typer.Option(
            None, "--against", exists=True, dir_okay=False,
            help="Show what is better or worse than in an earlier --out.",
        ),
        json_out: bool = typer.Option(False, "--json", help="Output machine-readable JSON only."),
        max_time: str | None = typer.Option(
            None, "--max-time", help="Stop all of it after this time, as 90s, 30m or 1h30m."
        ),
        max_tokens: int | None = typer.Option(
            None, "--max-tokens",
            help="Stop all of it once the models have used this many tokens, sent and received.",
        ),
        max_cost: float | None = typer.Option(
            None, "--max-cost", help="Stop all of it once it has cost this much, in US dollars."
        ),
        config: Path | None = typer.Option(
            None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
        ),
        skip_preflight: bool = typer.Option(
            False, "--skip-preflight",
            help="Don't check first whether the adapters and tools are ready.",
        ),
        allow_capabilities: str | None = typer.Option(
            None, "--allow-capabilities",
            help="Comma-separated capabilities to approve for the library documents that it uses.",
        ),
    ) -> None:  # fmt: skip
        from ..evals.plan import CannotStart, Settings

        allowed = frozenset(filter(None, map(str.strip, (allow_capabilities or "").split(","))))
        limits = {"time": max_time, "tokens": max_tokens, "cost_usd": max_cost}
        with sigterm_as_interrupt():
            try:
                _no_wrong_limit(limits)
                cfg = resolve_config(explicit_path=config)
                checked, not_run = _read(evals, cfg, case or [])
                settings = Settings(cfg, skip_preflight, allowed or None)
                before = _before(out, against)
                plan = _planned(checked, settings, model or [], repeat, at_once)
                _say(plan, json_out)
                _ask(plan, yes, json_out)
                outcome = _run(plan, settings, limits)
            except (CannotStart, ConfigError) as exc:
                _end_without_a_run(str(exc).splitlines(), json_out)
            except KeyboardInterrupt as exc:
                raise typer.Exit(code=_code_of(exc)) from None
            _show(plan, outcome, before, not_run, out, json_out)


def _no_wrong_limit(limits: dict[str, Any]) -> None:
    from ..core.run_limits import resolve_run_limits
    from ..evals.plan import CannotStart

    errors = resolve_run_limits(options=limits)[1]
    if errors:
        raise CannotStart(*errors)


def _read(path: Path, config: CircuitryConfig, only: Sequence[str]) -> tuple[Checked, list[str]]:
    """What the file asks for, and the cases in it that aren't wanted now."""
    from ..core.document_check import only_close_name
    from ..core.problems import finding_of
    from ..evals.check import check_evals
    from ..evals.file import is_evals, with_lines
    from ..evals.plan import CannotStart
    from .orchestration_loader import load_orchestration_file

    try:
        data = load_orchestration_file(path)
    except OSError as exc:
        raise CannotStart(f"{path} can't be read: {exc.strerror}") from exc
    except ValueError as exc:
        raise CannotStart(*with_lines(finding_of(exc).by_place(), path)) from exc
    except Exception as exc:  # PyYAML raises more than its own errors.
        raise CannotStart(*with_lines([finding_of(exc)], path)) from exc
    if not is_evals(data) and "effects" in data:
        raise CannotStart(
            f"{path.name} is an orchestration. cof eval takes a file with its cases: of: "
            f"{path.name}, and cases:"
        )
    checked, wrong, _said = check_evals(path, data, config=config)
    if checked is None:
        raise CannotStart(*with_lines(wrong, path))
    if not only:
        return checked, []
    cases = checked.evals.cases
    names = [each.name for each in cases]
    for name in only:
        if name not in names:
            meant = only_close_name(name, names)
            hint = f" Did you mean {meant!r}?" if meant is not None else ""
            raise CannotStart(f"--case: there is no case {name!r} in {path.name}.{hint}")
    wanted = [at for at, each in enumerate(cases) if each.name in only]
    return (
        replace(
            checked,
            evals=replace(checked.evals, cases=tuple(cases[at] for at in wanted)),
            reaches=tuple(checked.reaches[at] for at in wanted),
        ),
        [name for name in names if name not in only],
    )


def _before(out: Path | None, against: Path | None) -> dict[str, Any] | None:
    """The earlier results. They are read before *out* is written, which can be the same file."""
    from ..core.whole_file import why_not_written
    from ..evals.plan import CannotStart
    from ..evals.results import read_results

    why = why_not_written(out) if out is not None else None
    if why is not None:
        raise CannotStart(f"--out {out} can't be written: {why}")
    return read_results(against) if against is not None else None


def _planned(
    checked: Checked,
    settings: Settings,
    models: Sequence[str],
    repeat: int | None,
    at_once: int | None,
) -> Plan:
    from ..evals.plan import make_plan, pick_models
    from ..evals.runs import noted_warnings

    evals = checked.evals
    given = models or evals.models
    with noted_warnings():
        # The runs say them again.
        return make_plan(
            checked,
            pick_models(given, settings.config, checked.orch),
            settings,
            repeat=repeat or evals.repeat,
            at_once=at_once,
            models_are_given=bool(given),
        )


def _say(plan: Plan, json_out: bool) -> None:
    from ..evals.table import before_it_starts

    for warning in plan.warnings:
        _warn(warning)
    for line in before_it_starts(plan):
        _print(line, to=err_console if json_out else console)
    if not json_out:
        console.print()


def _ask(plan: Plan, yes: bool, json_out: bool) -> None:
    from ..core.cancellation import get_token
    from ..evals.plan import CannotStart

    if yes or not plan.may_leave:
        return
    if json_out or not (sys.stdin.isatty() and sys.stdout.isatty()):
        do = "would" if plan.leaves else "can"
        raise CannotStart(
            f"Nothing has run: prompts {do} leave this computer, and nobody can be asked "
            "whether they may. --yes says that they may."
        )
    try:
        agreed = typer.confirm("Go on?", default=False)
    except typer.Abort:
        if get_token().is_set():
            raise KeyboardInterrupt from None
        agreed = False
    if not agreed:
        raise CannotStart("Nothing has run.")
    console.print()


def _run(plan: Plan, settings: Settings, limits: dict[str, Any]) -> Outcome:
    from ..core.cancellation import get_token
    from ..evals.runs import run_all

    if not err_console.is_terminal:
        return run_all(plan, settings, limits=limits)
    with err_console.status(f"0 of {plan.runs} runs") as status:

        def progress(done: int) -> None:
            ending = " (ending the others)" if get_token().is_set() else ""
            status.update(f"{done} of {plan.runs} runs{ending}")

        return run_all(plan, settings, limits=limits, progress=progress)


def _show(
    plan: Plan,
    outcome: Outcome,
    before: dict[str, Any] | None,
    not_run: Sequence[str],
    out: Path | None,
    json_out: bool,
) -> NoReturn:
    from ..core.whole_file import write_whole
    from ..evals.results import changes, results_of

    results = results_of(plan, outcome, plan.runtime)
    compared = changes(results, before, not_run) if before is not None else None
    code = 0 if results.is_good else 1
    if outcome.refused is not None and not outcome.ran:
        _end_without_a_run([outcome.refused], json_out)
    if outcome.signal is not None:
        code = outcome.signal
    for warning in outcome.warnings:
        _warn(warning)
    if out is not None:
        try:
            write_whole(out, json.dumps(results.as_json(), indent=2) + "\n")
        except OSError as exc:
            _error(f"Could not write --out {out}: {exc.strerror or exc}")
            code = code or 1
    if json_out:
        print_text(json.dumps(results.as_json(), indent=2))
    else:
        _print_results(results, compared)
    raise typer.Exit(code=code)


def _print_results(results: Results, changes: Changes | None) -> None:
    from ..evals.table import percent, table, what_was_wrong

    outcome, plan = results.outcome, results.plan
    width = console.width if console.is_terminal else None
    for line in table(results, changes, width):
        console.print(line, soft_wrap=True, highlight=False)
    below = what_was_wrong(results)
    if changes is not None and changes.left_out:
        below += ["", *changes.left_out] if below else list(changes.left_out)
    if below:
        console.print()
    for text in below:
        _print(text, to=console)
    console.print()
    if len(outcome.ran) < plan.runs:
        why = outcome.limit or outcome.refused
        why = why or ("It was interrupted." if outcome.signal is not None else "")
        _print(f"{len(outcome.ran)} of {plan.runs} runs came to their end. {why}", to=console)
    enough = plan.checked.evals.enough
    wanted = percent(enough, enough)
    reached = [results.is_enough(column) for column in range(len(results.cells))]
    names = [column.name for column in plan.columns]
    if len(names) == 1:
        said = f"{wanted} is enough, and it {'is' if reached[0] else 'is not'} right that often."
    elif any(reached):
        good = ", ".join(name for name, is_it in zip(names, reached, strict=True) if is_it)
        said = f"Right often enough ({wanted}): {good}."
    else:
        said = f"No model is right often enough ({wanted})."
    _print(said, to=console)


def _end_without_a_run(reasons: Sequence[str], json_out: bool) -> NoReturn:
    if json_out:
        print_text(json.dumps({"ok": False, "errors": list(reasons)}, indent=2))
    else:
        _error("\n".join(reasons))
    raise typer.Exit(code=_NOTHING_RAN)


def _code_of(exc: KeyboardInterrupt) -> int:
    from .interrupts import SigHupInterrupt, SigTermInterrupt

    return 129 if isinstance(exc, SigHupInterrupt) else 143 if isinstance(exc, SigTermInterrupt) else 130


def _print(line: str, *, to: ResilientConsole) -> None:
    from ..evals.table import wrapped

    for each in wrapped(line, to.width if to.is_terminal else None):
        to.print(each, soft_wrap=True, highlight=False, markup=False)


def _error(text: str) -> None:
    err_console.print("[red]Error:[/red] ", end="")
    err_console.print(text, soft_wrap=True, highlight=False, markup=False)


def _warn(text: str) -> None:
    err_console.print("[yellow]Warning:[/yellow] ", end="")
    err_console.print(text, soft_wrap=True, highlight=False, markup=False)
