from __future__ import annotations

import json
import logging
import os
import shlex
import sys
import tempfile
from collections.abc import Callable, Iterator
from contextlib import contextmanager, nullcontext
from dataclasses import replace
from pathlib import Path
from typing import TYPE_CHECKING, Any

import typer
from rich.markup import escape
from rich.panel import Panel
from rich.table import Table
from typer.core import TyperGroup

from ..core.document_text import Document, DocumentText, document_bytes, place_of
from ..core.label import clean_label
from ..core.prompt_compose import document_content_digest
from ..core.prompt_files import document_folder, document_path
from ..core.resume import _legacy_document_sha256
from ..core.saved_state import dumps_saved_state
from ..core.store import build_persistence_backend
from ..core.whole_file import replace_file, write_whole
from ..core.yaml_load import load_yaml
from ..output import (
    ResilientConsole,
    console_on_stderr,
    hidden_by_questions,
    print_text,
    without_controls,
)

# The wizard host (chat's transcript, verdict, and save logic) — `cof wizard`
# drives the exact same functions `circuitry.tui.chat.ChatScreen` does, so the
# two hosts can never produce different artifacts from the same input.
from ..tui.wizard_host import CATEGORIES as WIZARD_CATEGORIES
from ..tui.wizard_host import DEFAULT_CATEGORY as WIZARD_DEFAULT_CATEGORY
from ..tui.wizard_host import (
    Conversation,
    InvalidDraft,
    Seed,
    Turn,
    default_library_dir,
    drive_conversation,
    run_turn,
    save_to_file,
    save_to_library,
    wizard_path,
)
from .answer import answer_cmd
from .complexity_config import ComplexitySettings
from .config import (
    CircuitryConfig,
    ConfigError,
    describe_config_sources,
    load_user_env,
    resolve_config,
    trust_store_path,
)
from .config_trust import TrustStoreError, record_trust
from .doctor import register_doctor
from .effective_settings import resolve_effective_settings
from .eval import register_eval
from .explain_routing import make_explain_routing_observer
from .interrupts import sigterm_as_interrupt
from .last_run import (
    LAST_BEGUN,
    LAST_RUN_PATH,
    LastRun,
    arguments_last_begun,
    read_last_run,
)
from .library_sources import (
    Entry,
    LibraryFetchError,
    LibraryRegistry,
    LibrarySourceError,
    build_registry,
    cached_library_root,
)
from .logging_setup import configure_cli_logging
from .man_pages import register_man
from .orchestration_loader import load_orchestration_file, serialize_orchestration
from .paused_run import (
    CannotGoOn,
    arguments_of,
    check_variables_of,
    find_paused,
    state_of,
    work_in_its_folder,
)
from .profiles import ProfileError, ProfileSettings, load_profile
from .redaction import REDACTED, redact_env_pairs, redact_set_pairs
from .registry import eject_destination, load_index, resolve_bundled, write_ejected
from .run_as import read_text_as
from .run_from import parse_set, remembered_set, source_file_error
from .score import register_score
from .setup import register_setup
from .shared_library import (
    apply_service_profile,
    fetch_shared_orchestration,
    resolve_service_profile,
)
from .state_merge import apply_inline_overrides
from .trust import register_trust

if TYPE_CHECKING:
    from ..ask.folder import WaitingRun
    from .runtime_shim import RunResult

#: ``ResilientConsole``, not a bare ``Console`` (#356 follow-up): reporting a
#: run's own interruption is exactly the moment the terminal reading it may
#: already be gone (SIGHUP, a closed pipe), and that print failing must
#: never stop the --out write or the exit code that still have to follow.
console = ResilientConsole()
err_console = ResilientConsole(stderr=True)

# A literal name, never ``__name__``: this module is also the one
# `python -m circuitry.cli.app` executes directly (the installed `cof`
# script's own entry point, and how every CLI test subprocess here runs
# it), which sets ``__name__`` to ``"__main__"`` rather than
# ``"circuitry.cli.app"`` -- a logger named ``"__main__"`` is no child of
# the ``circuitry`` logger `configure_cli_logging` installs a handler on,
# so a warning logged under it would fall through to Python's own
# formatter-less ``logging.lastResort`` handler instead, silently losing
# its ``WARNING: `` prefix.
logger = logging.getLogger("circuitry.cli.app")


# `.runtime_shim` pulls in `core.compiler` -> `core.cel_eval` (a full CEL
# grammar parser via celpy/lark) and every adapter — real cost for commands
# that actually run/validate an orchestration, but wasted on `--help`/
# `version`/every other command that doesn't. These five names keep the same
# module-level, patchable surface (`patch("circuitry.cli.app.run", ...)` in
# tests) while deferring the import to first call.
def RunRequest(**kwargs: Any) -> Any:
    from .runtime_shim import RunRequest as _RunRequest

    return _RunRequest(**kwargs)


def run(req: Any) -> Any:
    from .runtime_shim import run as _run

    return _run(req)


def validate(*args: Any, **kwargs: Any) -> Any:
    from .runtime_shim import validate as _validate

    return _validate(*args, **kwargs)


def print_run_result(*args: Any, **kwargs: Any) -> None:
    from .run_result import print_run_result as _print_run_result

    _print_run_result(*args, **kwargs)


def stopped_step_value(state: dict[str, Any]) -> tuple[str, Any] | None:
    from .run_result import stopped_step_value as _stopped_step_value

    return _stopped_step_value(state)


def inspect_orchestration(*args: Any, **kwargs: Any) -> Any:
    from .runtime_shim import inspect_orchestration as _inspect_orchestration

    return _inspect_orchestration(*args, **kwargs)


class CircuitryGroup(TyperGroup):
    """Root command group that renders config problems as one actionable line.

    Every subcommand taking ``--config/-c`` reaches the same loader, so the
    catch lives here once instead of in per-command ``try``/``except`` blocks —
    commands registered from other modules (``doctor``, ``setup``) and any
    future ones are covered automatically.
    """

    # ``ctx`` is typed Any because Typer vendors its own click.Context under a
    # private module path; naming either concrete class trips mypy's override check.
    def invoke(self, ctx: Any) -> Any:
        try:
            return super().invoke(ctx)
        except ConfigError as exc:
            # soft_wrap keeps the message on a single line regardless of
            # terminal width, so it stays greppable when piped.
            err_console.print(
                f"[red]Error:[/red] {escape(str(exc))}", highlight=False, soft_wrap=True
            )
            raise typer.Exit(code=1) from exc


app = typer.Typer(
    cls=CircuitryGroup,
    add_completion=False,
    help="Circuitry — Cybernetic orchestration framework. (cof)",
    rich_markup_mode="rich",
)


def _resolve_version() -> str:
    from .version import resolve_version

    return resolve_version()


def _version_callback(value: bool) -> None:
    # ``is_eager=True`` on the option means this runs before Typer resolves
    # a subcommand, same as ``--help`` — ``cof --version`` doesn't need (or
    # want) a subcommand at all, matching the existing `version` subcommand.
    if value:
        console.print(f"Circuitry {_resolve_version()}")
        raise typer.Exit()


@app.callback(invoke_without_command=True)
def _root(
    ctx: typer.Context,
    version: bool = typer.Option(
        False, "--version",
        callback=_version_callback, is_eager=True,
        help="Print version and exit.",
    ),
) -> None:
    # No docstring/help here on purpose: the group's help text comes from
    # ``Typer(help=...)`` above and must stay byte-identical.
    del version  # handled by the eager callback above
    # Baseline WARNING on every invocation; a command with its own
    # --verbose/-v bumps this to INFO once its own options are parsed.
    configure_cli_logging()
    # Before any config resolution, for every subcommand (and the bare/`tui`
    # TUI launch below) — the file `cof setup` writes is otherwise never read
    # by anything (#348).
    load_user_env()
    if ctx.invoked_subcommand is not None:
        return
    from ..tui import run_tui, should_launch_tui

    if should_launch_tui():
        run_tui()
        raise typer.Exit()
    # Not an interactive terminal (or no `tui` extra): reproduce exactly what
    # Click does for a group invoked without a subcommand.
    ctx.fail("Missing command.")


register_doctor(app)
register_eval(app)
register_man(app)
register_score(app)
register_setup(app)
register_trust(app)

#: Aliased from :mod:`circuitry.cli.last_run`, which the TUI's replay reads
#: too — one location, so the two can never disagree about where the stash is.
_LAST_RUN_PATH = LAST_RUN_PATH


def _print_header(title: str) -> None:
    console.print(Panel.fit(escape(title), border_style="cyan"))


def _label_override_header_line(label: str) -> str | None:
    """The run header's own ``--label`` line, or ``None`` to print nothing.

    ``--label``'s text is never rendered as a template, but it is still
    arbitrary user text reaching a Rich ``console.print`` call: cleaned the
    same way the recorded label is, and escaped so a label like ``"[/x]"``
    can't be read as closing markup (or any other tag Rich would act on).
    """
    cleaned = clean_label(label)
    if not cleaned:
        return None
    return f"[bold]Label (override):[/bold] {escape(cleaned)}"


def _write_state_json(*, out: Path, state: dict, pretty: bool) -> None:
    text = dumps_saved_state(state, pretty=pretty) + "\n"
    try:
        write_whole(out, text)
    except OSError as exc:
        err_console.print(
            f"[red]Error:[/red] could not write --out {escape(str(out))}: "
            f"{escape(exc.strerror or str(exc))}",
            highlight=False,
            soft_wrap=True,
        )
        raise typer.Exit(code=1) from exc


def _print_run_warnings(warnings: list[str]) -> None:
    """Print a run's warnings on stderr, for a failed run as for a good one,
    and what there is to say before it starts.

    Stderr leaves `--json` / `--tail` / piped stdout machine-readable, so
    `--quiet` (which a pipe implies) does not silence them: a warning can say
    that part of the orchestration was ignored.
    """
    for w in warnings:
        err_console.print(
            f"[yellow]Warning:[/yellow] {escape(w)}", highlight=False, soft_wrap=True
        )


def _parse_allow_capabilities(value: str | None) -> frozenset[str] | None:
    """``--allow-capabilities shell,network`` -> ``{"shell", "network"}``."""
    if not value:
        return None
    names = frozenset(part.strip() for part in value.split(",") if part.strip())
    return names or None


def _confirm_capabilities(label: str, capabilities: frozenset[str]) -> bool:
    """The first-run capability consent prompt (#275): what *label* needs,
    then y/N. Only ever reached when stdin/stdout are both a TTY and the
    caller isn't `--quiet`/`--json` — see `_capability_prompt` below.
    """
    names = ", ".join(sorted(capabilities))
    console.print(f"[bold]{escape(label)}[/bold] needs: [yellow]{escape(names)}[/yellow]")
    return typer.confirm("Allow it? (recorded for this document until it changes)", default=False)


def _capability_prompt(*, quiet: bool, json_out: bool) -> Any:
    """The interactive capability-consent callback for this invocation, or
    `None` (refuse rather than prompt) for anything that isn't a real
    terminal on both ends — `--quiet`/`--json`, a pipe, CI (#275 rule 5).
    """
    if quiet or json_out or not (sys.stdin.isatty() and sys.stdout.isatty()):
        return None
    return _confirm_capabilities


def _status_pausing_prompt(
    base_prompt: Any, status_holder: dict[str, Any]
) -> Any:
    """Wrap *base_prompt* so it stops the run's "Running…" status spinner
    before asking (and resumes it after) — the two otherwise fight over the
    terminal. *status_holder* is filled with the live ``Status`` only once
    the caller actually enters it, so most runs (no prompt ever fires) pay
    nothing beyond this wrapper. ``None`` in, ``None`` out.
    """
    if base_prompt is None:
        return None

    def _prompt(label: str, capabilities: frozenset[str]) -> bool:
        status = status_holder.get("status")
        if status is not None:
            status.stop()
        try:
            return bool(base_prompt(label, capabilities))
        finally:
            if status is not None:
                status.start()

    return _prompt


class _SaysAtOnce:
    """``RunRequest.on_warning``: prints what a run has to say before its first
    step, beside its spinner (*status_holder* as in
    :func:`_status_pausing_prompt`)."""

    def __init__(self, status_holder: dict[str, Any]) -> None:
        self._status_holder = status_holder
        self._said: list[str] = []

    def __call__(self, warning: str) -> None:
        status = self._status_holder.get("status")
        if status is not None:
            status.stop()
        _print_run_warnings([warning])
        if status is not None:
            status.start()
        self._said.append(warning)

    def print_the_rest(self, warnings: list[str]) -> None:
        _print_run_warnings([warning for warning in warnings if warning not in self._said])


def _read_state_file(path: Path) -> dict[str, Any]:
    """Read a --state JSON file, failing loudly when it doesn't exist."""
    if not path.exists():
        raise FileNotFoundError(f"state file not found: {path}")
    return json.loads(path.read_text(encoding="utf-8"))


def _show_loop_progress(*, verbose: bool, quiet: bool, json_out: bool) -> bool:
    """Whether a loop's interactive progress line may print (#271): verbose,
    a real TTY, and neither ``--quiet`` nor ``--json``. The TTY check reads
    ``sys.stdout`` at call time (not a parameter) so it always reflects
    whatever the process's stdout actually is at the moment a run starts."""
    return bool(verbose and not quiet and not json_out and sys.stdout.isatty())


def _make_report_console_observer(
    print_line: Callable[[str], None],
) -> Callable[[str, str, str, Any], None]:
    """Build a ``report_observer`` that prints one line per ``report``
    effect, ``▸ <message>``, a ``level: warning`` one styled the way cof's
    own ``Warning:`` lines are, ``[yellow]...[/yellow]`` (#605). Rides
    ``Store.fire_report``, never ``effect_start``/``effect_complete``, so
    this is the only console line a report ever produces — unlike every
    other effect's own verbose start/done lines, it prints regardless of
    ``--verbose``; the caller gates it on ``--quiet``/``--json``/``--tail``/
    a non-TTY stdout instead, the same way it gates ``--explain-routing``'s
    own observer. ``message`` is escaped (#605): it is
    rendered orchestration output, so brackets in it (a path like
    ``[/tmp/out]``, a model's own ``[INST]``-style text) are not Rich markup.
    """

    def _observer(path: str, level: str, message: str, data: Any) -> None:
        del path, data
        text = f"▸ {escape(message)}"
        print_line(f"[yellow]{text}[/yellow]" if level == "warning" else text)

    return _observer


def _format_seconds(value: float) -> str:
    if value >= 60:
        minutes, rest = divmod(value, 60)
        return f"{int(minutes)}m{rest:04.1f}s"
    return f"{value:.1f}s"


def _format_run_totals_line(totals: Any, effects: int) -> str | None:
    """The one-line run summary (#271): wall time, effects, tokens, cost.

    *effects* is ``RunResult.effects_ran``: ``totals["effects_run"]`` counts the
    documents, too.

    ``None`` when ``totals`` isn't the dict ``run()`` writes — a caller on
    an old state shape, or a run that failed before totals were computed.
    """
    if not isinstance(totals, dict) or "wall_time_s" not in totals:
        return None
    bits = [
        _format_seconds(totals["wall_time_s"]),
        f"{effects} effect" if effects == 1 else f"{effects} effects",
    ]
    tokens_sent = totals.get("tokens_sent")
    tokens_received = totals.get("tokens_received")
    if isinstance(tokens_sent, int) or isinstance(tokens_received, int):
        bits.append(f"↑{tokens_sent or 0} ↓{tokens_received or 0} tok")
    cost_usd = totals.get("cost_usd")
    if isinstance(cost_usd, (int, float)):
        bits.append(f"${cost_usd:.4f}")
    return "  ·  ".join(bits)


def _format_reused_line(reused: Any, effects: int) -> str | None:
    """What a run that starts from a step takes from the earlier one."""
    if not isinstance(reused, dict) or not effects:
        return None
    return _format_run_totals_line({**reused, "wall_time_s": reused["ms"] / 1000}, effects)


def _print_what_a_run_reuses(
    steps: list[str], from_path: str | None, until_path: str | None
) -> None:
    """For ``--dry-run`` with ``--from`` or ``--set``."""
    console.print("[bold]Would reuse:[/bold]" + ("" if steps else " nothing"))
    for step in steps:
        console.print(f"  {escape(step)}")
    runs = from_path or "what comes after it"
    if until_path and until_path != from_path:
        runs += f", up to {until_path}"
    elif from_path and not until_path:
        runs += " and what comes after it"
    console.print(f"[bold]Would run:[/bold] {escape(runs)}")


def _print_missing_state_file_error(exc: FileNotFoundError, *, json_out: bool) -> None:
    """Report a missing `--state` file the same way a failed run does, so
    `--json` output stays valid JSON on this (`--state ... -e ...`) early-exit
    path too, not just the one `run()` itself reaches."""
    if json_out:
        console.print_json(
            json.dumps(
                {"ok": False, "error": str(exc), "warnings": [], "state_out": None}
            )
        )
    else:
        console.print(f"[red]Error:[/red] {escape(str(exc))}")


def _parse_env_vars(env_vars: list[str] | None) -> dict[str, Any]:
    """Parse -e KEY=VALUE entries into a state dict."""
    if not env_vars:
        return {}
    result: dict[str, Any] = {}
    for entry in env_vars:
        if "=" not in entry:
            raise typer.BadParameter(f"Invalid -e format: {entry!r} (expected KEY=VALUE)")
        key, value = entry.split("=", 1)
        # Try parsing as JSON for structured values
        try:
            parsed = json.loads(value)
            result[key] = parsed
        except (json.JSONDecodeError, ValueError):
            result[key] = value
    return result


def _raw_env_var_text(env_vars: list[str] | None) -> dict[str, str]:
    """Each `-e KEY=VALUE`'s exact text, keyed by KEY — what `_parse_env_vars`
    sees before JSON-sniffing it into a number/boolean/structured value.
    """
    if not env_vars:
        return {}
    return dict(entry.split("=", 1) for entry in env_vars if "=" in entry)


def _restore_raw_text_for_string_inputs(
    inline: dict[str, Any], raw: dict[str, str], document: Document
) -> None:
    """Give back the exact `-e` text for any key `interface.inputs` declares
    `type: string`, undoing `_parse_env_vars`'s JSON-sniffing for it — so
    `-e start=06` keeps "06", `-e x=1.50` keeps its trailing zero, and
    `-e drawn=true` keeps its exact case, instead of round-tripping through
    a parsed int/float/bool first.

    Best-effort: an orchestration that fails to load here still runs (and
    fails, with its own error) through the normal path below — this peek
    only restores fidelity, it never blocks the run.
    """
    try:
        doc = load_orchestration_file(document)
    except Exception:
        return
    if not isinstance(doc, dict):
        return
    iface = doc.get("interface")
    if not isinstance(iface, dict):
        return
    iface_inputs = iface.get("inputs")
    if not isinstance(iface_inputs, dict):
        return
    for key, spec in iface_inputs.items():
        if isinstance(spec, dict) and spec.get("type") == "string" and key in raw:
            inline[key] = raw[key]


def _warn_resumed_input_changes(
    *, document: Document, saved_input: dict[str, Any], overrides: dict[str, Any]
) -> None:
    """WARNING, through the usual ``circuitry`` logger, when a `--resume`'s
    own `-e` overrides change a value from the saved run's (#584) --
    finished effects besides a `use` whose own inputs changed from this
    keep their saved results (see `core.use.use_rerun_for_changed_inputs`).

    Names each changed input as ``name: <old> -> <new>`` (Python ``repr``),
    in the interface's declared order, then any undeclared ones sorted --
    only *overrides*' own keys can ever differ from *saved_input* (nothing
    else was touched), so that is this function's only candidate set.
    """
    changed = {
        key: (saved_input.get(key), value)
        for key, value in overrides.items()
        if saved_input.get(key) != value
    }
    if not changed:
        return
    declared_order: list[str] = []
    try:
        doc = load_orchestration_file(document)
    except Exception:
        doc = None
    if isinstance(doc, dict):
        iface = doc.get("interface")
        if isinstance(iface, dict):
            iface_inputs = iface.get("inputs")
            if isinstance(iface_inputs, dict):
                declared_order = [key for key in iface_inputs if key in changed]
    remaining = sorted(key for key in changed if key not in declared_order)
    parts = ", ".join(
        f"{key}: {changed[key][0]!r} -> {changed[key][1]!r}"
        for key in (*declared_order, *remaining)
    )
    logger.warning(
        "Resuming with changed input(s): %s. Other finished effects keep "
        "their saved results.",
        parts,
    )


def _find_last_effect_value(state: dict[str, Any]) -> Any:
    """Walk prime to find the last completed effect's value, recursing into dynamics."""
    prime = state.get("prime")
    if not isinstance(prime, dict):
        return None
    last_val = None
    for key, val in prime.items():
        if key in ("value", "meta"):
            continue
        if isinstance(val, dict):
            # If this child is a dynamic/scope container, recurse into it
            # to find the deepest leaf value.
            inner = _find_deepest_value(val)
            if inner is not None:
                last_val = inner
    return last_val


def _find_deepest_value(node: dict[str, Any]) -> Any:
    """Recursively find the last 'value' in a nested effect tree."""
    last_val = None
    if "value" in node:
        # Check if this is a leaf (value is not just a container marker like True)
        candidate = node["value"]
        if not isinstance(candidate, bool):
            last_val = candidate
    for key, val in node.items():
        if key in ("value", "meta"):
            continue
        if isinstance(val, dict):
            inner = _find_deepest_value(val)
            if inner is not None:
                last_val = inner
    return last_val


def _current_cwd_or_none() -> str | None:
    """``str(Path.cwd())``, or ``None`` when the working directory no
    longer exists (removed during the run) -- never raises, so a run
    whose cwd vanished mid-run still leaves a stash instead of crashing
    after ``--out`` is already on disk.
    """
    try:
        return str(Path.cwd())
    except OSError:
        return None


def _save_last_run(args: dict[str, Any], *, began: bool = True) -> None:
    """Stash the current run args for --last replay. For a run that never *began*, the
    last one that did is kept beside them: that is the one that ``--resume last`` means.

    Written atomically (:func:`~circuitry.core.whole_file.replace_file`),
    0600 from creation, in a directory created 0700 whatever the umask. The
    stash holds every ``-e`` value of the run, so a reader must never see a
    half-written file, and neither the directory nor the file may end up
    looser than that.
    """
    try:
        stash_dir = _LAST_RUN_PATH.parent
        stash_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        if not began:
            args = {**args, LAST_BEGUN: arguments_last_begun(read_last_run(_LAST_RUN_PATH))}
        replace_file(_LAST_RUN_PATH, json.dumps(args) + "\n")
    except Exception:
        pass  # Best-effort; don't fail the run


#: What counts beside ``--last``: how the same run is shown and saved, and where in
#: it to begin and to end. Any other option would make it another run, so ``cof run``
#: refuses it there.
_BESIDE_LAST = frozenset(
    {
        "allow_capabilities",
        "decompose_out",
        "dry_run",
        "events",
        "explain_routing",
        "from_path",
        "json_out",
        "label",
        "live_state",
        "out",
        "pretty",
        "print_state",
        "quiet",
        "set_pairs",
        "skip_preflight",
        "tail",
        "until_path",
        "verbose",
    }
)


def _given_on_the_command_line(ctx: typer.Context) -> dict[str, str]:
    """The parameters of *ctx* that the command line has, by name, each as it is
    written there: an option's flag, an argument's value."""
    given: dict[str, str] = {}
    for param in ctx.command.params:
        source = ctx.get_parameter_source(param.name or "")
        if param.name is None or source is None or source.name != "COMMANDLINE":
            continue
        value = ctx.params.get(param.name)
        if param.param_type_name == "argument":
            given[param.name] = str(value)
            continue
        flags = param.secondary_opts if value is False else param.opts
        given[param.name] = next((flag for flag in flags if flag.startswith("--")), flags[0])
    return given


def _refuse_beside_last(given: dict[str, str]) -> None:
    refused = [flag for name, flag in given.items() if name not in {*_BESIDE_LAST, "last"}]
    if refused:
        console.print(
            "[red]Error:[/red] --last repeats the last run with its own document, inputs "
            f"and settings, so it can't be combined with {escape(', '.join(refused))}. "
            "Run the document itself with what you want to change.",
            soft_wrap=True,
        )
        raise typer.Exit(code=1)


#: What a run that goes on takes from the command line, besides what counts beside
#: ``--last``.
_BESIDE_A_PAUSED_RUN = (_BESIDE_LAST - {"dry_run", "from_path", "set_pairs", "until_path"}) | {
    "force",
    "orchestration",
    "resume",
}


def _refuse_beside_a_paused_run(given: dict[str, str]) -> None:
    refused = [flag for name, flag in given.items() if name not in _BESIDE_A_PAUSED_RUN]
    if refused:
        console.print(
            "[red]Error:[/red] A run that waited goes on with its own inputs and settings, "
            f"so --resume can't be combined with {escape(', '.join(refused))} here.",
            soft_wrap=True,
        )
        raise typer.Exit(code=1)


@contextmanager
def _error_ends_the_command() -> Iterator[None]:
    try:
        yield
    except CannotGoOn as exc:
        console.print(f"[red]Error:[/red] {escape(str(exc))}", highlight=False, soft_wrap=True)
        raise typer.Exit(code=1) from None


def _paused_run(
    resume: str | None, orchestration: str | None, *, state: Path | None, starts_from_step: bool
) -> WaitingRun | None:
    if not resume or resume == "last" or state is not None or starts_from_step:
        return None
    from ..ask.folder import FolderError

    with _error_ends_the_command():
        try:
            return find_paused(resume)
        except FolderError as exc:
            if orchestration is None:
                raise CannotGoOn(str(exc)) from exc
            # The run can be one that runtime.persistence has saved.
            err_console.print(f"[yellow]Warning:[/yellow] {escape(str(exc))}", highlight=False, soft_wrap=True)
            return None


def _check_document_of(paused: WaitingRun, orchestration: str | None) -> None:
    """If a document is named beside a paused run, it has to be the one of that run."""
    document = Path(str(paused.data.get("cwd")), str(paused.data.get("document")))
    if orchestration not in (None, document.stem) and Path(str(orchestration)).absolute() != document:
        raise CannotGoOn(f"That run is one of {document}, not of {orchestration}.")


def _limit_options(
    max_time: str | None, max_tokens: int | None, max_cost: float | None
) -> dict[str, Any]:
    """The limits that were given as options, by the keys of ``runtime.limits``."""
    given = {"time": max_time, "tokens": max_tokens, "cost_usd": max_cost}
    return {key: value for key, value in given.items() if value is not None}


def _failure_exit_code(result: RunResult) -> int:
    """130 (128 + SIGINT) for Ctrl-C (#270 F6), 143 for SIGTERM (#338) and 129
    for a hangup (#357); 124, which ``timeout`` has, for a limit of the run
    (#1170). Each is as resumable as an ordinary failure, which is 1."""
    if result.sigterm:
        return 143
    if result.sighup:
        return 129
    if result.interrupted:
        return 130
    return 124 if result.limit is not None else 1


def _failure_heading(result: RunResult) -> str:
    if result.interrupted:
        return "[red]Run interrupted[/red]"
    return "[red]Run stopped[/red]" if result.limit is not None else "[red]Run failed[/red]"


def _print_json_result(
    *, ok: bool, error: str | None, warnings: list[str], state_out: Path | None
) -> None:
    """``--json``'s object for a run whose state isn't printed."""
    payload = {
        "ok": ok,
        "error": error,
        "warnings": warnings,
        "state_out": str(state_out) if state_out else None,
    }
    console.print_json(json.dumps(payload))


def _load_last_run(*, begun: bool = False) -> LastRun:
    """Load the stashed last run; with *begun*, the last one that began.

    A missing stash and an unparseable one both raise a one-line
    :class:`typer.BadParameter` — never a bare traceback from a half-read
    JSON file — at the same exit code ``--last`` already uses for "no
    previous run", via :func:`read_last_run`'s own total read.
    """
    stash = read_last_run(_LAST_RUN_PATH)
    if begun and stash is not None:
        stash = stash.begun
    if stash is None:
        raise typer.BadParameter("No previous run found. Run an orchestration first.")
    if not stash.ok:
        raise typer.BadParameter(stash.error)
    if not stash.orchestration:
        raise typer.BadParameter(f"{stash.path} does not name an orchestration.")
    return stash


def _join_resolved_names(names: list[str]) -> str:
    """English list join for the "Resolved ..." line: one name alone,
    two as ``"a and b"``, three or more as ``"a, b and c"`` (no Oxford
    comma) -- electricity's own ``join_resolved_names`` matches this.
    """
    if not names:
        return ""
    if len(names) == 1:
        return names[0]
    return f"{', '.join(names[:-1])} and {names[-1]}"


def _resolve_last_run_cwd(
    stashed: dict[str, Any],
    orchestration: str,
    config: Path | None,
    state: Path | None,
    profile_from_state: Path | None,
    as_path: Path | None,
) -> tuple[str, Path | None, Path | None, Path | None, Path | None]:
    """Resolve a ``--last`` stash's relative ``orchestration``/``config``/
    ``state``/``profile_from_state``/``as`` against the working directory the
    stashed run itself ran from (#776), printing one line naming what it
    resolved when that directory differs from this invocation's own. A
    stash with no ``cwd`` key (written before this change), or one
    replayed from the same directory it was written in, is left exactly
    as given, resolved against *this* invocation's own cwd the same way
    as before.
    """
    cwd = stashed.get("cwd")
    if not cwd:
        return orchestration, config, state, profile_from_state, as_path
    base = Path(cwd)
    try:
        same_cwd = base == Path.cwd()
    except OSError:
        same_cwd = False
    if same_cwd:
        # Replaying from the same directory needs no explicit resolution:
        # a relative path already resolves against today's cwd on its
        # own, the same as a stash with no ``cwd`` key at all.
        return orchestration, config, state, profile_from_state, as_path
    resolved: list[str] = []
    if orchestration and not Path(orchestration).is_absolute():
        orchestration = str(base / orchestration)
        resolved.append("orchestration")
    if as_path is not None and not as_path.is_absolute():
        as_path = base / as_path
        resolved.append("as")
    if config is not None and not config.is_absolute():
        config = base / config
        resolved.append("config")
    if state is not None and not state.is_absolute():
        state = base / state
        resolved.append("state")
    if profile_from_state is not None and not profile_from_state.is_absolute():
        profile_from_state = base / profile_from_state
        resolved.append("profile_from_state")
    if resolved:
        err_console.print(
            f"Resolved {_join_resolved_names(resolved)} against {base} "
            "(the last run's working directory).",
            highlight=False, soft_wrap=True, markup=False,
        )
    return orchestration, config, state, profile_from_state, as_path


def _resolve_resume_state(
    *,
    resume: str,
    force: bool,
    state_arg: Path | None,
    orch_path: Path,
    document: Document,
    env_vars: list[str] | None,
    cfg: CircuitryConfig,
    trust_document: bool,
    library_registry: LibraryRegistry,
    remote_library_source: bool,
    paused: WaitingRun | None = None,
) -> tuple[dict[str, Any], list[str], Path | None, dict[Path, bytes] | None]:
    """The saved state ``--resume`` continues from, the args to replay
    alongside it, the file it came from (``None`` for a run-id, which has
    no single file of its own), and the file-read cache its own document-
    change check already built (``None`` when ``--force`` skipped that
    check, or it failed to even read the document) — with the safety
    check (#270) already applied. The caller uses the third value as the
    default ``--out`` when it didn't name one itself (#270 F10), and the
    fourth as ``RunRequest.file_cache`` (#405): the document this check
    found unchanged is the exact same one the run then loads, digests and
    compiles, so neither reads it, or any prompt file it references, a
    second time.

    Its sources, picked by what the caller gave:

    * *paused*: a run that has died while a question was open.

    * ``--state <file>`` (also given): that file, named explicitly — the
      most direct way to point at "whatever the run left behind".
    * ``--resume last``: the most recent run's own ``--out``, found via the
      ``--last`` stash (#320) — that file already carries its own resolved
      ``input.*``, so (unlike plain ``--last``) nothing from the stash's
      ``-e`` args is replayed on top of it.
    * ``--resume <run-id>``: looked up in the orchestration's configured
      ``runtime.persistence`` backend.

    Raises ``typer.BadParameter`` naming exactly what's missing or
    mismatched; the caller turns that into the usual CLI error.
    """
    replay_env_vars: list[str] = []
    resume_source_path: Path | None = None
    resume_file_cache: dict[Path, bytes] | None = None
    if paused is not None:
        loaded = state_of(paused)
    elif state_arg is not None:
        try:
            loaded = _read_state_file(state_arg)
        except FileNotFoundError as exc:
            raise typer.BadParameter(str(exc)) from exc
        resume_source_path = state_arg
    elif resume == "last":
        stash = read_last_run()
        stash = stash and stash.begun
        if stash is None:
            raise typer.BadParameter(
                "No previous run found — nothing to resume from."
            )
        if not stash.ok:
            raise typer.BadParameter(f"{stash.error} Nothing to resume from.")
        if Path(stash.document) != orch_path and stash.document != str(orch_path):
            raise typer.BadParameter(
                f"The last run was {stash.document!r}, not {orch_path} — "
                "run that orchestration again, or pass --state <file> to "
                "resume a specific saved state instead of 'last'."
            )
        if stash.out_path is None:
            raise typer.BadParameter(
                "The last run did not use --out, so it saved no state to resume from."
            )
        try:
            loaded = _read_state_file(stash.out_path)
        except FileNotFoundError as exc:
            raise typer.BadParameter(
                f"The last run's --out file is gone: {exc}"
            ) from exc
        resume_source_path = stash.out_path
        # Not replayed from the stash: the saved state (just loaded) already
        # carries the resolved `input.*` from that run, so replaying the
        # stashed `-e` pairs on top would be redundant at best — and at
        # worst (a redacted secret) would feed the literal redaction marker
        # in as a real value, which plain `--last` already refuses outright
        # (#270 F9). A caller who wants different inputs this time passes
        # its own `-e`, checked against `loaded["input"]` below.
    else:
        try:
            orch = load_orchestration_file(document)
            effective = resolve_effective_settings(
                cfg=cfg,
                orch=orch,
                trust_document=trust_document,
                document_name=orch_path.name,
            )
            persistence = build_persistence_backend(effective.runtime or {})
        except typer.BadParameter:
            raise
        except Exception as exc:
            raise typer.BadParameter(
                f"Could not resolve {orch_path}'s runtime.persistence backend "
                f"to look up --resume {resume!r}: {exc}"
            ) from exc
        if persistence is None:
            raise typer.BadParameter(
                "--resume <run-id> needs this orchestration's "
                "runtime.persistence backend enabled — that's how a run-id "
                "is looked up. Use --resume last or --state <file> instead, "
                "or configure persistence."
            )
        try:
            found = persistence.load_run(orchestration_path=str(orch_path), run_id=resume)
        except Exception as exc:
            raise typer.BadParameter(
                f"Could not look up --resume {resume!r}: {exc}"
            ) from exc
        if found is None:
            raise typer.BadParameter(
                f"No persisted state found for run-id {resume!r} and "
                f"orchestration {orch_path} — check the run-id, and that it "
                "was run against this same orchestration."
            )
        loaded = found

    if not isinstance(loaded, dict):
        raise typer.BadParameter("The saved state to resume from is not a JSON object.")

    # Safety 1: refuse a document that changed since the run being resumed —
    # a stale node's recorded `params_rendered`/output could no longer match
    # what this document would now produce for it.
    last_run_record = loaded.get("runtime", {}).get("last_run") if isinstance(
        loaded.get("runtime"), dict
    ) else None
    recorded_hash = (
        last_run_record.get("document_hash")
        if isinstance(last_run_record, dict)
        else None
    )
    if not force:
        if not recorded_hash:
            raise typer.BadParameter(
                "The saved state to resume from has no "
                "runtime.last_run.document_hash — it wasn't written by `cof "
                "run` (or predates this field), so there is no way to tell "
                "whether this document changed since it ran. Pass --force "
                "to resume anyway."
            )
        current_hash: str | None
        try:
            from .library_sources import confinement_root_for_document

            # This check's own load/digest cycle (#405): kept, below, as
            # `resume_file_cache` and handed to the run it starts, so the
            # document this check reads and the one that run loads,
            # digests and compiles are the exact same read, never two.
            candidate_file_cache: dict[Path, bytes] = {}
            current_orch = load_orchestration_file(document, file_cache=candidate_file_cache)
            document_dir = document_folder(orch_path)
            confinement_root = confinement_root_for_document(
                orch_path,
                document_dir,
                library_registry=library_registry,
                is_cache_path=isinstance(document, Path)
                and library_registry.is_cache_path(document),
                remote_library_source=remote_library_source,
            )
            current_hash = document_content_digest(
                document,
                current_orch,
                confinement_root=confinement_root,
                file_cache=candidate_file_cache,
            )
            resume_file_cache = candidate_file_cache
        except Exception:
            # Unreadable (vanished since the check above) or unparseable —
            # either way the run itself fails moments later with a sharper
            # error; a hash that only guards a *future* --resume shouldn't
            # block this one. No cache to hand the run either, then: it
            # builds its own fresh and discovers the same problem itself.
            current_hash = None
        if current_hash is not None and current_hash != recorded_hash:
            # A state saved before #407 recorded the old algorithm's hash
            # (document bytes + each referenced prompt file's bytes, sorted,
            # no label/length) — accept that too, so it still resumes
            # without --force. The document could vanish between the read
            # above and this one; that's a no-match, not a crash.
            try:
                legacy_matches = (
                    _legacy_document_sha256(
                        orch_path,
                        current_orch,
                        confinement_root=confinement_root,
                        # It reads the document from here, too.
                        file_cache={
                            **candidate_file_cache,
                            orch_path: document_bytes(document, candidate_file_cache),
                        },
                    )
                    == recorded_hash
                )
            except OSError:
                legacy_matches = False
            if not legacy_matches:
                raise typer.BadParameter(
                    f"{orch_path} changed since the run being resumed (content "
                    "hash differs) — rerun from scratch, or pass --force to "
                    "resume anyway."
                )

    return loaded, replay_env_vars, resume_source_path, resume_file_cache


def _do_validate(
    orchestration: Path,
    json_out: bool,
    *,
    config: Path | None = None,
    skip_preflight: bool = False,
    as_path: Path | None = None,
) -> None:
    """Shared validation logic for validate and check commands."""
    # Resolve config (incl. allowlist + env-var overlays) so allowlist
    # enforcement runs alongside schema checks. ``skip_preflight``
    # disables the dependency-readiness checks in offline CI / smoke
    # contexts where binaries / hosts are not available. Resolved before
    # the header so a bad --config prints the error alone.
    cfg = resolve_config(explicit_path=config)
    document: Document = orchestration
    if as_path is not None:
        try:
            document = read_text_as(orchestration, as_path, runtime=cfg.runtime)
        except ValueError as exc:
            raise typer.BadParameter(str(exc)) from exc
    if not json_out:
        _print_header("Circuitry · Validate")
        console.print(f"[bold]Config:[/bold] {escape(str(describe_config_sources(cfg.sources)))}")
    with console.status("[cyan]Validating…[/cyan]") if not json_out else nullcontext():
        # The argument is always a path the user named: trusted like `cof run
        # ./file.yml`, so the report matches what that run would apply.
        result = validate(
            document,
            config=cfg,
            skip_preflight=skip_preflight,
            trust_document=True,
        )

    if json_out:
        console.print_json(json.dumps(result, ensure_ascii=False))
        raise typer.Exit(code=0 if result["ok"] else 1)

    if result["ok"]:
        console.print("[green]Valid[/green]")
        for line in _about_rules(result.get("rules", [])):
            console.print(escape(line))
        if result.get("secrets"):
            sources = result["secret_sources"]
            children = result.get("secret_children") or {}
            # Each child's own name sits apart from the secrets list with a
            # semicolon, not the list's own comma, so "named by root,
            # child.yml" can't be misread as another secret; a child inside
            # the root's own folder prints relative to it (the full path
            # stays in --json's secret_children).
            from .runtime_shim import _relative_to_root

            root_dir = document_folder(place_of(document))
            parts = []
            for name in result["secrets"]:
                namers = children.get(name)
                if namers:
                    displayed = [
                        namer if namer == "root" else _relative_to_root(namer, root_dir)
                        for namer in namers
                    ]
                    suffix = f"; named by {', '.join(displayed)}"
                else:
                    suffix = ""
                parts.append(f"{name} ({sources[name]}{suffix})")
            console.print(f"[bold]Secrets:[/bold] {escape(', '.join(parts))}")
            if any(sources[name] == "not defined" for name in result["secrets"]):
                console.print(
                    "Hint: a secret not defined here may still be defined by a "
                    "parent that runs this document as a use: path: child."
                )
        if result.get("web_search"):
            console.print(f"[bold]Web search:[/bold] {escape('; '.join(result['web_search']))}")
    else:
        console.print("[red]Invalid[/red]")
        for e in result.get("errors", []):
            console.print(f" - {escape(str(e))}")

    # Advisory only — deprecated aliases and type-keyword names still run.
    # Printed for both outcomes; never affects the exit code. Warnings can
    # quote document text (e.g. an ignored runtime key), so escape markup.
    for w in result.get("warnings", []):
        console.print(f"[yellow]Warning:[/yellow] {escape(w)}")

    if not result["ok"]:
        raise typer.Exit(code=1)


def _about_rules(rules: list[dict[str, Any]]) -> list[str]:
    """What is so of the rules of a document that has no broken one."""
    hold = [rule for rule in rules if rule["result"] == "holds"]
    if not hold:
        return []
    if len(rules) == 1:
        which = "Its rule holds"
    elif len(hold) == len(rules):
        which = f"All {len(rules)} rules hold"
    else:
        which = f"{len(hold)} of {len(rules)} rules {'holds' if len(hold) == 1 else 'hold'}"
    return [
        f"{which}, whatever the models say.",
        *(
            f" - {rule['rule']}, unless somebody stops the run"
            for rule in hold
            if rule["unless_stopped"]
        ),
    ]


def _library_registry(
    config_path: Path | None = None, *, cfg: CircuitryConfig | None = None
) -> LibraryRegistry:
    """Build the configured library registry, reporting config errors as CLI errors."""
    try:
        return build_registry(config_path=config_path, cfg=cfg)
    except LibrarySourceError as exc:
        console.print(f"[red]Error:[/red] {escape(str(exc))}")
        raise typer.Exit(code=1) from exc


def _warn(message: str) -> None:
    console.print(f"[yellow]Warning:[/yellow] {escape(str(message))}")


def _print_source_notices(registry: LibraryRegistry) -> None:
    """Surface "not fetched yet" hints so a miss points at the right fix."""
    for message in registry.notices():
        _warn(message)


def _lookup_entry(registry: LibraryRegistry, name: str) -> Entry | None:
    """Find an entry by bare or source-qualified name, warning on ambiguity."""
    resolution = registry.resolve(name)
    if resolution is None:
        return None
    if resolution.is_ambiguous:
        _warn(resolution.ambiguity_warning(name))
    return resolution.entry


def _names_a_file(name_or_path: str) -> bool:
    """Whether *name_or_path* is a file on disk rather than a library name.

    The first step of `_resolve_orchestration`, and what makes a `cof run`
    argument a document the user named by path — a trusted one (see
    RunRequest.trust_document).
    """
    return Path(name_or_path).is_file()


def _resolve_orchestration(
    name_or_path: str,
    *,
    registry: LibraryRegistry | None = None,
    on_warning: Any = None,
) -> Path | None:
    """Resolve an orchestration argument to a file path.

    Resolution order:
      1. Literal file path (exists on disk)
      2. Library source lookup by name, in `runtime.library.sources` order.
         Source-qualified names (`"<source>:<name>"`) skip precedence.

    Ambiguity (a bare name matching more than one source) is reported through
    *on_warning* rather than printed, so non-CLI callers — the MCP server talks
    JSON-RPC over stdout — stay silent by default.
    """
    # 1. Try as a file path
    if _names_a_file(name_or_path):
        return Path(name_or_path)

    # 2. Try library source resolution
    try:
        reg = registry if registry is not None else build_registry()
    except LibrarySourceError:
        # A malformed sources config must not make bundled names unreachable;
        # commands surface the error separately via _library_registry().
        return resolve_bundled(name_or_path)

    resolution = reg.resolve(name_or_path)
    if resolution is None:
        return None
    if resolution.is_ambiguous and callable(on_warning):
        on_warning(resolution.ambiguity_warning(name_or_path))
    return resolution.path


def _is_remote_library_source(name_or_path: str, registry: LibraryRegistry) -> bool:
    """Whether *name_or_path* resolves to an entry from a refreshable
    (``REFRESHABLE``) library source — today, a ``github`` one.

    Capability consent (#275) scopes its whole-document gate to documents
    that did not come from the user's own disk: a ``cof fetch``/
    ``cof run-library`` asset, and — this — a remote library source run by
    bare name (``cof run hub/entry``), not just by the dedicated command. A
    ``folder``/``curation`` source stays ungated: both are already on the
    user's own disk or bundled with Circuitry itself, same as a path run.
    """
    if _names_a_file(name_or_path):
        return False
    resolution = registry.resolve(name_or_path)
    if resolution is None:
        return False
    return registry.is_refreshable(resolution.entry.source)


def _read_answers_file(file: Path | None) -> dict[str, Any] | None:
    if file is None:
        return None
    # Not at the top: it loads what reads CEL, which `cof --help` does without.
    from ..ask.sources import read_answers

    try:
        return read_answers(file)
    except ValueError as exc:
        console.print(f"[red]Error:[/red] --answers: {escape(str(exc))}", soft_wrap=True)
        raise typer.Exit(code=1) from exc


RUN_EPILOG = """
[bold]Examples:[/bold]
  cof run hello -e name=World
  cof run research-brief -e topic='...'
  cof run ./my-orch.yml -e topic=cats --tail
  cof run ./my-orch.yml --live-state ./state.json
  cof run learn/hello -e name=World --model gpt-oss:20b
  cof run learn/hello -e name=World --adapter ollama --model llama3.1:8b
  cof run ./my-orch.yml --explain-routing
  cof run ./my-orch.yml --decompose-out ./plans
  cof run ./my-orch.yml --scoring --routing --decompose
  cof run ./my-orch.yml --no-routing
  cof run --last
  cof run ./my-orch.yml --resume last
  cof run ./my-orch.yml --state ./run.json --resume x
  cof run ./my-orch.yml --state ./run.json --from prime.draft --until prime.draft
  cof run ./my-orch.yml --state ./run.json --set prime.draft.value=@draft.txt
  cof run ./changed.yml --as ./my-orch.yml
  cof run ./release.yml --answers ./answers.yml
  cof run ./release.yml --no-ask
  echo publish | cof run ./release.yml

[bold]Resolution order:[/bold] local file path > bundled orchestration name.

[bold]--resume[/bold] continues an interrupted or failed run of the SAME
orchestration from its saved state: an effect that already finished without
error is skipped and reused; the first unfinished or failed one, and
everything after it, reruns (a named loop keeps the passes that have
finished). 'last' finds the saved state through the --last stash; a run-id is that
of a run that waited for an answer when it died, or is looked up in the
orchestration's runtime.persistence backend; --state
<file> --resume names a saved state file directly. Refuses a document that
changed since that run unless --force. The inputs are those of the saved run;
-e changes them.

[bold]--from[/bold] starts from a step of an earlier run: what comes before it is
reused as it was recorded, decisions and plans too, and the step and what comes
after it runs. [bold]--set[/bold] gives a step a value of your own, and the run goes
on after it. [bold]--until[/bold] ends the run after a step, and after the question
that comes right after it. The earlier run comes from --state <file>, --resume or
--last, and its file isn't changed; --out says where the new state goes. With
--dry-run you see what would be reused.

[bold]--as[/bold] tries a changed text without touching the document: it is read from
the file, and everything else is as if it stood in the document at the path.
A saved run of that document needs --force, as for any changed one.

[bold]Questions[/bold] of 'ask' steps come as a form in this terminal, below what the
run prints, and the run waits for your answer. The last line of the form says
which keys work. With CIRCUITRY_FORMS=plain they come in plain text, line by
line, which a screen reader can follow. So they do with TERM=dumb, in a
terminal with fewer than 60 columns or 16 lines, and under Windows. 'cof
answer' answers them from another terminal.

[bold]Trust:[/bold] a file you name by path applies its whole runtime: block
and plugins: list, with one notice naming any host settings among them; a
library name applies only runtime.complexity, runtime.limits and runtime.state.

[bold]Settings precedence:[/bold] CLI flags (--adapter/--model) > --profile >
orchestration > environment (CIRCUITRY_ADAPTER/CIRCUITRY_MODEL) > config file
> defaults. Env vars overlay the config layer, so a flag or profile beats them.

[bold]Complexity switches:[/bold] --scoring/--no-scoring, --routing/--no-routing,
--decompose/--no-decompose, and --split/--no-split each override one
runtime.complexity.<switch>.enabled for this run only, ranking above the
orchestration and config the same way --adapter/--model do. --routing/
--decompose still need scoring on (from --scoring or config) — turning either
on without it is the same prerequisite error the config path raises; --split
needs no scoring. --no-routing also overrides any --profile per-effect
routing pin, since routing is off for the whole run either way.
Run [bold]cof list[/bold] to see available bundled orchestrations.

[yellow]Note:[/yellow] do not pass secrets via -e KEY=VALUE or --set; use environment
variables or a config file instead. Values for keys and steps matching common secret
patterns (api_key, token, password, secret, etc.) are redacted before being
written to ~/.config/circuitry/last-run.json, and `--last` will refuse to
replay redacted runs.
"""


@app.command(
    "run",
    help="Execute an orchestration.",
    epilog=RUN_EPILOG,
)
def run_cmd(
    ctx: typer.Context,
    orchestration: str | None = typer.Argument(
        None,
        help="Path to orchestration file, or name of a bundled orchestration.",
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
    state: Path | None = typer.Option(
        None, "--state", "-s", help="Optional input state JSON."
    ),
    out: Path | None = typer.Option(
        None, "--out", "-o", help="Write resulting state JSON to this path.",
        readable=False,
    ),
    pretty: bool = typer.Option(
        False, "--pretty", help="Pretty-print JSON when writing/printing."
    ),
    print_state: bool = typer.Option(
        False, "--print", help="Print resulting state JSON to stdout."
    ),
    dry_run: bool = typer.Option(
        False, "--dry-run",
        help=(
            "Go through the document without asking a model or running a tool. Saves nothing "
            "but to an --out that is named with it, and is never the last run."
        ),
    ),
    json_out: bool = typer.Option(
        False, "--json", help="Machine-readable output only (minimal logs)."
    ),
    quiet: bool = typer.Option(
        False,
        "--quiet",
        help=(
            "Suppress non-essential output. With --out and without --json, a run "
            "that succeeds prints nothing."
        ),
    ),
    verbose: bool = typer.Option(
        False, "--verbose", "-v",
        help="Show detailed progress; with --tail or --json, and into a pipe, on stderr.",
    ),
    live_state: Path | None = typer.Option(
        None, "--live-state",
        readable=False,
        help="Mirror state atomically to this file while the run goes (at most every "
        "0.5 s, and once more when it ends). For live monitoring.",
    ),
    events: Path | None = typer.Option(
        None, "--events",
        readable=False,
        help="Write a JSONL stream of effect starts and ends to this file as the run "
        "goes (created or truncated up front). Shows what --live-state cannot: a "
        "running tree branch, use child, or chain leaf.",
    ),
    env_vars: list[str] | None = typer.Option(
        None, "-e",
        help="Inline state variable (KEY=VALUE). Repeatable.",
    ),
    label: str | None = typer.Option(
        None, "--label",
        help=(
            "Literal text for this run's label, shown wherever a run's label "
            "appears (e.g. --events' run_start, runtime.last_run.label). "
            "Beats the document's top-level name: template; never "
            "rendered. Cleaned the same way either way: whitespace collapsed "
            "to one space, control characters and escape sequences dropped, "
            "trimmed, and cut at 64 characters; empty after cleaning means no "
            "label. --resume re-renders the document's name from the same "
            "inputs unless this is given."
        ),
    ),
    tail: bool = typer.Option(
        False, "--tail",
        help="Print only the final effect's value as plain text. Ideal for piping.",
    ),
    last: bool = typer.Option(
        False, "--last",
        help=(
            "Re-run the most recent orchestration with the same arguments. The options "
            "that say how the run is shown and saved count beside it, for this run and the "
            "next --last: --out, --pretty, --print, --json, --quiet, --verbose, --tail, "
            "--live-state, --events, --explain-routing, --decompose-out, --label, "
            "--skip-preflight. So do --from and --set, which start from the last run's "
            "--out, and --until. So do --allow-capabilities and --dry-run, for this run only. "
            "A dry run beside it is a look: it writes only to a file that you name beside "
            "it, and the next --last is the real run again. "
            "Any other option is an error, and so is an orchestration."
        ),
    ),
    resume: str | None = typer.Option(
        None, "--resume",
        help=(
            "Resume an interrupted or failed run of the SAME orchestration "
            "from its saved state: 'last' (the most recent run's --out) or "
            "a run-id: of a run that waits for an answer and isn't there any more, "
            "or else looked up in the orchestration's configured "
            "runtime.persistence backend. Effects whose node already "
            "finished without error are skipped and reused; the first "
            "unfinished or failed one, and everything after it, reruns. A "
            "named loop keeps the passes that have finished. Combine with "
            "--state <file> to resume from a specific saved state file "
            "directly instead of 'last'/a run-id."
        ),
    ),
    as_path: Path | None = typer.Option(
        None, "--as",
        metavar="PATH",
        help=(
            "Run the text of the file as if it stood in the document at this path: "
            "relative paths, profiles and names are those of that document. It isn't "
            "read or changed, and needn't be there; its folder does."
        ),
    ),
    from_path: str | None = typer.Option(
        None, "--from",
        metavar="PATH",
        help=(
            "Start from this step of an earlier run (e.g. prime.fix.iter_1.review): "
            "everything before it is reused as recorded, it and what comes after it "
            "runs. Needs --state <file>, --resume or --last, whose file isn't changed."
        ),
    ),
    set_pairs: list[str] | None = typer.Option(
        None, "--set",
        metavar="PATH.value=VALUE",
        help=(
            "Give a step of an earlier run this value (or =@FILE, what is in the "
            "file). The run goes on after it, or starts at --from. Repeatable "
            "with --from. Needs --state <file>, --resume or --last."
        ),
    ),
    until_path: str | None = typer.Option(
        None, "--until",
        metavar="PATH",
        help=(
            "End the run after this step, and after the question that comes right "
            "after it. That is a success. --resume goes on from there by its own rules, "
            "and can run some finished steps again: see 'From a step, and up to a step' in "
            "the orchestration reference."
        ),
    ),
    force: bool = typer.Option(
        False, "--force",
        help=(
            "With --resume, --from or --set, continue even though the "
            "orchestration's content changed since the saved run."
        ),
    ),
    skip_preflight: bool = typer.Option(
        False, "--skip-preflight",
        help="Bypass dependency preflight; run even if check()s reported missing deps.",
    ),
    answers: Path | None = typer.Option(
        None, "--answers",
        metavar="FILE",
        help=(
            "Answers to the questions of 'ask' steps, as YAML or JSON: the path of a "
            "step and its answer (prime.approve: publish). A list has one answer for "
            "each time that the question is asked."
        ),
    ),
    no_ask: bool = typer.Option(
        False, "--no-ask",
        help=(
            "Ask nobody: the questions of 'ask' steps take their defaults. The run "
            "doesn't start if one has neither a default nor an answer in --answers."
        ),
    ),
    allow_capabilities: str | None = typer.Option(
        None, "--allow-capabilities",
        help=(
            "Comma-separated capabilities "
            "(shell,python_eval,fs-write,fs-read,network,env,ask) to "
            "approve for this run without prompting — a scripted/CI escape hatch for "
            "a use: ref: child that needs fresh consent. Not persisted; see `cof trust` "
            "to approve a document permanently."
        ),
    ),
    profile: str | None = typer.Option(
        None, "--profile",
        help=(
            "Named profile to apply (profiles/<name>.yml, orchestration-scoped "
            "wins over project-level). Precedence: CLI > profile > orchestration > config."
        ),
    ),
    profile_from_state: Path | None = typer.Option(
        None, "--profile-from-state",
        help=(
            "Reconstruct and apply the profile recorded at "
            "runtime.effective_settings.profile in this state JSON (e.g. a "
            "prior --out), instead of discovering profiles/<name>.yml by "
            "name. Fails if that record was redacted. Mutually exclusive "
            "with --profile."
        ),
    ),
    adapter: str | None = typer.Option(
        None, "--adapter",
        help="Adapter to use for this run. Beats CIRCUITRY_ADAPTER, --profile, and the orchestration.",
    ),
    model: str | None = typer.Option(
        None, "--model",
        help="Model to use for this run. Beats CIRCUITRY_MODEL, --profile, and the orchestration.",
    ),
    explain_routing: bool = typer.Option(
        False, "--explain-routing",
        help=(
            "Print each prompt effect's complexity score, band, and model "
            "choice as it dispatches. Needs runtime.complexity.scoring.enabled; "
            "prints nothing if scoring is off. Suppressed by --quiet/--json; "
            "with --tail, on stderr."
        ),
    ),
    decompose_out: Path | None = typer.Option(
        None, "--decompose-out",
        readable=False,
        help=(
            "Write every triggered decomposition's generated orchestration to "
            "this directory, one file per effect (failed plans included, "
            "marked as such). Needs runtime.complexity.decomposition.enabled; "
            "a run that never decomposes writes nothing."
        ),
    ),
    scoring: bool | None = typer.Option(
        None, "--scoring/--no-scoring",
        help=(
            "Force runtime.complexity.scoring on/off for this run. Beats "
            "--profile and the orchestration/config; omit to leave it resolved "
            "as configured."
        ),
    ),
    routing: bool | None = typer.Option(
        None, "--routing/--no-routing",
        help=(
            "Force runtime.complexity.routing on/off for this run. Beats "
            "--profile and the orchestration/config; --no-routing also drops "
            "any profile per-effect routing pin, since routing is off for the "
            "whole run either way. Requires scoring (from this flag or "
            "config) when turned on."
        ),
    ),
    decompose: bool | None = typer.Option(
        None, "--decompose/--no-decompose",
        help=(
            "Force runtime.complexity.decomposition on/off for this run. "
            "Beats --profile and the orchestration/config. Requires scoring "
            "(from this flag or config) when turned on."
        ),
    ),
    split: bool | None = typer.Option(
        None, "--split/--no-split",
        help=(
            "Force runtime.complexity.splitting on/off for this run. Beats "
            "--profile and the orchestration/config. Needs no scoring: an "
            "effect's split.budget_tokens still splits even with this "
            "off, and --no-split does not stop it either — only an effect's "
            "split.enabled: false opts it out."
        ),
    ),
    max_time: str | None = typer.Option(
        None, "--max-time",
        help=(
            "Stop the run once it has worked this long, as 90s, 30m or 1h30m. "
            "The smallest of this, the document's and the config's "
            "runtime.limits counts; so for --max-tokens and --max-cost."
        ),
    ),
    max_tokens: int | None = typer.Option(
        None, "--max-tokens",
        help="Stop the run once its models have used this many tokens, sent and received.",
    ),
    max_cost: float | None = typer.Option(
        None, "--max-cost",
        help="Stop the run once it has cost this many US dollars, as far as its steps report a cost.",
    ),
):
    if resume and last:
        console.print("[red]Error:[/red] --resume and --last are mutually exclusive.")
        raise typer.Exit(code=1)
    silent_success = quiet and not json_out
    goes_on_with = _paused_run(
        resume, orchestration, state=state, starts_from_step=bool(from_path or set_pairs)
    )

    # --last: replay stashed args
    stashed_trust: bool | None = None
    stashed_remote_library_source: bool | None = None
    stashed_service_profile: str | None = None
    stashed: dict[str, Any] = {}
    changed_beside_last: set[str] = set()
    repeats_a_refused_one = False
    looks_at_last = False
    if last or goes_on_with is not None:
        given = _given_on_the_command_line(ctx)
        changed_beside_last = {*given} - {"last", "allow_capabilities"}
        if goes_on_with is None:
            _refuse_beside_last(given)
            last_run = _load_last_run(begun=bool({"from_path", "set_pairs"} & given.keys()))
            stashed, repeats_a_refused_one = last_run.command, last_run.never_began
        else:
            _refuse_beside_a_paused_run(given)
            out, live_state, events, decompose_out = (
                path and path.absolute() for path in (out, live_state, events, decompose_out)
            )
            with _error_ends_the_command():
                stashed = arguments_of(goes_on_with)
                _check_document_of(goes_on_with, orchestration)
                check_variables_of(goes_on_with)
                work_in_its_folder(goes_on_with)
        # A dry run of a real run writes to none of that one's files.
        looks_at_last = "dry_run" in given and stashed.get("dry_run") is not True

        def replayed(name: str, own: Any, default: Any = None) -> Any:
            """This command line's own value, else the last run's."""
            return own if name in given else stashed.get(name, default)

        def replayed_path(name: str, own: Path | None) -> Path | None:
            value = own if looks_at_last else replayed(name, own)
            return Path(value) if value else None

        # `--tail` and `--json`/`--print` exclude each other: the one asked for
        # now replaces the last run's.
        if "tail" in given:
            stashed = {**stashed, "json_out": False, "print_state": False}
        elif {"json_out", "print_state"} & given.keys():
            stashed = {**stashed, "tail": False}
        orchestration = stashed["orchestration"]
        # The stash holds the resolved file even for a library name, so
        # whether the original run named a file (trust_document) or came
        # from a remote library source (remote_library_source) comes from
        # the stash too — re-resolving the stashed, already-local path would
        # always say neither.
        stashed_trust = stashed.get("trust_document") is True
        stashed_remote_library_source = stashed.get("remote_library_source") is True
        # A run-library run stashed with `--service-profile` applied its
        # adapter/model/runtime/plugin overrides on top of `cfg` before
        # fetching and running — replaying via plain `cof run --last`
        # otherwise rebuilds `cfg` from `config` alone and silently drops
        # every one of them (#265 part 2 follow-up).
        stashed_service_profile = stashed.get("service_profile")
        config = Path(stashed["config"]) if stashed.get("config") else None
        from_the_last = bool({"from_path", "set_pairs"} & given.keys())
        if from_the_last and not stashed.get("out"):
            console.print(
                "[red]Error:[/red] The last run did not use --out, so it saved no state to "
                "start from."
            )
            raise typer.Exit(code=1)
        state_before = stashed.get("out" if from_the_last else "state")
        state = Path(state_before) if state_before else None
        profile_from_state = (
            Path(stashed["profile_from_state"]) if stashed.get("profile_from_state") else None
        )
        as_path = Path(stashed["as"]) if stashed.get("as") else None
        orchestration, config, state, profile_from_state, as_path = _resolve_last_run_cwd(
            stashed, orchestration, config, state, profile_from_state, as_path
        )
        out = replayed_path("out", out)
        pretty = replayed("pretty", pretty, False)
        print_state = replayed("print_state", print_state, False)
        dry_run = replayed("dry_run", dry_run, False)
        json_out = replayed("json_out", json_out, False)
        quiet = replayed("quiet", quiet, False)
        verbose = replayed("verbose", verbose, False)
        live_state = replayed_path("live_state", live_state)
        events = replayed_path("events", events)
        env_vars = stashed.get("env_vars")
        label = replayed("label", label)
        tail = replayed("tail", tail, False)
        skip_preflight = replayed("skip_preflight", skip_preflight, False)
        answers = Path(stashed["answers"]) if stashed.get("answers") else None
        no_ask = stashed.get("no_ask") is True
        # `--allow-capabilities` stays this invocation's own: it approves one
        # run, and what a library child does may have changed since the last.
        profile = stashed.get("profile")
        adapter = stashed.get("adapter")
        model = stashed.get("model")
        explain_routing = replayed("explain_routing", explain_routing, False)
        decompose_out = replayed_path("decompose_out", decompose_out)
        scoring = stashed.get("scoring")
        routing = stashed.get("routing")
        decompose = stashed.get("decompose")
        split = stashed.get("split")
        limits = stashed.get("limits") or {}
        max_time = limits.get("time") if max_time is None else max_time
        max_tokens = limits.get("tokens") if max_tokens is None else max_tokens
        max_cost = limits.get("cost_usd") if max_cost is None else max_cost
        if from_the_last:
            # They start from what the last run saved, with its inputs. Its file
            # stays as it is, so this run needs one of its own.
            env_vars = None
            if "out" not in given:
                out = None
                if not looks_at_last:
                    not_saved = (
                        "The state of this run isn't saved: the last run's --out is what "
                        "it starts from, and stays as it is. Name another file with --out."
                    )
                    _print_run_warnings([not_saved])
        else:
            from_path = stashed.get("from")
            set_pairs = stashed.get("set")
            until_path = until_path or stashed.get("until")
            resume = resume or stashed.get("from_run")

        # Refuse to replay if the previous run stashed redacted secrets — the
        # sentinel string would silently flow into the new run as a literal.
        # The marker isn't always the whole value: a URL-shaped value keeps
        # its scheme/host around the cut (`url=http://***REDACTED***@host`),
        # so this checks for the marker anywhere past the first `=`, not
        # just an exact `=***REDACTED***` suffix (matching `LastRun.
        # has_redacted_secrets`, which this raw-dict check predates).
        given_values = {"-e": env_vars, "--set": set_pairs}
        for flag, pairs in given_values.items():
            if not any(
                isinstance(pair, str) and REDACTED in pair.partition("=")[2] for pair in pairs or ()
            ):
                continue
            console.print(
                f"[red]Error:[/red] previous run included redacted secrets in {flag} values."
            )
            console.print(
                "[dim]Re-run explicitly with the secret supplied via env var or"
                f" config file (recommended), or via {flag} for this invocation.[/dim]"
            )
            raise typer.Exit(code=1)

    configure_cli_logging(verbose=verbose)

    given_answers = _read_answers_file(answers)

    if orchestration is None and resume and resume != "last" and state is None:
        console.print(
            f"[red]Error:[/red] No run waits for an answer with the id '{escape(resume)}'. "
            "To resume another one, name its orchestration, too.",
            highlight=False,
            soft_wrap=True,
        )
        raise typer.Exit(code=1)
    if orchestration is None:
        console.print("[red]Error:[/red] Missing orchestration. Use --last or provide a path/name.")
        console.print("[dim]Tip: run [bold]cof list[/bold] to see available orchestrations.[/dim]")
        raise typer.Exit(code=1)

    # Resolved once, up front, so a project config the run never reaches —
    # for example one skipped file that defined runtime.library sources —
    # can still explain an "Orchestration not found".
    cfg = resolve_config(explicit_path=config)

    if stashed_service_profile:
        try:
            svc_profile = resolve_service_profile(
                cfg=cfg, profile_name=stashed_service_profile
            )
            cfg = apply_service_profile(cfg=cfg, profile=svc_profile)
        except Exception as exc:
            console.print(
                f"[red]Error:[/red] Could not reapply service profile "
                f"{escape(repr(stashed_service_profile))}: {escape(str(exc))}"
            )
            raise typer.Exit(code=1) from exc

    # A file named by path is trusted with its whole runtime:/plugins:; a
    # library name resolves to someone else's document and stays limited.
    trust_document = (
        stashed_trust if stashed_trust is not None else _names_a_file(orchestration)
    )

    # Resolve orchestration: local file path > library source name
    run_registry = _library_registry(config, cfg=cfg)
    text: DocumentText | None = None
    if as_path is not None:
        try:
            text = read_text_as(Path(orchestration), as_path, runtime=cfg.runtime)
        except ValueError as exc:
            console.print(f"[red]Error:[/red] {escape(str(exc))}", soft_wrap=True)
            raise typer.Exit(code=1) from exc
    orch_path = as_path or _resolve_orchestration(
        orchestration,
        registry=run_registry,
        on_warning=lambda message: _print_run_warnings([message]),
    )
    if orch_path is None:
        console.print(f"[red]Error:[/red] Orchestration not found: {escape(str(orchestration))}")
        _print_run_warnings([*run_registry.notices(), *cfg.resolution_warnings()])
        console.print("[dim]Tip: run [bold]cof list[/bold] to see available orchestrations.[/dim]")
        raise typer.Exit(code=1)
    # The same cache-path override `runtime_shim.run()` applies (#343):
    # naming a path inside a library source's own cache directory is naming
    # the exact same fetched content a library-name run already limits, so
    # this command's own `--resume <run-id>` lookup below (which resolves
    # the document's `runtime.persistence` backend before `run()` ever sees
    # it) must not trust that block either.
    from .runtime_shim import effective_document_trust as _effective_document_trust

    # What is read: the file there, or the text that stands for it.
    document: Document = text or orch_path
    trust_document = _effective_document_trust(trust_document, document, run_registry)
    remote_library_source = (
        stashed_remote_library_source
        if stashed_remote_library_source is not None
        else _is_remote_library_source(orchestration, run_registry)
    )

    # Auto-pipe detection (before mutual exclusivity check so --tail wins in pipes)
    if not sys.stdout.isatty() and not tail:
        json_out = True
        quiet = True

    # Mutual exclusivity: --tail vs --print/--json
    if tail and (print_state or json_out):
        console.print("[red]Error:[/red] --tail is mutually exclusive with --print and --json.")
        raise typer.Exit(code=1)

    resumed_state: dict[str, Any] | None = None
    resume_replay_env_vars: list[str] = []
    resume_default_out: Path | None = None
    resume_file_cache: dict[Path, bytes] | None = None
    starts_from_step = bool(from_path or set_pairs)
    if starts_from_step and not (resume or state):
        console.print(
            "[red]Error:[/red] --from and --set start from an earlier run. Name its state "
            "with --state <file>, --resume last, --resume <run-id> or --last."
        )
        raise typer.Exit(code=1)
    if resume or starts_from_step:
        try:
            (
                resumed_state,
                resume_replay_env_vars,
                resume_default_out,
                resume_file_cache,
            ) = _resolve_resume_state(
                resume=resume or "last",
                force=force,
                state_arg=state,
                orch_path=orch_path,
                document=document,
                env_vars=env_vars,
                cfg=cfg,
                trust_document=trust_document,
                library_registry=run_registry,
                remote_library_source=remote_library_source,
                paused=goes_on_with,
            )
        except (typer.BadParameter, CannotGoOn) as exc:
            console.print(f"[red]Error:[/red] {escape(str(exc))}")
            raise typer.Exit(code=1) from exc

    set_values: dict[str, Any] = {}
    source_path = resume_default_out
    if starts_from_step:
        # The earlier run's file is never where this one is saved without being asked.
        resume_default_out = None
    elif dry_run:
        source_path = source_path or state
    if starts_from_step or dry_run:
        problem = source_file_error(source_path, {"--out": out, "--live-state": live_state})
        if problem is not None:
            console.print(f"[red]Error:[/red] {escape(problem)}")
            raise typer.Exit(code=1)
    if starts_from_step:
        try:
            set_values = parse_set(set_pairs, resumed_state or {})
        except ValueError as exc:
            console.print(f"[red]Error:[/red] {escape(str(exc))}")
            raise typer.Exit(code=1) from exc

    if profile and profile_from_state:
        console.print("[red]Error:[/red] --profile and --profile-from-state are mutually exclusive.")
        raise typer.Exit(code=1)

    profile_record: dict[str, Any] | None = None
    if profile_from_state:
        try:
            recorded_state = json.loads(profile_from_state.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            console.print(f"[red]Error:[/red] Could not read {escape(str(profile_from_state))}: {escape(str(exc))}")
            raise typer.Exit(code=1) from exc
        profile_record = (
            recorded_state.get("runtime", {}).get("effective_settings", {}).get("profile")
            if isinstance(recorded_state, dict)
            else None
        )
        if not isinstance(profile_record, dict):
            console.print(
                f"[red]Error:[/red] {escape(str(profile_from_state))} carries no "
                "runtime.effective_settings.profile record — that run did "
                "not use --profile, so there is nothing to reconstruct."
            )
            raise typer.Exit(code=1)

    def show_header() -> None:
        _print_header("Circuitry · Run")
        console.print(f"[bold]Config:[/bold] {escape(str(describe_config_sources(cfg.sources)))}")
        if text is not None:
            orch_label = f"{orch_path} (the text of {orchestration})"
        elif str(orch_path) == orchestration:
            orch_label = orchestration
        else:
            orch_label = f"{orchestration} ({orch_path})"
        console.print(f"[bold]Orchestration:[/bold] {escape(str(orch_label))}")
        console.print(f"[bold]State (in):[/bold] {escape(str(state or '—'))}")
        console.print(f"[bold]State (out):[/bold] {escape(str(out or '—'))}")
        if live_state:
            console.print(f"[bold]Live state:[/bold] {escape(str(live_state))}")
        if events:
            console.print(f"[bold]Events:[/bold] {escape(str(events))}")
        if decompose_out:
            console.print(f"[bold]Decompose out:[/bold] {escape(str(decompose_out))}")
        if adapter:
            console.print(f"[bold]Adapter (override):[/bold] {escape(str(adapter))}")
        if model:
            console.print(f"[bold]Model (override):[/bold] {escape(str(model))}")
        for override_label, value in (
            ("Scoring", scoring), ("Routing", routing), ("Decomposition", decompose),
            ("Splitting", split),
        ):
            if value is not None:
                console.print(
                    f"[bold]{override_label} (override):[/bold] {'on' if value else 'off'}"
                )
        console.print(f"[bold]Dry run:[/bold] {dry_run}")
        if resume:
            console.print(f"[bold]Resume:[/bold] {escape(str(resume))}{' (--force)' if force else ''}")
        if from_path:
            console.print(f"[bold]From:[/bold] {escape(from_path)}")
        for path in set_values:
            console.print(f"[bold]Set:[/bold] {escape(path)}")
        if until_path:
            console.print(f"[bold]Until:[/bold] {escape(until_path)}")
        if label:
            header_line = _label_override_header_line(label)
            if header_line:
                console.print(header_line)

    # Into a pipe, `--tail` prints the value and nothing else, so the header waits
    # for a run that fails and has none.
    header_waits = tail and not quiet and not sys.stdout.isatty()
    if not (quiet or json_out or header_waits):
        show_header()

    # Build initial state from --state file + -e overrides, or (--resume)
    # from the resolved resume source + -e overrides (the stashed env_vars,
    # for --resume last, when this invocation didn't pass its own).
    initial_state: dict[str, Any] | None = None
    if resume or starts_from_step:
        assert resumed_state is not None
        effective_env_vars = env_vars or resume_replay_env_vars or None
        inline = _parse_env_vars(effective_env_vars)
        if inline:
            _restore_raw_text_for_string_inputs(
                inline, _raw_env_var_text(effective_env_vars), document
            )
            saved_input = resumed_state.get("input")
            saved_input = dict(saved_input) if isinstance(saved_input, dict) else {}
            initial_state = apply_inline_overrides(resumed_state, inline)
            _warn_resumed_input_changes(
                document=document, saved_input=saved_input, overrides=inline
            )
        else:
            initial_state = resumed_state
    else:
        inline = _parse_env_vars(env_vars)
        if inline:
            _restore_raw_text_for_string_inputs(inline, _raw_env_var_text(env_vars), document)
            if state:
                try:
                    initial_state = _read_state_file(state)
                except FileNotFoundError as exc:
                    if header_waits:
                        show_header()
                    _print_missing_state_file_error(exc, json_out=json_out)
                    raise typer.Exit(code=1) from exc
                initial_state = apply_inline_overrides(initial_state, inline)
            else:
                initial_state = inline

    # --explain-routing prints its own line per prompt effect as it dispatches
    # (see cli.explain_routing); --quiet and --json both mean "no prose on
    # stdout", so either suppresses it same as the header/status text above.
    # `--tail` keeps stdout for the value, so it goes to stderr then; the spinner
    # goes with it, or the two would write over each other on a terminal.
    progress_console = err_console if tail and explain_routing else console
    effect_start_observer = (
        make_explain_routing_observer(progress_console.print)
        if explain_routing and not (quiet or json_out)
        else None
    )
    report_observer = (
        _make_report_console_observer(console.print)
        if not (quiet or json_out or tail or not sys.stdout.isatty())
        else None
    )

    show_status = not (quiet or json_out or verbose)
    status_holder: dict[str, Any] = {}
    says_at_once = _SaysAtOnce(status_holder)

    req = RunRequest(
        orchestration_path=orch_path,
        text=text,
        state_path=state if initial_state is None else None,
        initial_state=initial_state,
        # `--resume`'s own change check already read this document once
        # (#405); seeding this run with it means that read and this run's
        # own are the same read, not two.
        file_cache=resume_file_cache,
        out_path=out,
        dry_run=dry_run,
        validate_only=False,
        verbose=verbose,
        show_loop_progress=_show_loop_progress(verbose=verbose, quiet=quiet, json_out=json_out),
        config=cfg,
        config_path=config,
        live_state_path=live_state,
        events_path=events,
        skip_preflight=skip_preflight,
        answers=given_answers,
        no_ask=no_ask,
        profile_name=profile,
        profile_record=profile_record,
        adapter_override=adapter,
        model_override=model,
        scoring_override=scoring,
        routing_override=routing,
        decompose_override=decompose,
        split_override=split,
        limits=_limit_options(max_time, max_tokens, max_cost),
        label_override=label,
        effect_start_observer=effect_start_observer,
        report_observer=report_observer,
        decompose_out=decompose_out,
        trust_document=trust_document,
        remote_library_source=remote_library_source,
        allow_capabilities=_parse_allow_capabilities(allow_capabilities),
        capability_prompt=(
            _status_pausing_prompt(
                _capability_prompt(quiet=quiet, json_out=json_out), status_holder
            )
            if show_status
            else _capability_prompt(quiet=quiet, json_out=json_out)
        ),
        resume=bool(resume) and not starts_from_step,
        resume_default_out=resume_default_out,
        from_path=from_path,
        starts_from_file=source_path if starts_from_step and not dry_run else None,
        set_values=tuple(set_values.items()),
        until_path=until_path,
        goes_on_with=goes_on_with,
    )

    # A capability-consent prompt (#275), when one actually fires, pauses this
    # status spinner for the duration of the y/N ask (_status_pausing_prompt)
    # rather than this run losing the spinner outright on the mere chance one
    # might — most interactive runs never need to ask at all.
    status_cm = progress_console.status("[cyan]Running…[/cyan]") if show_status else None
    # A run that starts from a step is repeated from the same state.
    starts_at = source_path if starts_from_step else state
    arguments: dict[str, Any] = {
        **stashed,
        # What was typed: with `--as`, the file that the text comes from.
        "orchestration": str(orch_path if text is None else text.read_from),
        "as": str(as_path) if as_path else None,
        "cwd": _current_cwd_or_none(),
        "config": str(config) if config else None,
        "state": str(starts_at) if starts_at else None,
        "from": from_path,
        "set": redact_set_pairs(remembered_set(set_pairs)),
        "until": until_path,
        "from_run": resume if starts_from_step and source_path is None else None,
        # The raw --out flag, not the resolved path — a profile's own
        # `out:` is deliberately NOT frozen here, so a later edit to the
        # profile is still honoured on replay (see
        # test_run_out_profile_precedence.py). `resume_default_out` is
        # the one exception: the file this *resumed* run saved its own
        # progress back to by default (no --out, no profile `out:`) has
        # no profile to re-resolve on replay, and must round-trip
        # through a later `--resume last` the same way an explicit
        # --out would (#270 F10) — otherwise that resume sees "did not
        # use --out" for a run that plainly did write one.
        "out": str(out) if out else (str(resume_default_out) if resume_default_out else None),
        "pretty": pretty,
        "print_state": print_state,
        "dry_run": dry_run,
        "json_out": json_out,
        "quiet": quiet,
        "verbose": verbose,
        "live_state": str(live_state) if live_state else None,
        "events": str(events) if events else None,
        "env_vars": redact_env_pairs(env_vars),
        "label": label,
        "tail": tail,
        "skip_preflight": skip_preflight,
        "answers": str(answers.absolute()) if answers else None,
        "no_ask": no_ask,
        "profile": profile,
        "profile_from_state": str(profile_from_state) if profile_from_state else None,
        "adapter": adapter,
        "model": model,
        "explain_routing": explain_routing,
        "decompose_out": str(decompose_out) if decompose_out else None,
        "scoring": scoring,
        "routing": routing,
        "decompose": decompose,
        "split": split,
        "trust_document": trust_document,
        "remote_library_source": remote_library_source,
        **({"limits": req.limits} if req.limits else {}),
    }
    if goes_on_with is not None:
        # `--last` repeats all of it, from its own start.
        first = goes_on_with.data["arguments"]
        arguments.update({key: first.get(key) for key in ("env_vars", "state")})
    # SIGTERM for the duration of the run only (#338) — same resumable
    # cleanup path Ctrl-C/SIGINT already take, see `cli.interrupts`.
    with (
        console_on_stderr() if tail or json_out else nullcontext(),
        nullcontext() if status_cm is None else hidden_by_questions(status_cm),
        sigterm_as_interrupt(),
    ):
        if show_status:
            status_holder["status"] = status_cm
        result = run(replace(req, arguments=arguments, on_warning=says_at_once))
    says_at_once.print_the_rest(result.warnings)

    # Resolved --out path: the CLI flag if given, else the profile's `out:`
    # (precedence cli > profile > default — see cli.effective_settings). None for
    # a run that never began, so that the file keeps what an earlier one saved.
    resolved_out = result.out_path

    # Write --out for both success and failure (failure state still contains runtime metadata).
    if resolved_out:
        _write_state_json(out=resolved_out, state=result.state, pretty=pretty)

    # Stash for --last/--resume last (success or failure, skip if replaying
    # via --last itself) — a failed run must leave a stash too, or
    # `--resume last` would have no record to find its --out through (#270).
    # Env-var values for credential-shaped keys are redacted before disk write
    # — see RUN_EPILOG and circuitry.cli.redaction.
    # A `--last` with an option of its own is another run to repeat, and its
    # `--out` is where `--resume last` finds the state. So is one that begins now, after
    # it was refused before. A dry run has done nothing that could be repeated or gone
    # on with, so it is never the last run.
    begins_at_last = repeats_a_refused_one and result.began
    if not dry_run and (not last or changed_beside_last or begins_at_last):
        _save_last_run(arguments, began=result.began)

    if not result.ok:
        if json_out:
            _print_json_result(
                ok=False,
                error=result.error,
                warnings=result.warnings,
                state_out=resolved_out,
            )
        else:
            if header_waits:
                show_header()
            console.print(
                _failure_heading(result)
            )
            console.print(f"[red]Error:[/red] {escape(str(result.error))}")
            if resolved_out:
                console.print(f"[bold]State written:[/bold] {escape(str(resolved_out))}")
            totals_line = _format_run_totals_line(
                result.state.get("runtime", {}).get("last_run", {}).get("totals"),
                result.effects_ran,
            )
            if totals_line:
                console.print(f"[bold]Totals:[/bold] {totals_line}")
        raise typer.Exit(code=_failure_exit_code(result))

    if tail:
        stopped = stopped_step_value(result.state)
        val = stopped[1] if stopped else _find_last_effect_value(result.state)
        if val is not None:
            print_text(val if isinstance(val, str) else json.dumps(val))
    elif not (quiet or json_out):
        last_run = result.state.get("runtime", {}).get("last_run", {})
        console.print("[green]Run succeeded[/green]")
        if last_run.get("stopped_after"):
            console.print(f"[bold]Stopped after:[/bold] {escape(last_run['stopped_after'])}")
        if resolved_out:
            console.print(f"[bold]State written:[/bold] {escape(str(resolved_out))}")
        if starts_from_step and dry_run:
            _print_what_a_run_reuses(result.reused_steps, from_path, until_path)
        elif not print_state:
            print_run_result(console, result, resumed=bool(resume) or starts_from_step)
        totals_line = _format_run_totals_line(last_run.get("totals"), result.effects_ran)
        if totals_line:
            console.print(f"[bold]Totals:[/bold] {totals_line}")
        reused_line = _format_reused_line(last_run.get("reused"), result.effects_reused)
        if reused_line:
            console.print(f"[bold]Reused:[/bold] {reused_line}")

    # Print --print (or default print for --json with no --out)
    if not tail and (print_state or (not resolved_out and json_out)):
        console.print_json(dumps_saved_state(result.state, pretty=pretty))
    elif json_out and not (tail or silent_success):
        _print_json_result(ok=True, error=None, warnings=result.warnings, state_out=resolved_out)


@app.command("fetch", help="Fetch a shared library orchestration.")
def fetch_cmd(
    asset_id: str = typer.Argument(..., help="Shared library asset identifier."),
    version: str | None = typer.Option(
        None, "--version", "-V", help="Specific asset version. Defaults to latest."
    ),
    out: Path = typer.Option(
        ...,
        "--out",
        "-o",
        readable=False,
        help="Output path for fetched orchestration.",
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
    auth_token: str | None = typer.Option(
        None,
        "--auth-token",
        help="Shared library auth token (or set CIRCUITRY_LIBRARY_TOKEN).",
    ),
    json_out: bool = typer.Option(
        False, "--json", help="Machine-readable output only (minimal logs)."
    ),
):
    cfg = resolve_config(explicit_path=config)
    token = auth_token or os.getenv("CIRCUITRY_LIBRARY_TOKEN")

    try:
        asset = fetch_shared_orchestration(
            cfg=cfg,
            asset_id=asset_id,
            version=version,
            auth_token=token,
        )
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(asset.file_path.read_text(encoding="utf-8"), encoding="utf-8")
    except Exception as e:
        if json_out:
            console.print_json(json.dumps({"ok": False, "error": str(e)}))
        else:
            console.print(f"[red]Fetch failed:[/red] {escape(str(e))}")
        raise typer.Exit(code=1) from e

    payload = {"ok": True, "asset": asset.metadata, "out_path": str(out)}
    if json_out:
        console.print_json(json.dumps(payload))
        return
    console.print("[green]Fetch succeeded[/green]")
    console.print(f"[bold]Asset:[/bold] {escape(str(asset.asset_id))}@{escape(str(asset.version))}")
    console.print(f"[bold]Written:[/bold] {escape(str(out))}")


@app.command("run-library", help="Fetch and run a shared library orchestration.")
def run_library_cmd(
    asset_id: str = typer.Argument(..., help="Shared library asset identifier."),
    version: str | None = typer.Option(
        None, "--version", "-V", help="Specific asset version. Defaults to latest."
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
    auth_token: str | None = typer.Option(
        None,
        "--auth-token",
        help="Shared library auth token (or set CIRCUITRY_LIBRARY_TOKEN).",
    ),
    service_profile: str | None = typer.Option(
        None,
        "--service-profile",
        help="Apply runtime overrides from runtime.library.service_profiles.<name>.",
    ),
    state: Path | None = typer.Option(
        None, "--state", "-s", help="Optional input state JSON."
    ),
    out: Path | None = typer.Option(
        None, "--out", "-o", help="Write resulting state JSON to this path.",
        readable=False,
    ),
    pretty: bool = typer.Option(
        False, "--pretty", help="Pretty-print JSON when writing/printing."
    ),
    print_state: bool = typer.Option(
        False, "--print", help="Print resulting state JSON to stdout."
    ),
    dry_run: bool = typer.Option(
        False, "--dry-run",
        help=(
            "Go through the document without asking a model or running a tool. Saves nothing "
            "but to an --out that is named with it, and is never the last run."
        ),
    ),
    json_out: bool = typer.Option(
        False, "--json", help="Machine-readable output only (minimal logs)."
    ),
    quiet: bool = typer.Option(
        False,
        "--quiet",
        help=(
            "Suppress non-essential output. With --out and without --json, a run "
            "that succeeds prints nothing."
        ),
    ),
    verbose: bool = typer.Option(
        False, "--verbose", "-v",
        help="Show detailed progress; with --tail or --json, and into a pipe, on stderr.",
    ),
    live_state: Path | None = typer.Option(
        None, "--live-state",
        readable=False,
        help="Mirror state atomically to this file while the run goes (at most every "
        "0.5 s, and once more when it ends). For live monitoring.",
    ),
    events: Path | None = typer.Option(
        None, "--events",
        readable=False,
        help="Write a JSONL stream of effect starts and ends to this file as the run "
        "goes (created or truncated up front). Shows what --live-state cannot: a "
        "running tree branch, use child, or chain leaf.",
    ),
    env_vars: list[str] | None = typer.Option(
        None, "-e",
        help="Inline state variable (KEY=VALUE). Repeatable.",
    ),
    tail: bool = typer.Option(
        False, "--tail",
        help="Print only the final effect's value as plain text. Ideal for piping.",
    ),
    skip_preflight: bool = typer.Option(
        False, "--skip-preflight",
        help="Bypass dependency preflight; run even if check()s reported missing deps.",
    ),
    answers: Path | None = typer.Option(
        None, "--answers",
        metavar="FILE",
        help=(
            "Answers to the questions of 'ask' steps, as YAML or JSON: the path of a "
            "step and its answer (prime.approve: publish). A list has one answer for "
            "each time that the question is asked."
        ),
    ),
    no_ask: bool = typer.Option(
        False, "--no-ask",
        help=(
            "Ask nobody: the questions of 'ask' steps take their defaults. The run "
            "doesn't start if one has neither a default nor an answer in --answers."
        ),
    ),
    allow_capabilities: str | None = typer.Option(
        None, "--allow-capabilities",
        help=(
            "Comma-separated capabilities "
            "(shell,python_eval,fs-write,fs-read,network,env,ask) to "
            "approve for this run without prompting — a scripted/CI escape hatch. "
            "Not persisted; see `cof trust` to approve a document permanently."
        ),
    ),
    profile: str | None = typer.Option(
        None, "--profile",
        help=(
            "Named profile to apply (profiles/<name>.yml, orchestration-scoped "
            "wins over project-level). Precedence: CLI > profile > orchestration > config."
        ),
    ),
    adapter: str | None = typer.Option(
        None, "--adapter",
        help="Adapter to use for this run. Beats CIRCUITRY_ADAPTER and the orchestration.",
    ),
    model: str | None = typer.Option(
        None, "--model",
        help="Model to use for this run. Beats CIRCUITRY_MODEL and the orchestration.",
    ),
    explain_routing: bool = typer.Option(
        False, "--explain-routing",
        help=(
            "Print each prompt effect's complexity score, band, and model "
            "choice as it dispatches. Needs runtime.complexity.scoring.enabled; "
            "prints nothing if scoring is off. Suppressed by --quiet/--json; "
            "with --tail, on stderr."
        ),
    ),
    scoring: bool | None = typer.Option(
        None, "--scoring/--no-scoring",
        help=(
            "Force runtime.complexity.scoring on/off for this run. Beats "
            "--profile and the orchestration/config; omit to leave it resolved "
            "as configured."
        ),
    ),
    routing: bool | None = typer.Option(
        None, "--routing/--no-routing",
        help=(
            "Force runtime.complexity.routing on/off for this run. Beats "
            "--profile and the orchestration/config; --no-routing also drops "
            "any profile per-effect routing pin, since routing is off for the "
            "whole run either way. Requires scoring (from this flag or "
            "config) when turned on."
        ),
    ),
    decompose: bool | None = typer.Option(
        None, "--decompose/--no-decompose",
        help=(
            "Force runtime.complexity.decomposition on/off for this run. "
            "Beats --profile and the orchestration/config. Requires scoring "
            "(from this flag or config) when turned on."
        ),
    ),
    split: bool | None = typer.Option(
        None, "--split/--no-split",
        help=(
            "Force runtime.complexity.splitting on/off for this run. Beats "
            "--profile and the orchestration/config. Needs no scoring: an "
            "effect's split.budget_tokens still splits even with this "
            "off, and --no-split does not stop it either — only an effect's "
            "split.enabled: false opts it out."
        ),
    ),
    max_time: str | None = typer.Option(
        None, "--max-time",
        help=(
            "Stop the run once it has worked this long, as 90s, 30m or 1h30m. "
            "The smallest of this, the document's and the config's "
            "runtime.limits counts; so for --max-tokens and --max-cost."
        ),
    ),
    max_tokens: int | None = typer.Option(
        None, "--max-tokens",
        help="Stop the run once its models have used this many tokens, sent and received.",
    ),
    max_cost: float | None = typer.Option(
        None, "--max-cost",
        help="Stop the run once it has cost this many US dollars, as far as its steps report a cost.",
    ),
):
    configure_cli_logging(verbose=verbose)
    silent_success = quiet and not json_out

    # Auto-pipe detection (before mutual exclusivity check so --tail wins in
    # pipes) — exactly as `cof run` does, so `run-library ... --tail | cat`
    # works the same way `run ... --tail | cat` does (#265 part 2).
    if not sys.stdout.isatty() and not tail:
        json_out = True
        quiet = True

    if tail and (print_state or json_out):
        console.print("[red]Error:[/red] --tail is mutually exclusive with --print and --json.")
        raise typer.Exit(code=1)
    given_answers = _read_answers_file(answers)

    cfg = resolve_config(explicit_path=config)
    token = auth_token or os.getenv("CIRCUITRY_LIBRARY_TOKEN")

    try:
        svc_profile = resolve_service_profile(cfg=cfg, profile_name=service_profile)
        effective_cfg = apply_service_profile(cfg=cfg, profile=svc_profile)
        asset = fetch_shared_orchestration(
            cfg=effective_cfg,
            asset_id=asset_id,
            version=version,
            auth_token=token,
        )
        if svc_profile is not None:
            asset.metadata["service_profile"] = svc_profile.name
    except Exception as e:
        _print_run_warnings(cfg.resolution_warnings())
        if json_out:
            console.print_json(json.dumps({"ok": False, "error": str(e)}))
        else:
            console.print(f"[red]Shared library retrieval failed:[/red] {escape(str(e))}")
        raise typer.Exit(code=1) from e

    def show_header() -> None:
        _print_header("Circuitry · Run Library")
        console.print(f"[bold]Asset:[/bold] {escape(str(asset.asset_id))}@{escape(str(asset.version))}")
        console.print(f"[bold]Source:[/bold] {escape(str(asset.source))}")
        console.print(f"[bold]Resolved path:[/bold] {escape(str(asset.file_path))}")
        console.print(f"[bold]Config:[/bold] {escape(str(describe_config_sources(cfg.sources)))}")
        console.print(
            f"[bold]Service profile:[/bold] {escape(str(service_profile or '—'))}"
        )
        console.print(f"[bold]State (in):[/bold] {escape(str(state or '—'))}")
        console.print(f"[bold]State (out):[/bold] {escape(str(out or '—'))}")
        if live_state:
            console.print(f"[bold]Live state:[/bold] {escape(str(live_state))}")
        if events:
            console.print(f"[bold]Events:[/bold] {escape(str(events))}")
        if adapter:
            console.print(f"[bold]Adapter (override):[/bold] {escape(str(adapter))}")
        if model:
            console.print(f"[bold]Model (override):[/bold] {escape(str(model))}")
        for label, value in (
            ("Scoring", scoring), ("Routing", routing), ("Decomposition", decompose),
            ("Splitting", split),
        ):
            if value is not None:
                console.print(f"[bold]{label} (override):[/bold] {'on' if value else 'off'}")
        console.print(f"[bold]Dry run:[/bold] {dry_run}")

    # As in `run_cmd`: `--tail` into a pipe prints the value and nothing else.
    header_waits = tail and not quiet and not sys.stdout.isatty()
    if not (quiet or json_out or header_waits):
        show_header()

    # Build initial state from --state file + -e overrides
    initial_state: dict[str, Any] | None = None
    inline = _parse_env_vars(env_vars)
    if inline:
        _restore_raw_text_for_string_inputs(inline, _raw_env_var_text(env_vars), asset.file_path)
        if state:
            try:
                initial_state = _read_state_file(state)
            except FileNotFoundError as exc:
                if header_waits:
                    show_header()
                _print_missing_state_file_error(exc, json_out=json_out)
                raise typer.Exit(code=1) from exc
            initial_state = apply_inline_overrides(initial_state, inline)
        else:
            initial_state = inline

    progress_console = err_console if tail and explain_routing else console
    effect_start_observer = (
        make_explain_routing_observer(progress_console.print)
        if explain_routing and not (quiet or json_out)
        else None
    )
    report_observer = (
        _make_report_console_observer(console.print)
        if not (quiet or json_out or tail or not sys.stdout.isatty())
        else None
    )

    show_status = not (quiet or json_out or verbose)
    status_holder: dict[str, Any] = {}
    says_at_once = _SaysAtOnce(status_holder)

    req = RunRequest(
        orchestration_path=asset.file_path,
        state_path=state if initial_state is None else None,
        initial_state=initial_state,
        out_path=out,
        dry_run=dry_run,
        validate_only=False,
        shared_library_metadata=asset.metadata,
        verbose=verbose,
        show_loop_progress=_show_loop_progress(verbose=verbose, quiet=quiet, json_out=json_out),
        config=effective_cfg,
        config_path=config,
        live_state_path=live_state,
        events_path=events,
        skip_preflight=skip_preflight,
        answers=given_answers,
        no_ask=no_ask,
        profile_name=profile,
        adapter_override=adapter,
        model_override=model,
        scoring_override=scoring,
        routing_override=routing,
        decompose_override=decompose,
        split_override=split,
        limits=_limit_options(max_time, max_tokens, max_cost),
        effect_start_observer=effect_start_observer,
        report_observer=report_observer,
        allow_capabilities=_parse_allow_capabilities(allow_capabilities),
        capability_prompt=(
            _status_pausing_prompt(
                _capability_prompt(quiet=quiet, json_out=json_out), status_holder
            )
            if show_status
            else _capability_prompt(quiet=quiet, json_out=json_out)
        ),
    )

    status_cm = progress_console.status("[cyan]Running…[/cyan]") if show_status else None
    arguments: dict[str, Any] = {
        "orchestration": str(asset.file_path),
        "cwd": _current_cwd_or_none(),
        "remote_library_source": True,
        "config": str(config) if config else None,
        "state": str(state) if state else None,
        "out": str(out) if out else None,
        "pretty": pretty,
        "print_state": print_state,
        "dry_run": dry_run,
        "json_out": json_out,
        "quiet": quiet,
        "verbose": verbose,
        "live_state": str(live_state) if live_state else None,
        "env_vars": redact_env_pairs(env_vars),
        "tail": tail,
        "skip_preflight": skip_preflight,
        "answers": str(answers.absolute()) if answers else None,
        "no_ask": no_ask,
        "profile": profile,
        "profile_from_state": None,
        "adapter": adapter,
        "model": model,
        "explain_routing": explain_routing,
        "decompose_out": None,
        "scoring": scoring,
        "routing": routing,
        "decompose": decompose,
        "split": split,
        "trust_document": False,
        # So `cof run --last` can reapply the same adapter/model/runtime/
        # plugin overrides this run used — otherwise a replayed run-library
        # run silently loses them (#265 part 2 follow-up).
        "service_profile": svc_profile.name if svc_profile is not None else None,
        **({"limits": req.limits} if req.limits else {}),
    }
    # SIGTERM for the duration of the run only (#338) — same resumable
    # cleanup path Ctrl-C/SIGINT already take, see `cli.interrupts`.
    with (
        console_on_stderr() if tail or json_out else nullcontext(),
        nullcontext() if status_cm is None else hidden_by_questions(status_cm),
        sigterm_as_interrupt(),
    ):
        if show_status:
            status_holder["status"] = status_cm
        result = run(replace(req, arguments=arguments, on_warning=says_at_once))
    says_at_once.print_the_rest(result.warnings)

    # Resolved --out path: the CLI flag if given, else the profile's `out:`
    # (precedence cli > profile > default), the same as `cof run` — a
    # `--profile` here used to silently skip writing the state file when it
    # set `out:` and `--out` wasn't also given (#265 part 2).
    resolved_out = result.out_path

    if resolved_out:
        _write_state_json(out=resolved_out, state=result.state, pretty=pretty)

    if not result.ok:
        if json_out:
            _print_json_result(
                ok=False,
                error=result.error,
                warnings=result.warnings,
                state_out=resolved_out,
            )
        else:
            if header_waits:
                show_header()
            console.print(
                _failure_heading(result)
            )
            console.print(f"[red]Error:[/red] {escape(str(result.error))}")
            if resolved_out:
                console.print(f"[bold]State written:[/bold] {escape(str(resolved_out))}")
            totals_line = _format_run_totals_line(
                result.state.get("runtime", {}).get("last_run", {}).get("totals"),
                result.effects_ran,
            )
            if totals_line:
                console.print(f"[bold]Totals:[/bold] {totals_line}")
        raise typer.Exit(code=_failure_exit_code(result))

    # Stash for --last, the same shape `cof run` writes — so `cof run --last`
    # can replay a run-library run too. The resolved asset file (not the
    # asset id) is what the stash reruns; a library asset is never a trusted
    # document (#265 part 2). `remote_library_source: True` carries the same
    # whole-document capability gate this run applied (via
    # `shared_library_metadata`) into the replay, which otherwise has no
    # metadata of its own to signal it — a run-library replay skipping the
    # gate was on `main` before #335 (#337).
    if not dry_run:
        _save_last_run(arguments)

    if tail:
        val = _find_last_effect_value(result.state)
        if val is not None:
            print_text(val if isinstance(val, str) else json.dumps(val))
    elif not (quiet or json_out):
        console.print("[green]Run succeeded[/green]")
        if out:
            console.print(f"[bold]State written:[/bold] {escape(str(out))}")
        if not print_state:
            print_run_result(console, result)
        totals_line = _format_run_totals_line(
            result.state.get("runtime", {}).get("last_run", {}).get("totals"),
            result.effects_ran,
        )
        if totals_line:
            console.print(f"[bold]Totals:[/bold] {totals_line}")

    if not tail and (print_state or (not out and json_out)):
        console.print_json(dumps_saved_state(result.state, pretty=pretty))
    elif json_out and not (tail or silent_success):
        _print_json_result(ok=True, error=None, warnings=result.warnings, state_out=out)


def _curation_category_names() -> str:
    """Real `category:` values in the bundled curation index, so the
    `--category` help text can't drift from them again (#265 part 5) — it
    used to name five categories that matched none of the real ones."""
    names = sorted({e["category"] for e in load_index() if e.get("category")})
    return ", ".join(names)


@app.command(
    "list",
    help=(
        "List available bundled orchestrations (compiled-in extensions with "
        "--extensions, an adapter's models with --models <adapter>)."
    ),
)
def list_cmd(
    category: str | None = typer.Option(
        None, "--category", "-C",
        help=f"Filter by category ({_curation_category_names()}).",
    ),
    json_out: bool = typer.Option(
        False, "--json", help="Output machine-readable JSON only."
    ),
    extensions: bool = typer.Option(
        False,
        "--extensions",
        "-x",
        help="List the adapters, the tools and the recorders, and whether the config allows each.",
    ),
    models: str | None = typer.Option(
        None,
        "--models",
        "-M",
        help="List the models an adapter offers (e.g. --models ollama). Same data the TUI's model picker uses.",
    ),
    source: str | None = typer.Option(
        None, "--source", "-S", help="Only list entries from this library source."
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
):
    if models is not None:
        _list_models(adapter_name=models, json_out=json_out, config_path=config)
        return

    if extensions:
        _list_extensions(json_out=json_out, config_path=config)
        return

    registry = _library_registry(config)
    if source is not None and registry.get_source(source) is None:
        known = ", ".join(registry.source_names)
        console.print(f"[red]Error:[/red] Unknown library source: {escape(str(source))}")
        console.print(f"[dim]Configured sources: {escape(str(known))}[/dim]")
        raise typer.Exit(code=1)

    show_source = registry.is_multi_source
    library_entries = registry.list_entries(source=source)
    if not json_out:
        # A remote source with an empty cache is *not* an error — it just has
        # nothing to show until `cof library refresh` runs.
        for message in registry.notices(source=source):
            _warn(message)
    if not library_entries:
        console.print("[yellow]No bundled orchestrations found.[/yellow]")
        raise typer.Exit(code=1)

    if category:
        library_entries = [e for e in library_entries if e.category == category]
        if not library_entries:
            console.print(f"[yellow]No orchestrations in category: {escape(str(category))}[/yellow]")
            raise typer.Exit(code=1)

    entries = [e.as_dict(include_source=show_source) for e in library_entries]

    if json_out:
        console.print_json(json.dumps(entries, ensure_ascii=False))
        return

    # Check backend availability from current config
    cfg = resolve_config()
    available_backends = _detect_backends(cfg)

    _print_header("Circuitry · Orchestrations")

    table = Table(show_header=True, header_style="bold cyan")
    table.add_column("Name", style="bold")
    table.add_column("Description")
    table.add_column("Category", style="dim")
    if show_source:
        table.add_column("Source", style="dim")
    table.add_column("Backends", justify="center")

    for entry in library_entries:
        backends = entry.metadata.get("backends", [])
        backend_parts = []
        for b in backends:
            if b in available_backends:
                backend_parts.append(f"[green]{escape(str(b))}[/green]")
            else:
                backend_parts.append(f"[red]{escape(str(b))}[/red]")
        backends_str = " ".join(backend_parts) if backend_parts else "—"

        row = [
            escape(str(entry.metadata.get("name", "?"))),
            escape(str(entry.metadata.get("description", ""))),
            escape(entry.category),
        ]
        if show_source:
            row.append(escape(str(entry.source)))
        row.append(backends_str)
        table.add_row(*row)

    console.print(table)
    console.print()
    console.print("[dim]Run with:[/dim] cof run <name> [dim](e.g.[/dim] cof run hello -e name=World[dim])[/dim]")
    console.print("[dim]Backends: [green]available[/green] [red]not detected[/red][/dim]")


def _list_models(
    *, adapter_name: str, json_out: bool, config_path: Path | None
) -> None:
    """Render the models one adapter offers — CLI parity with the TUI picker.

    Adapters answer optionally (see ``circuitry.adapters.models``): an
    adapter that cannot enumerate, or a backend that is not running,
    reports nothing rather than failing. Only an unknown adapter name is
    an error — that one is a typo, not a missing daemon.
    """
    from ..adapters.factory import ADAPTER_REGISTRY, alias_names
    from ..adapters.models import list_adapter_models

    name = (adapter_name or "").strip().lower()
    cfg = resolve_config(explicit_path=config_path)
    known_names = {*ADAPTER_REGISTRY, *alias_names(cfg.runtime)}
    if name not in known_names:
        known = ", ".join(sorted(known_names))
        if json_out:
            console.print_json(
                json.dumps({"adapter": name, "error": "unknown adapter", "models": []})
            )
        else:
            console.print(f"[red]Error:[/red] Unknown adapter: {escape(str(adapter_name))}")
            console.print(f"[dim]Known adapters: {escape(str(known))}[/dim]")
        raise typer.Exit(code=1)

    names = list_adapter_models(adapter_name=name, runtime=cfg.runtime or {})

    if json_out:
        console.print_json(
            json.dumps({"adapter": name, "models": names}, ensure_ascii=False)
        )
        return

    if not names:
        console.print(f"[yellow]No models reported by {escape(str(name))}.[/yellow]")
        console.print(
            "[dim]The adapter may not enumerate models, or its backend may not "
            "be reachable — run `cof doctor`. Any model string still works with "
            "`cof run --model <name>`.[/dim]"
        )
        return

    _print_header(f"Circuitry · Models · {name}")
    table = Table(show_header=True, header_style="bold cyan")
    table.add_column("Model", style="bold")
    for model_name in names:
        table.add_row(escape(str(model_name)))
    console.print(table)
    console.print()
    console.print(f"[dim]Run with:[/dim] cof run <name> --adapter {escape(str(name))} --model <model>")


def _list_extensions(*, json_out: bool, config_path: Path | None) -> None:
    """Render the adapters, the tools and the recorders that come with Circuitry, with
    allowlist status."""
    from ..adapters.factory import ADAPTER_REGISTRY
    from ..plugins.factory import PLUGIN_REGISTRY
    from ..plugins.tool_page import tool_json
    from ..plugins.tool_params import params_of
    from ..recorders.address import as_name
    from ..recorders.kinds import KINDS, is_enabled, kind_of_module
    from ..recorders.page import recorder_json

    cfg = resolve_config(explicit_path=config_path)

    adapters_compiled = sorted(ADAPTER_REGISTRY.keys())
    tools_compiled = sorted(PLUGIN_REGISTRY.keys())
    # What the old list names, for programs that read it there.
    runtime_compiled = sorted(set(cfg.plugins or []))

    def status(name: str, allowed: list[str] | None) -> str:
        if allowed is None:
            return "compiled-in (default-open)"
        return "enabled" if name in allowed else "disabled (not in allowlist)"

    def status_of_recorder(name: str) -> str:
        return status(name, None if cfg.enabled_plugins is None else [name] * is_enabled(name, cfg.enabled_plugins))

    if json_out:
        payload = {
            "adapters": [
                {"name": n, "status": status(n, cfg.enabled_adapters)}
                for n in adapters_compiled
            ],
            "tool_plugins": [
                {"name": n, "status": status(n, cfg.enabled_tools), **tool_json(params_of(n))}
                for n in tools_compiled
            ],
            "recorders": [
                {"name": n, "status": status_of_recorder(n), **recorder_json(kind)}
                for n, kind in KINDS.items()
            ],
            "runtime_plugins": [
                {"name": as_name(n), "status": status_of_recorder(n)}
                for n in runtime_compiled
            ],
            "environment": cfg.environment,
        }
        console.print_json(json.dumps(payload, ensure_ascii=False))
        return

    _print_header("Circuitry · Extensions")

    def render_section(title: str, names: dict[str, str]) -> None:
        table = Table(title=title, show_header=True, header_style="bold cyan")
        table.add_column("Name", style="bold")
        table.add_column("Status")
        if not names:
            table.add_row("[dim](none registered)[/dim]", "[dim]—[/dim]")
        else:
            for n, s in names.items():
                style = (
                    "green" if s == "enabled" or s == "compiled-in (default-open)"
                    else "red"
                )
                table.add_row(escape(str(n)), f"[{style}]{s}[/{style}]")
        console.print(table)
        console.print()

    render_section("Adapters", {n: status(n, cfg.enabled_adapters) for n in adapters_compiled})
    render_section("Tools", {n: status(n, cfg.enabled_tools) for n in tools_compiled})
    # Also those of one's own that the config names.
    own = [n for n in runtime_compiled if kind_of_module(n) is None]
    render_section("Recorders", {as_name(n): status_of_recorder(n) for n in (*KINDS, *own)})
    console.print(f"[dim]Environment: {escape(str(cfg.environment))}[/dim]")


#: What comes before the name of a tool, or of a recorder, in `cof info`.
_TOOL_PREFIX = "tool:"
_RECORDER_PREFIX = "recorder:"


def _is_tool(name: str) -> bool:
    from ..plugins.factory import PLUGIN_REGISTRY

    return name in PLUGIN_REGISTRY


def _print_tool(name: str, *, json_out: bool) -> None:
    """The page of one tool: what it needs, its parameters, and an example."""
    from rich.markdown import Markdown

    from ..core.document_check import only_close_name
    from ..plugins.factory import PLUGIN_REGISTRY
    from ..plugins.tool_page import adding, tool_json, tool_markdown
    from ..plugins.tool_params import params_of

    tool = name.strip().lower()
    if tool not in PLUGIN_REGISTRY:
        meant = only_close_name(tool, PLUGIN_REGISTRY)
        hint = f" Did you mean {meant!r}?" if meant is not None else ""
        console.print(f"[red]Error:[/red] {escape(f'No tool is called {tool!r}.{hint}')}")
        console.print("[dim]Run [bold]cof list --extensions[/bold] to see the tools.[/dim]")
        raise typer.Exit(code=1)
    table = params_of(tool)
    if json_out:
        console.print_json(json.dumps({"name": tool, **tool_json(table)}, ensure_ascii=False))
        return
    console.print(Markdown(tool_markdown(tool, table)))
    for line in adding(table):
        # (In the page, a long command would be broken into lines.)
        console.print(line, markup=False, highlight=False)


def _print_recorder(name: str, *, json_out: bool) -> None:
    """The page of one kind of recorder: what it needs, its settings, and an example."""
    from rich.markdown import Markdown

    from ..core.document_check import only_close_name
    from ..recorders.kinds import KINDS, kind_called
    from ..recorders.page import adding, recorder_json, recorder_markdown

    kind = kind_called(name)
    if kind is None:
        meant = only_close_name(name, KINDS)
        hint = f" Did you mean {meant!r}?" if meant is not None else ""
        console.print(f"[red]Error:[/red] {escape(f'No recorder is called {name.strip()!r}.{hint}')}")
        console.print("[dim]Run [bold]cof list --extensions[/bold] to see the recorders.[/dim]")
        raise typer.Exit(code=1)
    if json_out:
        console.print_json(json.dumps({"name": kind.name, **recorder_json(kind)}, ensure_ascii=False))
        return
    console.print(Markdown(recorder_markdown(kind)))
    how = adding(kind)
    if how is not None:
        # (In the page, a long command would be broken into lines.)
        console.print(how, markup=False, highlight=False, soft_wrap=True)


def _detect_backends(cfg: CircuitryConfig) -> set[str]:
    """Best-effort detection of which backends are actually reachable."""
    from .detect import LLM_BACKENDS, detect_all

    ollama_url = cfg.runtime.get("adapters", {}).get("ollama", {}).get("base_url", "http://localhost:11434")
    comfyui_url = cfg.runtime.get("plugins", {}).get("comfyui", {}).get("base_url", "http://localhost:8188")

    llamacpp_url = cfg.runtime.get("adapters", {}).get("llamacpp", {}).get("base_url") or ""

    result = detect_all(
        ollama_url=ollama_url, comfyui_url=comfyui_url, llamacpp_url=llamacpp_url
    )
    available = result.available_names

    # Map specific LLM backends to the generic 'llm' tag used in index.yml
    if available & LLM_BACKENDS:
        available.add("llm")

    return available


def _complexity_field(value: Any, source: str) -> dict[str, Any]:
    return {"value": value, "source": source}


def _complexity_info_dict(
    complexity: ComplexitySettings, sources: dict[str, str]
) -> dict[str, Any]:
    """Machine-readable resolved complexity block, each value annotated with
    the layer (config/orchestration/profile/cli/default) that supplied it —
    see `cli.effective_settings.resolve_effective_settings`."""
    bands = [
        {**band.as_dict(), "catch_all": band.is_catch_all}
        for band in complexity.routing.bands
    ]
    return {
        "scoring": {
            "enabled": _complexity_field(
                complexity.scoring.enabled,
                sources.get("complexity.scoring", "default"),
            ),
        },
        "routing": {
            "enabled": _complexity_field(
                complexity.routing.enabled,
                sources.get("complexity.routing", "default"),
            ),
            "bands": _complexity_field(
                bands, sources.get("complexity.routing.bands", "default")
            ),
        },
        "decomposition": {
            "enabled": _complexity_field(
                complexity.decomposition.enabled,
                sources.get("complexity.decomposition", "default"),
            ),
            "threshold": _complexity_field(
                complexity.decomposition.threshold,
                sources.get("complexity.decomposition.threshold", "default"),
            ),
            "max_depth": _complexity_field(
                complexity.decomposition.max_depth,
                sources.get("complexity.decomposition.max_depth", "default"),
            ),
            "on_failure": _complexity_field(
                complexity.decomposition.on_failure,
                sources.get("complexity.decomposition.on_failure", "default"),
            ),
        },
        "splitting": {
            "enabled": _complexity_field(
                complexity.splitting.enabled,
                sources.get("complexity.splitting", "default"),
            ),
            "max_input_tokens": _complexity_field(
                complexity.splitting.max_input_tokens,
                sources.get("complexity.splitting.max_input_tokens", "default"),
            ),
            "models": _complexity_field(
                dict(complexity.splitting.models),
                sources.get("complexity.splitting.models", "default"),
            ),
            "max_parts": _complexity_field(
                complexity.splitting.max_parts,
                sources.get("complexity.splitting.max_parts", "default"),
            ),
            "max_depth": _complexity_field(
                complexity.splitting.max_depth,
                sources.get("complexity.splitting.max_depth", "default"),
            ),
            "on_failure": _complexity_field(
                complexity.splitting.on_failure,
                sources.get("complexity.splitting.on_failure", "default"),
            ),
        },
    }


def _render_complexity_info(
    complexity: ComplexitySettings, sources: dict[str, str]
) -> None:
    """Human-readable counterpart to `_complexity_info_dict` — the three
    switches, the routing band table (ordered, catch-all marked), and the
    decomposition scalars, each with its winning source."""
    console.print()
    switch_table = Table(title="Complexity", show_header=True, header_style="bold cyan")
    switch_table.add_column("Switch", style="bold")
    switch_table.add_column("State", justify="center")
    switch_table.add_column("Source")
    for label, key, enabled in (
        ("Scoring", "complexity.scoring", complexity.scoring.enabled),
        ("Routing", "complexity.routing", complexity.routing.enabled),
        ("Decomposition", "complexity.decomposition", complexity.decomposition.enabled),
        ("Splitting", "complexity.splitting", complexity.splitting.enabled),
    ):
        state = "[green]on[/green]" if enabled else "[dim]off[/dim]"
        switch_table.add_row(label, state, escape(sources.get(key, "default")))
    console.print(switch_table)

    if complexity.routing.bands:
        console.print()
        bands_source = sources.get("complexity.routing.bands", "default")
        band_table = Table(
            title=f"Routing bands (source: {escape(bands_source)})",
            show_header=True,
            header_style="bold cyan",
        )
        band_table.add_column("#", justify="right")
        band_table.add_column("Name")
        band_table.add_column("Max", justify="right")
        band_table.add_column("Model")
        for index, band in enumerate(complexity.routing.bands, start=1):
            upper = "[bold]— (catch-all)[/bold]" if band.is_catch_all else f"{band.max:g}"
            band_table.add_row(
                str(index), escape(str(band.name or "—")), upper, escape(str(band.model))
            )
        console.print(band_table)

    console.print()
    decomp_table = Table(title="Decomposition", show_header=True, header_style="bold cyan")
    decomp_table.add_column("Setting", style="bold")
    decomp_table.add_column("Value")
    decomp_table.add_column("Source")
    for label, key, value in (
        (
            "Threshold",
            "complexity.decomposition.threshold",
            f"{complexity.decomposition.threshold:g}",
        ),
        (
            "Max depth",
            "complexity.decomposition.max_depth",
            str(complexity.decomposition.max_depth),
        ),
        (
            "On failure",
            "complexity.decomposition.on_failure",
            complexity.decomposition.on_failure,
        ),
    ):
        decomp_table.add_row(label, escape(value), escape(sources.get(key, "default")))
    console.print(decomp_table)

    console.print()
    split_table = Table(title="Splitting", show_header=True, header_style="bold cyan")
    split_table.add_column("Setting", style="bold")
    split_table.add_column("Value")
    split_table.add_column("Source")
    for label, key, value in (
        (
            "Max input tokens",
            "complexity.splitting.max_input_tokens",
            str(complexity.splitting.max_input_tokens)
            if complexity.splitting.max_input_tokens is not None
            else "—",
        ),
        (
            "Models",
            "complexity.splitting.models",
            ", ".join(f"{k}={v}" for k, v in complexity.splitting.models.items()) or "—",
        ),
        (
            "Max parts",
            "complexity.splitting.max_parts",
            str(complexity.splitting.max_parts),
        ),
        (
            "Max depth",
            "complexity.splitting.max_depth",
            str(complexity.splitting.max_depth),
        ),
        (
            "Max concurrency",
            "complexity.splitting.max_concurrency",
            str(complexity.splitting.max_concurrency)
            if complexity.splitting.max_concurrency is not None
            else "—",
        ),
        (
            "On failure",
            "complexity.splitting.on_failure",
            complexity.splitting.on_failure,
        ),
    ):
        split_table.add_row(label, escape(value), escape(sources.get(key, "default")))
    console.print(split_table)


@app.command("info", help="Show details for a bundled orchestration, for a tool, or for a recorder.")
def info_cmd(
    name: str = typer.Argument(
        ...,
        help=(
            "Name of the orchestration. tool:<name> is for a tool, and recorder:<kind> for "
            "what writes a run down: what it needs, its settings, and an example."
        ),
    ),
    json_out: bool = typer.Option(False, "--json", help="Output machine-readable JSON only."),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
    profile: str | None = typer.Option(
        None, "--profile",
        help=(
            "Named profile to layer in when resolving the complexity block, "
            "as `cof run --profile` would (see `cof run --help`)."
        ),
    ),
    scoring: bool | None = typer.Option(
        None, "--scoring/--no-scoring",
        help="Preview runtime.complexity.scoring forced on/off, as `cof run --scoring` would resolve it.",
    ),
    routing: bool | None = typer.Option(
        None, "--routing/--no-routing",
        help="Preview runtime.complexity.routing forced on/off, as `cof run --routing` would resolve it.",
    ),
    decompose: bool | None = typer.Option(
        None, "--decompose/--no-decompose",
        help="Preview runtime.complexity.decomposition forced on/off, as `cof run --decompose` would resolve it.",
    ),
    split: bool | None = typer.Option(
        None, "--split/--no-split",
        help="Preview runtime.complexity.splitting forced on/off, as `cof run --split` would resolve it.",
    ),
):
    registry = _library_registry(config)
    found = _lookup_entry(registry, name)
    if found is None and name.startswith(_TOOL_PREFIX):
        # After the library: a source of the user's can be called `tool`.
        _print_tool(name.removeprefix(_TOOL_PREFIX), json_out=json_out)
        return
    if found is None and name.startswith(_RECORDER_PREFIX):
        _print_recorder(name.removeprefix(_RECORDER_PREFIX), json_out=json_out)
        return
    if found is None:
        console.print(f"[red]Error:[/red] Orchestration not found: {escape(str(name))}")
        _print_source_notices(registry)
        if _is_tool(name):
            console.print(
                f"[dim]There is a tool of this name: run [bold]cof info {_TOOL_PREFIX}{name}[/bold].[/dim]"
            )
        console.print("[dim]Run [bold]cof list[/bold] to see available orchestrations.[/dim]")
        raise typer.Exit(code=1)

    show_source = registry.is_multi_source
    entry = found.as_dict(include_source=show_source)

    bundled_path = found.path
    orch: dict[str, Any] = {}
    if bundled_path and bundled_path.exists():
        orch = load_orchestration_file(bundled_path)

    cfg = resolve_config(explicit_path=config)
    try:
        profile_settings: ProfileSettings | None = None
        if profile:
            document = bundled_path or Path.cwd()
            profile_settings = load_profile(
                name=profile,
                orchestration_path=document,
                orch=orch,
                came_in=cached_library_root(document, runtime=cfg.runtime),
                runtime=cfg.runtime,
            )
        effective = resolve_effective_settings(
            cfg=cfg,
            orch=orch,
            cli_scoring=scoring,
            cli_routing=routing,
            cli_decompose=decompose,
            cli_split=split,
            profile=profile_settings,
        )
    except (ProfileError, ValueError) as exc:
        console.print(f"[red]Error:[/red] {escape(str(exc))}")
        raise typer.Exit(code=1) from exc

    if json_out:
        entry["complexity"] = _complexity_info_dict(effective.complexity, effective.sources)
        console.print_json(json.dumps(entry, ensure_ascii=False))
        return

    _print_header(f"Circuitry · {entry['name']}")

    # Whoever wrote the entry wrote these, and as text.
    console.print(f"[bold]Description:[/bold] {escape(str(entry.get('description', '—')))}")
    console.print(f"[bold]Category:[/bold] {escape(str(entry.get('category', '—')))}")
    console.print(f"[bold]File:[/bold] {escape(str(entry.get('file', '—')))}")
    if show_source:
        console.print(f"[bold]Source:[/bold] {escape(str(found.source))}")
    console.print(f"[bold]Backends:[/bold] {escape(', '.join(entry.get('backends', [])))}")

    inputs = entry.get("inputs", [])
    if inputs:
        console.print()
        input_table = Table(title="Inputs", show_header=True, header_style="bold cyan")
        input_table.add_column("Name", style="bold")
        input_table.add_column("Required", justify="center")
        input_table.add_column("Description")
        for inp in inputs:
            req = "[green]yes[/green]" if inp.get("required") else "[dim]no[/dim]"
            input_table.add_row(
                escape(str(inp.get("name", "?"))), req, escape(str(inp.get("description", "")))
            )
        console.print(input_table)

    example = entry.get("example")
    if example:
        console.print()
        console.print("[bold]Example:[/bold]")
        console.print(f"  [cyan]{escape(str(example))}[/cyan]")

    _render_complexity_info(effective.complexity, effective.sources)

    # Show the actual orchestration YAML source
    if bundled_path and bundled_path.exists():
        console.print()
        source = bundled_path.read_text(encoding="utf-8").strip()
        # Truncate long sources
        lines = source.splitlines()
        if len(lines) > 30:
            preview = "\n".join(lines[:30]) + f"\n# ... ({len(lines) - 30} more lines)"
        else:
            preview = source
        from rich.syntax import Syntax
        console.print(Syntax(preview, "yaml", theme="monokai", line_numbers=False))


@app.command("eject", help="Copy a bundled orchestration to the current directory for editing.")
def eject_cmd(
    name: str = typer.Argument(..., help="Name of the orchestration to eject."),
    out: Path | None = typer.Option(
        None, "--out", "-o", readable=False, help="Output path. Defaults to ./<name>.yml, in the category's folder "
        "for one that ships with Circuitry."
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
):
    registry = _library_registry(config)
    found = _lookup_entry(registry, name)
    if found is None:
        console.print(f"[red]Error:[/red] Orchestration not found: {escape(str(name))}")
        console.print("[dim]Run [bold]cof list[/bold] to see available orchestrations.[/dim]")
        raise typer.Exit(code=1)

    entry = found.metadata
    bundled_path = found.path
    if bundled_path is None or not bundled_path.exists():
        console.print(f"[red]Error:[/red] Bundled file not found for: {escape(str(name))}")
        raise typer.Exit(code=1)

    dest = out or eject_destination(entry, bundled_path)
    if dest.exists() and not typer.confirm(
        without_controls(f"{dest} already exists. Overwrite?"), default=False
    ):
        raise typer.Exit(code=0)

    from .document_consent import is_bundled

    write_ejected(bundled_path.read_text(encoding="utf-8"), dest)
    console.print(f"[green]Ejected:[/green] {escape(str(dest))}")
    if not is_bundled(document_path(bundled_path)):
        console.print(
            "[yellow]Somebody else wrote it, and the copy counts as yours:[/yellow] "
            "read it before you run it."
        )
    console.print(
        "[dim]Edit freely — this is your local copy. Run with: "
        f"cof run {escape(shlex.quote(str(dest)))}[/dim]"
    )


library_app = typer.Typer(
    add_completion=False,
    no_args_is_help=True,
    help="Manage library sources (`runtime.library.sources`).",
)
app.add_typer(library_app, name="library")


@library_app.command(
    "refresh",
    help="Fetch remote library sources into the local cache. This is the only "
    "command that touches the network for a library source.",
)
def library_refresh_cmd(
    source: str | None = typer.Argument(
        None, help="Source to refresh. Omit to refresh every configured source."
    ),
    json_out: bool = typer.Option(False, "--json", help="Output machine-readable JSON only."),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
):
    registry = _library_registry(config)
    if source is not None and registry.get_source(source) is None:
        known = ", ".join(registry.source_names)
        console.print(f"[red]Error:[/red] Unknown library source: {escape(str(source))}")
        console.print(f"[dim]Configured sources: {escape(str(known))}[/dim]")
        raise typer.Exit(code=1)

    if not json_out:
        _print_header("Circuitry · Library refresh")

    results: list[dict[str, Any]] = []
    failed = False
    for candidate in registry.sources:
        if source is not None and candidate.name != source:
            continue
        try:
            outcome = registry.refresh(source=candidate.name)[0]
        except LibraryFetchError as exc:
            failed = True
            results.append({"source": candidate.name, "status": "error", "error": str(exc)})
            if not json_out:
                console.print(f"[red]Error:[/red] {escape(str(exc))}")
            continue
        results.append(
            {
                "source": outcome.source,
                "status": outcome.status,
                "sha": outcome.sha,
                "detail": outcome.detail,
            }
        )
        if not json_out:
            colour = {"updated": "green", "unchanged": "cyan"}.get(outcome.status, "dim")
            console.print(f"[{colour}]{escape(str(outcome.summary()))}[/{colour}]")

    if json_out:
        console.print_json(json.dumps(results, ensure_ascii=False))
    raise typer.Exit(code=1 if failed else 0)


@app.command(
    "validate",
    help="Validate an orchestration file against the schema. (alias: check)",
)
def validate_cmd(
    orchestration: Path = typer.Argument(
        ..., exists=True, dir_okay=False, readable=True,
        help="Path to orchestration file.",
    ),
    json_out: bool = typer.Option(
        False, "--json", help="Output machine-readable JSON only."
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
    skip_preflight: bool = typer.Option(
        False, "--skip-preflight",
        help="Skip dependency-readiness checks; only verify structure / schema.",
    ),
    as_path: Path | None = typer.Option(
        None, "--as",
        metavar="PATH",
        help=(
            "Check the text of the file as if it stood in the document at this path, "
            "as `cof run --as` runs it."
        ),
    ),
):
    _do_validate(
        orchestration,
        json_out,
        config=config,
        skip_preflight=skip_preflight,
        as_path=as_path,
    )


@app.command("check", help="Validate an orchestration file against the schema. (alias of `validate`)")
def check_cmd(
    orchestration: Path = typer.Argument(
        ..., exists=True, dir_okay=False, readable=True,
        help="Path to orchestration file.",
    ),
    json_out: bool = typer.Option(
        False, "--json", help="Output machine-readable JSON only."
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON (or use CIRCUITRY_CONFIG)."
    ),
    skip_preflight: bool = typer.Option(
        False, "--skip-preflight",
        help="Skip dependency-readiness checks; only verify structure / schema.",
    ),
    as_path: Path | None = typer.Option(
        None, "--as",
        metavar="PATH",
        help=(
            "Check the text of the file as if it stood in the document at this path, "
            "as `cof run --as` runs it."
        ),
    ),
):
    _do_validate(
        orchestration,
        json_out,
        config=config,
        skip_preflight=skip_preflight,
        as_path=as_path,
    )


@app.command("inspect", help="Show orchestration metadata.")
def inspect_cmd(
    orchestration: Path = typer.Argument(
        ..., exists=True, dir_okay=False, readable=True,
        help="Path to orchestration file.",
    ),
):
    _print_header("Circuitry · Inspect")
    with console.status("[cyan]Inspecting…[/cyan]"):
        summary = inspect_orchestration(orchestration)

    table = Table(title="Orchestration Summary")
    table.add_column("Field")
    table.add_column("Value")
    for k, v in summary.items():
        shown = json.dumps(v, ensure_ascii=False) if isinstance(v, (dict, list)) else str(v)
        table.add_row(escape(str(k)), escape(shown))
    console.print(table)


@app.command(
    "gen",
    help=(
        "Generate an orchestration from a natural language prompt, single-shot. "
        "Runs one turn of `agents/wizard.yml` that drafts without asking, "
        "validates the draft and repairs it; a draft that still fails "
        "validation exits 1 and writes nothing. For a multi-turn, clarifying-"
        "questions build instead, see `cof wizard`."
    ),
)
def gen_cmd(
    name: str = typer.Argument(
        ..., help="Name for the generated orchestration (used as filename)."
    ),
    prompt: str = typer.Argument(
        ..., help="Natural language description of the orchestration to generate."
    ),
    out: Path | None = typer.Option(
        None, "--out", "-o",
        readable=False,
        help="Write the generated orchestration here (default: ./<name>.<ext>).",
    ),
    live_state: Path | None = typer.Option(
        None, "--live-state",
        readable=False,
        help="Mirror the generation run's state JSON to this file while it goes. "
        "For live monitoring — not the generated orchestration.",
    ),
    config: Path | None = typer.Option(
        None, "--config", "-c", help="Path to config JSON."
    ),
    verbose: bool = typer.Option(False, "--verbose", "-v", help="Show detailed progress."),
    output_format: str = typer.Option(
        "yaml", "--format", "-f", help="Output format: yaml, json, or toon.",
    ),
    retries: int = typer.Option(
        3, "--retries", "-r", help="Max retry attempts per prompt on failure.",
    ),
):
    configure_cli_logging(verbose=verbose)

    _VALID_FORMATS = {"yaml", "json", "toon"}
    if output_format not in _VALID_FORMATS:
        console.print(
            f"[red]Error:[/red] Unsupported format: {escape(repr(output_format))}. "
            f"Supported: {', '.join(sorted(_VALID_FORMATS))}"
        )
        raise typer.Exit(code=1)

    cfg = resolve_config(explicit_path=config)

    # Inject retry config into runtime so PromptRuntime picks it up
    if retries > 1:
        cfg = replace(cfg, runtime={**cfg.runtime, "default_prompt_retries": retries})

    # One turn of the wizard with `always_draft` set: it drafts without
    # asking a question, validates the draft and repairs it (bounded), so the
    # document comes back with the validator's verdict on it.
    initial_state: dict[str, Any] = {"goal": prompt, "always_draft": True}

    # Determine orchestration output path from --out, or name + format
    _ext = {"yaml": ".yml", "json": ".json", "toon": ".toon"}
    orch_out = out if out is not None else Path(f"{name}{_ext.get(output_format, '.yml')}")

    req = RunRequest(
        orchestration_path=wizard_path(),
        state_path=None,
        initial_state=initial_state,
        out_path=None,
        dry_run=False,
        validate_only=False,
        verbose=verbose,
        config=cfg,
        live_state_path=live_state,
    )

    if live_state:
        console.print(f"[bold]Live state:[/bold] {escape(str(live_state))}")

    if not verbose:
        with console.status("[cyan]Generating orchestration…[/cyan]"):
            result = run(req)
    else:
        result = run(req)

    _print_run_warnings(result.warnings)

    if not result.ok:
        console.print(f"[red]Generation failed:[/red] {escape(str(result.error))}")
        raise typer.Exit(code=1)

    turn = Turn.from_state(result.state)
    if turn.yaml is None:
        console.print("[red]Error:[/red] The wizard returned no draft. Nothing was written.")
        raise typer.Exit(code=1)
    if turn.valid is not True:
        console.print(
            "[red]Error:[/red] The wizard's draft did not validate; nothing was written:"
        )
        for err in turn.errors:
            console.print(f"  - {escape(err)}")
        for warn in turn.warnings:
            console.print(f"[yellow]Warning:[/yellow] {escape(warn)}")
        raise typer.Exit(code=1)

    # YAML is the draft text exactly as the wizard returned it, its comments
    # kept, as `cof wizard --out` writes it; json and toon convert it.
    if output_format == "yaml":
        output_text = turn.yaml if turn.yaml.endswith("\n") else turn.yaml + "\n"
    else:
        parsed = load_yaml(turn.yaml)
        output_text = serialize_orchestration(parsed, output_format).rstrip("\n") + "\n"

    # Check the generated document exactly as `cof check` would, before
    # writing it anywhere the user's own path might already exist. mkstemp
    # (not a predictable "<stem>.tmp<suffix>" name) avoids a symlink planted
    # at that path, and the suffix matches --format rather than --out, so the
    # temp file's own extension is always one `serialize_orchestration` wrote.
    orch_out.parent.mkdir(parents=True, exist_ok=True)
    tmp_fd, tmp_name = tempfile.mkstemp(
        dir=orch_out.parent, suffix=_ext.get(output_format, ".yml")
    )
    tmp_out = Path(tmp_name)
    try:
        with os.fdopen(tmp_fd, "w", encoding="utf-8") as fh:
            fh.write(output_text)
        report = validate(tmp_out, config=cfg, skip_preflight=False, trust_document=True)
        if not report["ok"]:
            console.print(
                "[red]Error:[/red] The generated orchestration failed `cof check`; nothing was written:"
            )
            for err in report["errors"]:
                console.print(f"  - {escape(str(err))}")
            for warn in report.get("warnings", []):
                console.print(f"[yellow]Warning:[/yellow] {escape(str(warn))}")
            raise typer.Exit(code=1)

        # The turn has most of them too, and may have one that no check can know:
        # that the model couldn't be asked for a repair.
        found = [str(warn) for warn in report.get("warnings", [])]
        for warn in [*found, *(warn for warn in turn.warnings if warn not in found)]:
            console.print(f"[yellow]Warning:[/yellow] {escape(warn)}")
        tmp_out.replace(orch_out)
    finally:
        tmp_out.unlink(missing_ok=True)
    console.print(
        f"[green]Generated:[/green] {escape(str(orch_out))} (checked: Valid)",
        soft_wrap=True,
    )
    # The wizard's message names the assumptions it drafted on.
    if turn.say:
        console.print(f"[bold]wizard[/bold]  {escape(turn.say)}", soft_wrap=True)


WIZARD_EPILOG = """
[bold]Examples:[/bold]
  cof wizard --goal "Summarize an article, then translate it"
  cof wizard --goal "..." --out my_orch.yml
  cof wizard --goal "..." --reply answers.txt      # scripted, no TTY needed
  cof wizard --goal "..." --name my_pipeline --library

[bold]Not `cof gen`:[/bold] `gen` runs one turn of `agents/wizard.yml` with
`always_draft` set — one prompt in, one validated document out, no questions.
`wizard` drives the same orchestration as a multi-turn conversation that asks
clarifying questions before drafting — with the same host code
(`circuitry.tui.wizard_host`) that the TUI's Chat view (`cof tui`, then `8`)
drives. Reach for `wizard` when you want the conversation.
"""


@app.command(
    "wizard",
    help="Build an orchestration by talking to the wizard, headlessly; unlike `cof gen`, it asks clarifying questions.",
    epilog=WIZARD_EPILOG,
)
def wizard_cmd(
    goal: str = typer.Option(
        ..., "--goal", "-g", help="One-line description of what the orchestration should do."
    ),
    name: str | None = typer.Option(
        None,
        "--name",
        "-n",
        help="Name for the result (used for the filename / library slug). "
        "Derived from --goal if omitted.",
    ),
    category: str = typer.Option(
        WIZARD_DEFAULT_CATEGORY,
        "--category",
        help=f"One of: {', '.join(WIZARD_CATEGORIES)}.",
    ),
    reply: Path | None = typer.Option(
        None,
        "--reply",
        "-r",
        exists=True,
        dir_okay=False,
        readable=True,
        help="File of scripted replies, one per line, used instead of stdin.",
    ),
    out: Path | None = typer.Option(
        None, "--out", "-o", help="Write the final YAML here (default: stdout).",
        readable=False,
    ),
    library: bool = typer.Option(
        False, "--library", help="Also save into the local library, indexed like a bundled entry."
    ),
    max_turns: int = typer.Option(10, "--max-turns", help="Stop after this many turns."),
    config: Path | None = typer.Option(None, "--config", "-c", help="Path to config JSON."),
    verbose: bool = typer.Option(False, "--verbose", "-v", help="Show orchestration execution logs."),
) -> None:
    configure_cli_logging(verbose=verbose)

    seed = Seed(
        name=name or " ".join(goal.split()[:6]),
        category=category.strip().lower() or WIZARD_DEFAULT_CATEGORY,
        goal=goal,
    )
    problems = seed.problems()
    if problems:
        for problem in problems:
            console.print(f"[red]Error:[/red] {escape(str(problem))}")
        raise typer.Exit(code=1)

    cfg = resolve_config(explicit_path=config)

    def _runner(state: dict[str, Any]) -> Turn:
        return run_turn(state, config=cfg, verbose=verbose)

    scripted = iter(reply.read_text(encoding="utf-8").splitlines()) if reply is not None else None

    def _next_reply() -> str | None:
        if scripted is not None:
            return next(scripted, None)
        line = sys.stdin.readline()
        return line.rstrip("\n") if line else None

    def _respond(turn: Turn, convo: Conversation) -> str | None:
        console.print(f"[bold]wizard[/bold]  {escape(turn.say)}", soft_wrap=True)
        if turn.yaml is not None:
            lines = len(convo.draft.splitlines())
            console.print(f"[dim]        (draft: {lines} lines)[/dim]")
            for warning in turn.warnings:
                console.print(f"[yellow]        warning: {escape(warning)}[/yellow]", soft_wrap=True)
        if convo.status is not None and not convo.status.ok and convo.status.errors:
            console.print(f"[yellow]        unresolved: {escape(convo.status.errors[0])}[/yellow]")
        if convo.done:
            console.print("[green]wizard is done.[/green]")
            return None
        next_reply = _next_reply()
        if next_reply is None:
            return None
        console.print(f"[bold]you[/bold]     {escape(next_reply)}")
        return next_reply

    from ..api import CircuitryExecutionError

    try:
        conversation = drive_conversation(seed, runner=_runner, respond=_respond, max_turns=max_turns)
    except CircuitryExecutionError as exc:
        console.print(f"[red]Error:[/red] {escape(str(exc))}")
        raise typer.Exit(code=1) from exc

    if not conversation.can_save:
        if not conversation.draft:
            console.print("[red]Error:[/red] No orchestration was produced.")
        else:
            errors = "; ".join(conversation.status.errors) if conversation.status else "not valid"
            console.print(f"[red]Error:[/red] The final draft did not pass validation — {escape(str(errors))}")
        raise typer.Exit(code=1)

    wrote = False
    if out is not None:
        try:
            path = save_to_file(conversation.draft, out)
        except InvalidDraft as exc:
            console.print(f"[red]Error:[/red] {escape(str(exc))}")
            raise typer.Exit(code=1) from exc
        console.print(f"[green]Wrote:[/green] {escape(str(path))} — check it with: cof check {escape(str(path))}")
        wrote = True

    if library:
        try:
            saved = save_to_library(conversation.draft, seed, library_dir=default_library_dir(cfg))
        except InvalidDraft as exc:
            console.print(f"[red]Error:[/red] {escape(str(exc))}")
            raise typer.Exit(code=1) from exc
        console.print(f"[green]Saved:[/green] {escape(str(saved.name))} -> {escape(str(saved.path))} — run it with: cof run {escape(str(saved.name))}")
        wrote = True

    if not wrote:
        print_text(conversation.draft)


@app.command("init", help="Initialize a new circuitry project in the current directory.")
def init_cmd(
    yes: bool = typer.Option(
        False, "--yes", "-y",
        help="Non-interactive: accept defaults (or --adapter/--adapter-url/--model) "
        "without prompting.",
    ),
    adapter: str | None = typer.Option(
        None, "--adapter", help="Adapter to configure (default: ollama).",
    ),
    adapter_url: str | None = typer.Option(
        None, "--adapter-url", help="Adapter base URL (default: http://localhost:11434).",
    ),
    model: str | None = typer.Option(
        None, "--model", help="Default model (default: llama3.1:8b).",
    ),
):
    config_path = Path.cwd() / "circuitry.config.json"
    hello_path = Path.cwd() / "hello.yml"

    if config_path.exists():
        console.print(f"[yellow]Warning:[/yellow] {escape(str(config_path))} already exists. Aborting.")
        raise typer.Exit(code=1)

    if yes:
        adapter = adapter or "ollama"
        adapter_url = adapter_url or "http://localhost:11434"
        model = model or "llama3.1:8b"
    else:
        adapter = adapter or typer.prompt("Adapter", default="ollama")
        adapter_url = adapter_url or typer.prompt("Adapter URL", default="http://localhost:11434")
        model = model or typer.prompt("Model", default="llama3.1:8b")

    config_data = {
        "default_model": model,
        "default_adapter": adapter,
        "runtime": {
            "adapters": {
                adapter: {
                    "base_url": adapter_url,
                },
            },
        },
    }
    config_bytes = (json.dumps(config_data, indent=2) + "\n").encode("utf-8")
    config_path.write_bytes(config_bytes)
    # The user just chose every value in it, so it is theirs: trust it, or
    # the first run here would skip it (see cli.config_trust). A broken
    # trust store shouldn't abort init — hello.yml still gets written and
    # the user can trust the file by hand.
    trusted = True
    try:
        record_trust(config_path, config_bytes, store_path=trust_store_path())
    except (TrustStoreError, OSError) as exc:
        trusted = False
        console.print(
            f"[yellow]Warning:[/yellow] Could not record trust for {escape(str(config_path.name))}: {escape(str(exc))} "
            f"Run `cof trust {escape(str(config_path.name))}` once this is fixed."
        )

    # No model, no network, no API key: `regex` is a bundled zero-dependency
    # plugin, so this runs immediately regardless of what adapter/model was
    # just configured above. See docs/guidebook/11-configuration.md.
    hello_yaml = """interface:
  inputs:
    name:
      type: string
      required: true
      description: Who to greet.

effects:
  - type: tool
    name: greet
    provider: regex
    params:
      pattern: "^(.*)$"
      input: "{{input.name}}"
      mode: sub
      replacement: "Hello, \\\\1! Welcome to circuitry."
"""
    hello_path.write_text(hello_yaml, encoding="utf-8")

    suffix = " (trusted)" if trusted else " (not trusted)"
    console.print(f"[green]Created:[/green] {escape(str(config_path.name))}{suffix}")
    console.print(f"[green]Created:[/green] {escape(str(hello_path.name))}")
    console.print()
    console.print("Try: [bold]cof run hello.yml -e name=World[/bold]")


@app.command("mcp", help="Run the circuitry MCP server (stdio transport).")
def mcp_cmd():
    """
    Launch the MCP server. Equivalent to running `circuitry-mcp` directly —
    both entrypoints invoke the same `circuitry.mcp.server.main`.

    Pair with a Claude Code .mcp.json entry to drive orchestrations from a
    chat session. See `.claude/commands/cof.md` for the full tool-loop docs.
    """
    from ..mcp.server import main as _mcp_main
    from .logging_setup import reset_cli_logging

    # The MCP server configures its own root-logger handler (stdout is MCP
    # framing) — undo this command's own `circuitry` logger handler/level
    # first, or a warning prints twice and INFO never reaches it (see
    # `reset_cli_logging`).
    reset_cli_logging()
    _mcp_main()


@app.command("tui", help="Launch the terminal UI (needs the library textual).")
def tui_cmd():
    """
    Open the Textual UI unconditionally, even when stdout is not a terminal.

    A bare `cof` opens the same UI automatically when stdin and stdout are
    both terminals and the library textual is installed; this command forces it.
    """
    from ..tui import how_to_get_textual, run_tui, textual_available

    if not textual_available():
        console.print(how_to_get_textual(), markup=False, highlight=False)
        raise typer.Exit(1)
    run_tui()


app.command("answer", help="Show the questions that wait for a person, and answer one.")(answer_cmd)


@app.command("version", help="Print version. (also: `cof --version`)")
def version_cmd():
    console.print(f"Circuitry {_resolve_version()}")


def main() -> None:
    app()


if __name__ == "__main__":
    main()
