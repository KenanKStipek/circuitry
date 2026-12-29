"""The Run view: pick an orchestration, fill its inputs, watch it run.

The picker lists local orchestration files and the bundled curation
library. Selecting one reads its ``interface.inputs`` and generates a typed
form — one box per declared input, required ones marked, descriptions used
as hints. Adapter and model dropdowns override resolution for this run
only, as do the four tri-state Scoring/Routing/Decomposition/Splitting
dropdowns — the same switches
``cof run --scoring/--routing/--decompose/--split`` flip, left on
their "— default" sentinel a launch behaves exactly as the resolved config
says.

Launching hands a :class:`~circuitry.cli.runtime_shim.RunRequest` to a
:class:`~circuitry.tui.launch.RunSession`, which executes it on a worker
thread and posts messages back here. The UI thread never blocks, and
cancelling unwinds the run through its ordinary error path. Everything
that is not a widget lives in :mod:`circuitry.tui.launch`.

Below the form sits the execution view: a tree mirroring the
orchestration's structure with a status glyph, elapsed and token counts
per effect, and a footer aggregating the run. It is drawn from the plan
the moment an orchestration is picked — so the shape is visible before
launch — and then repainted from the run's events. Repaints are
coalesced onto a timer rather than done per event, so a chatty run
cannot starve the input queue; the model doing the overlaying lives in
:mod:`circuitry.tui.execution`.

To the left of the tree runs the complexity column, when scoring is on.
It is fed by ``effect_start`` rather than ``effect_complete``, which is
the whole point: the score is written before the model is called, so a
row can say how hard its effect is *while it is running* instead of
reporting it after the fact. Effects nobody scored keep the column but
not a number, and a terminal too narrow for both loses the column rather
than the tree.
"""

from __future__ import annotations

import time
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import TYPE_CHECKING, Any, ClassVar

from rich.text import Text
from textual.app import ComposeResult
from textual.binding import Binding, BindingType
from textual.containers import Horizontal, Vertical
from textual.message import Message
from textual.widgets import Button, Input, Label, Select, Static

from ..cli.config import CircuitryConfig, resolve_config
from ..cli.runtime_shim import RunRequest, RunResult
from ..core.prompt_files import document_path
from .execution import (
    ExecNode,
    PlanNode,
    RenderLine,
    Totals,
    build_tree,
    format_totals,
    plan_from_orchestration,
    render_lines,
    render_text,
    report_line_text,
    totals_for,
)
from .inspector import StateStore
from .launch import (
    CUSTOM_MODEL,
    NO_OVERRIDE,
    InputField,
    OrchestrationChoice,
    OrchestrationForm,
    Runner,
    RunSession,
    adapter_models,
    adapter_options,
    build_initial_state,
    default_text,
    discover_orchestrations,
    load_form,
    model_options,
    placeholder_for,
)
from .layout import as_text
from .screens import ViewScreen, ViewSpec
from .theme import status_style, theme_colour

if TYPE_CHECKING:  # pragma: no cover - typing only
    from textual.events import Mount

    from circuitry.adapters import Adapter

__all__ = ["RunScreen"]

#: What the status line says in each state, so tests and copy agree.
IDLE = "Idle — pick an orchestration to begin."
RUNNING = "Running…"
CANCELLING = "Cancelling…"
DONE = "Done"
FAILED = "Failed"
CANCELLED = "Cancelled"

#: Placeholder for the tree pane before an orchestration is picked.
NO_TREE = "No orchestration picked — the effect tree appears here."

#: The run log trims from the front past this many reports (#615), the
#: same cap osi's run log uses, so a chatty run cannot grow the pane --
#: or the full ``Text`` rebuilt from it -- without bound.
MAX_LOG_LINES = 10_000

#: Shown in place of the picker when discovery came back with nothing. An
#: empty dropdown is a dead end; this says whose turn it is.
NO_CHOICES = (
    "Nothing to run yet — no orchestration files here and no library on the "
    "path. Write one in Chat, or eject one from Library."
)

#: What the note under the model dropdown says while an adapter is being
#: asked what it offers, and what it says when nothing came back.
LOADING_MODELS = "Asking {adapter} for its models…"
NO_ADAPTER_MODELS = "{adapter} did not report any models — pick or type one."

#: Placeholder in the free-text model box.
CUSTOM_MODEL_HINT = "Type any model name (same as --model)"

#: How often the execution view repaints while a run is in flight. Events
#: arrive far faster than a person reads, so they are coalesced onto this
#: tick; anything the user types is handled in the gaps.
REFRESH_SECONDS = 0.1



class RunScreen(ViewScreen):
    """Orchestration picker, generated input form, and launch controls."""

    CSS = """
    RunScreen .form-label {
        color: $text-muted;
        margin-top: 1;
    }

    RunScreen .field-error {
        color: $error;
    }

    RunScreen .hidden {
        display: none;
    }

    RunScreen #run-model-note {
        color: $text-muted;
        height: auto;
    }

    RunScreen #run-status {
        margin-top: 1;
        text-style: bold;
    }

    RunScreen #run-status.-failed {
        color: $error;
    }

    RunScreen #run-status.-done {
        color: $success;
    }

    RunScreen #run-actions {
        height: auto;
        margin-top: 1;
    }

    RunScreen #run-panes {
        height: auto;
    }

    RunScreen #run-setup {
        width: 3fr;
        height: auto;
        padding-right: 1;
    }

    RunScreen #run-execution {
        width: 2fr;
        height: auto;
    }

    RunScreen #run-tree {
        height: auto;
        margin-top: 1;
    }

    RunScreen #run-log {
        height: auto;
        margin-top: 1;
    }

    RunScreen #run-footer {
        height: auto;
        margin-top: 1;
        text-style: bold;
        color: $text-muted;
    }

    RunScreen.-compact .form-label {
        margin-top: 0;
    }

    /* Side by side needs width; below the breakpoint the panes stack. */
    RunScreen.-compact #run-panes {
        layout: vertical;
    }

    RunScreen.-compact #run-setup,
    RunScreen.-compact #run-execution {
        width: 1fr;
        padding-right: 0;
    }
    """

    BINDINGS: ClassVar[list[BindingType]] = [
        Binding("ctrl+r", "launch", "Launch"),
        Binding("ctrl+x", "cancel_run", "Cancel run"),
    ]

    class RunStateUpdate(Message):
        """A state snapshot observed mid-run (already a private deep copy)."""

        def __init__(self, state: dict[str, Any]) -> None:
            super().__init__()
            self.state = state

    class RunEffectStart(Message):
        """One effect is about to dispatch (already a private copy)."""

        def __init__(self, path: str, node: dict[str, Any]) -> None:
            super().__init__()
            self.path = path
            self.node = node

    class RunEffectComplete(Message):
        """One effect finished writing its node (already a private copy)."""

        def __init__(self, path: str, node: dict[str, Any]) -> None:
            super().__init__()
            self.path = path
            self.node = node

    class RunReport(Message):
        """A ``report`` effect published (already a private copy) (#615)."""

        def __init__(self, path: str, level: str, message: str, data: Any) -> None:
            super().__init__()
            self.path = path
            self.level = level
            self.message = message
            self.data = data

    class RunFinished(Message):
        """The worker thread is done, successfully or not."""

        def __init__(self, result: RunResult, *, cancelled: bool) -> None:
            super().__init__()
            self.result = result
            self.cancelled = cancelled

    class AdapterModelsLoaded(Message):
        """An adapter answered ``list_models()`` on a worker thread."""

        def __init__(self, adapter: str, models: list[str]) -> None:
            super().__init__()
            self.adapter = adapter
            self.models = models

    def __init__(
        self,
        spec: ViewSpec,
        *,
        config: CircuitryConfig | None = None,
        choices: list[OrchestrationChoice] | None = None,
        adapter: Adapter | None = None,
        runner: Runner | None = None,
        root: Path | None = None,
        clock: Callable[[], float] | None = None,
        name: str | None = None,
        id: str | None = None,
        classes: str | None = None,
    ) -> None:
        super().__init__(spec, name=name, id=id, classes=classes)
        self._config = config if config is not None else _safe_config()
        self._choices: list[OrchestrationChoice] = (
            choices if choices is not None else _safe_choices(root)
        )
        # Injection points for tests and embedders: a prebuilt adapter to
        # run against, and a stand-in for runtime_shim.run.
        self._adapter = adapter
        self._runner = runner
        self._form: OrchestrationForm | None = None
        self._fields: list[tuple[InputField, Input]] = []
        # Models the selected adapter reported, and the adapter that
        # reported them — a slow answer arriving after the user moved on
        # must not repopulate the dropdown for a different adapter.
        self._adapter_models: list[str] = []
        self._models_for: str | None = None
        self._custom_model = False
        self._session: RunSession | None = None
        self._updates = 0
        self._status_text = IDLE
        #: Named profile applied to the next launch, when the view was opened
        #: through a hand-off that carried one.
        self.profile_name: str | None = None
        #: The key of the choice a hand-off named, paired with the trust it
        #: carried — read once at launch and only while that same choice is
        #: still selected, so picking something else off the dropdown falls
        #: back to the ordinary local/bundled rule below.
        self._pending_trust: tuple[str, bool] | None = None
        #: Same pairing as :attr:`_pending_trust`, for whether the hand-off
        #: came from a remote (refreshable) library source — the Library
        #: view's own answer, since Run's picker never resolves one itself
        #: (#275, #334).
        self._pending_remote_library_source: tuple[str, bool] | None = None
        #: Last finished result, for tests and for the execution view to pick up.
        self.last_result: RunResult | None = None

        # -- execution view state ------------------------------------------
        # ``_clock`` is injectable so a test can pin the wall-clock reading
        # the footer shows.
        self._clock: Callable[[], float] = clock if clock is not None else time.monotonic
        self._plan: tuple[PlanNode, ...] = ()
        self._run_state: dict[str, Any] = {}
        self._completed: set[str] = set()
        #: ``meta.complexity`` per effect path, as ``effect_start`` reported
        #: it. Kept beside the state rather than in it: the score is written
        #: before dispatch, so it exists a whole effect before any snapshot
        #: carrying it does.
        self._scores: dict[str, Any] = {}
        self._exec_nodes: tuple[ExecNode, ...] = ()
        #: Width the tree pane last reported, so the plain-text view matches
        #: the drawn one even after the widget has gone away.
        self._tree_width: int | None = None
        self._totals = Totals()
        self._started_at: float | None = None
        self._final_elapsed: float | None = None
        self._in_flight = False
        self._repaint: Any = None
        #: The app's state store, captured on mount so a run can keep
        #: publishing into it after this screen is replaced.
        self._store: StateStore | None = None
        #: Every report seen this run, in order, as ``(level, line)`` --
        #: the run log (#615). ``line`` is already capped to
        #: ``execution.REPORT_LINE_MAX_CHARS``.
        self._report_log: list[tuple[str, str]] = []
        #: The latest report's own log line, appended to whatever the
        #: status line already says (#615) -- "" means none yet.
        self._latest_report: str = ""
        #: What :meth:`_set_status` was actually asked to say, kept apart
        #: from :attr:`_status_text` (which also carries the latest report)
        #: so a later report can be folded in without the caller re-stating
        #: the run's own headline.
        self._status_base = IDLE
        self._status_class = ""

    # -- composition ---------------------------------------------------------

    def compose_body(self) -> ComposeResult:
        yield Static(self.spec.name, classes="view-title")
        yield Static(self.spec.blurb, classes="view-blurb")
        # Setup on the left, the run itself on the right — so launching
        # does not scroll the controls away, and watching does not hide
        # them. Below the breakpoint the two panes stack.
        yield Horizontal(
            Vertical(*self._setup_pane(), id="run-setup"),
            Vertical(*self._execution_pane(), id="run-execution"),
            id="run-panes",
        )

    def _setup_pane(self) -> list[Any]:
        return [
            Label("Orchestration", classes="form-label"),
            Select(
                as_text((choice.option, choice.key) for choice in self._choices),
                prompt="Pick an orchestration",
                id="run-orchestration",
            ),
            Static(
                NO_CHOICES,
                id="run-no-choices",
                classes="view-note" if not self._choices else "view-note hidden",
            ),
            Vertical(id="run-form"),
            Label("Adapter", classes="form-label"),
            Select(
                as_text(_override_options(adapter_options(self._config))),
                value=NO_OVERRIDE,
                allow_blank=False,
                id="run-adapter",
            ),
            Label("Model", classes="form-label"),
            Select(
                as_text(_model_options(model_options(self._config))),
                value=NO_OVERRIDE,
                allow_blank=False,
                id="run-model",
            ),
            Input(
                placeholder=CUSTOM_MODEL_HINT,
                id="run-model-custom",
                classes="hidden",
            ),
            Static("", id="run-model-note", classes="view-note hidden", markup=False),
            Label("Scoring", classes="form-label"),
            Select(_switch_options(), value=NO_OVERRIDE, allow_blank=False, id="run-scoring"),
            Label("Routing", classes="form-label"),
            Select(_switch_options(), value=NO_OVERRIDE, allow_blank=False, id="run-routing"),
            Label("Decomposition", classes="form-label"),
            Select(_switch_options(), value=NO_OVERRIDE, allow_blank=False, id="run-decompose"),
            Label("Splitting", classes="form-label"),
            Select(_switch_options(), value=NO_OVERRIDE, allow_blank=False, id="run-split"),
            Horizontal(
                Button("Launch", variant="primary", id="run-launch"),
                Button("Cancel run", id="run-cancel", disabled=True),
                id="run-actions",
            ),
            # markup=False: an error quotes what a document or a model said.
            Static(IDLE, id="run-status", markup=False),
        ]

    def _execution_pane(self) -> list[Any]:
        return [
            Static(NO_TREE, id="run-tree"),
            Static("", id="run-log", classes="hidden"),
            Static(format_totals(Totals()), id="run-footer", classes="hidden"),
        ]

    def _on_mount(self, event: Mount) -> None:
        super()._on_mount(event)
        store = getattr(self.app, "run_states", None)
        self._store = store if isinstance(store, StateStore) else None
        self._adopt_pending()
        self._show_no_choices()

    def _show_no_choices(self) -> None:
        """Keep the "nothing to run" note in step with what the picker holds."""
        self.query_one("#run-no-choices", Static).set_class(bool(self._choices), "hidden")

    def _adopt_pending(self) -> None:
        """Pre-load whatever handed us here (Chat's "run it", Profile's "run
        with this profile"), then clear the hand-off so a later visit to the
        view opens clean."""
        path = getattr(self.app, "pending_run", None)
        if not isinstance(path, Path):
            return
        self.profile_name = getattr(self.app, "pending_profile", None)
        trust = bool(getattr(self.app, "pending_trust", False))
        remote_library_source = bool(getattr(self.app, "pending_remote_library_source", False))
        self.app.pending_run = None  # type: ignore[attr-defined]
        self.app.pending_profile = None  # type: ignore[attr-defined]
        self.app.pending_trust = False  # type: ignore[attr-defined]
        self.app.pending_remote_library_source = False  # type: ignore[attr-defined]

        choice = next(
            (c for c in self._choices if document_path(c.path) == document_path(path)), None
        )
        if choice is None:
            # Handed a file the picker never scanned (a fresh save, or one
            # outside the scan roots). It is still launchable, so offer it.
            choice = OrchestrationChoice(
                key=str(path), label=path.name, path=path, source="local"
            )
            self._choices = [choice, *self._choices]
            select: Select[str] = self.query_one("#run-orchestration", Select)
            select.set_options(as_text((c.option, c.key) for c in self._choices))
        self._pending_trust = (choice.key, trust)
        self._pending_remote_library_source = (choice.key, remote_library_source)
        self.query_one("#run-orchestration", Select).value = choice.key

    # -- selection -----------------------------------------------------------

    async def on_select_changed(self, event: Select.Changed) -> None:
        if event.select.id == "run-adapter":
            event.stop()
            self._load_adapter_models(event.value)
            return
        if event.select.id == "run-model":
            event.stop()
            self._set_custom_model(event.value == CUSTOM_MODEL)
            return
        if event.select.id in ("run-scoring", "run-routing", "run-decompose", "run-split"):
            # Nothing to react to until launch — the chosen value is read
            # straight off the widget in action_launch, same as adapter/model.
            event.stop()
            return
        if event.select.id != "run-orchestration":
            return
        event.stop()
        choice = self._choice_for(event.value)
        if choice is None:
            self._form = None
            await self._render_fields(())
            self._reset_execution(())
            self._set_status(IDLE)
            return
        try:
            form = load_form(choice)
        except Exception as exc:
            self._form = None
            await self._render_fields(())
            self._reset_execution(())
            self._set_status(f"{FAILED} to load {choice.label}: {exc}", "-failed")
            return
        self._form = form
        await self._render_fields(form.fields)
        self._refresh_model_options()
        # Draw the plan straight away: the shape of the run is worth seeing
        # before committing to it.
        self._reset_execution(plan_from_orchestration(form.orchestration))
        self._set_status(_ready_message(form, self.profile_name))

    def _choice_for(self, value: Any) -> OrchestrationChoice | None:
        for choice in self._choices:
            if choice.key == value:
                return choice
        return None

    async def _render_fields(self, fields: tuple[InputField, ...]) -> None:
        """Replace the form body with one labelled box per declared input."""
        container = self.query_one("#run-form", Vertical)
        await container.remove_children()
        self._fields = []
        if not fields:
            note = "No declared inputs — launch runs it as-is."
            if self._form is not None:
                await container.mount(Static(note, classes="view-note"))
            return
        for index, spec in enumerate(fields):
            box = Input(
                value=default_text(spec),
                placeholder=placeholder_for(spec),
                id=f"run-field-{index}",
            )
            await container.mount(
                Label(spec.label, classes="form-label", markup=False),
                box,
                Static("", id=f"run-error-{index}", classes="field-error", markup=False),
            )
            self._fields.append((spec, box))

    def _refresh_model_options(self) -> None:
        """Repaint the dropdown from config, orchestration, and adapter."""
        orch = self._form.orchestration if self._form is not None else None
        select: Select[str] = self.query_one("#run-model", Select)
        current = select.value
        options = _model_options(
            model_options(self._config, orch, extra=self._adapter_models)
        )
        values = {value for _, value in options}
        # ``set_options`` resets the selection; put the user's choice back
        # when it survived the repaint. Nobody chose anything here, so the
        # list doesn't say so: it would close the box next to ``custom…``
        # and empty it.
        with select.prevent(Select.Changed):
            select.set_options(as_text(options))
            select.value = current if current in values else NO_OVERRIDE

    # -- adapter model enumeration ------------------------------------------

    def _load_adapter_models(self, adapter_name: Any) -> None:
        """Ask the picked adapter what it offers, off the UI thread."""
        name = adapter_name if isinstance(adapter_name, str) else ""
        name = "" if name in (NO_OVERRIDE, Select.BLANK) else name.strip()
        self._models_for = name or None
        self._adapter_models = []
        if not name:
            self._model_note("")
            self._refresh_model_options()
            return
        self._model_note(LOADING_MODELS.format(adapter=name))
        self.run_worker(
            lambda: self._fetch_models(name),
            thread=True,
            exclusive=True,
            group="adapter-models",
        )

    def _fetch_models(self, name: str) -> None:
        """Worker body: ``list_models()`` never raises, so neither does this."""
        self.post_message(self.AdapterModelsLoaded(name, adapter_models(self._config, name)))

    def on_run_screen_adapter_models_loaded(self, message: AdapterModelsLoaded) -> None:
        message.stop()
        if message.adapter != self._models_for:
            # The user moved on while the answer was in flight.
            return
        self._adapter_models = message.models
        self._refresh_model_options()
        if message.models:
            count = len(message.models)
            self._model_note(
                f"{count} model{'s' if count != 1 else ''} from {message.adapter}."
            )
        else:
            self._model_note(NO_ADAPTER_MODELS.format(adapter=message.adapter))

    def _model_note(self, text: str) -> None:
        """Say what the dropdown is doing — and take no room when silent."""
        note = self.query_one("#run-model-note", Static)
        note.update(text)
        note.set_class(not text, "hidden")

    def _set_custom_model(self, on: bool) -> None:
        """Swap the dropdown for a free-text box, or put it back."""
        if on == self._custom_model:
            return
        self._custom_model = on
        select = self.query_one("#run-model", Select)
        box = self.query_one("#run-model-custom", Input)
        select.set_class(on, "hidden")
        box.set_class(not on, "hidden")
        if on:
            box.focus()
        else:
            box.value = ""

    # -- launching -----------------------------------------------------------

    def on_button_pressed(self, event: Button.Pressed) -> None:
        if event.button.id == "run-launch":
            event.stop()
            self.action_launch()
        elif event.button.id == "run-cancel":
            event.stop()
            self.action_cancel_run()

    def on_input_submitted(self, event: Input.Submitted) -> None:
        """Enter walks the form — Tab belongs to view navigation."""
        event.stop()
        if event.input.id == "run-model-custom":
            # Enter on an empty box is the way back to the dropdown.
            if not event.input.value.strip():
                self.query_one("#run-model", Select).value = NO_OVERRIDE
                self._set_custom_model(False)
                return
            self.query_one("#run-launch", Button).focus()
            return
        boxes = [box for _, box in self._fields]
        if event.input in boxes:
            index = boxes.index(event.input)
            if index + 1 < len(boxes):
                boxes[index + 1].focus()
                return
        self.query_one("#run-launch", Button).focus()

    def _trust_for(self, choice: OrchestrationChoice) -> bool:
        """Whether this launch applies the document's ``runtime:`` settings.

        A hand-off states its own answer (Library keeps its documents
        limited, Profile and Chat trust like ``cof run ./file.yml``) and
        wins as long as the same choice is still selected. Otherwise this is
        the user picking straight from the dropdown, where a local file is
        theirs like `cof run ./file.yml`; a bundled one stays limited like
        `cof run <name>`.
        """
        if self._pending_trust is not None and self._pending_trust[0] == choice.key:
            return self._pending_trust[1]
        return choice.source == "local"

    def _remote_library_source_for(self, choice: OrchestrationChoice) -> bool:
        """Whether this launch's document resolved from a remote (refreshable)
        library source — the other half of :meth:`_trust_for`'s hand-off
        pairing. Run's own picker (bundled curation + local files) never
        resolves one itself, so the default is always False.
        """
        if (
            self._pending_remote_library_source is not None
            and self._pending_remote_library_source[0] == choice.key
        ):
            return self._pending_remote_library_source[1]
        return False

    def action_launch(self) -> None:
        """Validate the form and start the run on a worker thread."""
        if self._session is not None and self._session.running:
            return
        if self._form is None:
            self._set_status("Pick an orchestration first.", "-failed")
            return

        raw = {spec.name: box.value for spec, box in self._fields}
        initial_state, errors = build_initial_state(
            (spec for spec, _ in self._fields), raw
        )
        self._show_errors(errors)
        if errors:
            self._set_status(
                f"{len(errors)} input{'s' if len(errors) > 1 else ''} need attention.",
                "-failed",
            )
            return

        request = RunRequest(
            orchestration_path=self._form.choice.path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state=initial_state,
            config=self._config,
            adapter=self._adapter,
            adapter_override=_override_value(self.query_one("#run-adapter", Select)),
            model_override=self._model_override(),
            scoring_override=_switch_value(self.query_one("#run-scoring", Select)),
            routing_override=_switch_value(self.query_one("#run-routing", Select)),
            decompose_override=_switch_value(self.query_one("#run-decompose", Select)),
            split_override=_switch_value(self.query_one("#run-split", Select)),
            skip_preflight=False,
            profile_name=self.profile_name,
            trust_document=self._trust_for(self._form.choice),
            # Capability consent (#275, #334): a remote library hand-off gets
            # the same whole-document gate `cof run hub/entry` applies. The
            # TUI never prompts — unlike `cof run`'s interactive y/N, nobody
            # here can answer one mid-launch without blocking the rest of the
            # UI — so a document whose digest was never consented refuses,
            # the same message `cof run` gives from a script or CI.
            remote_library_source=self._remote_library_source_for(self._form.choice),
        )

        self._updates = 0
        self.last_result = None
        self._begin_execution()
        session = RunSession(
            request,
            on_state=self._observe_state,
            on_effect=self._observe_effect,
            on_effect_start=self._observe_effect_start,
            on_report=self._observe_report,
            on_finish=self._observe_finish,
            runner=self._runner,
        )
        self._session = session
        self._set_running(True)
        self._set_status(RUNNING)
        session.start()

    def _model_override(self) -> str | None:
        """Whatever the model control currently says, or ``None``."""
        if self._custom_model:
            return self.query_one("#run-model-custom", Input).value.strip() or None
        return _override_value(self.query_one("#run-model", Select))

    def action_cancel_run(self) -> None:
        """Ask the in-flight run to stop; a no-op when nothing is running."""
        session = self._session
        if session is None or not session.running:
            return
        session.cancel()
        self._set_status(CANCELLING)

    # -- worker-thread callbacks --------------------------------------------
    # Both run off the UI thread. ``post_message`` is thread-safe; touching
    # widgets from here would not be.

    def _observe_state(self, state: dict[str, Any]) -> None:
        # Published to the app's store *here* rather than from the message
        # handler: the store is what the Runs view inspects, and a run
        # outlives the screen that launched it — once the user navigates
        # away this screen stops receiving messages, but the run goes on.
        if self._store is not None:
            self._store.publish(state)
        self.post_message(self.RunStateUpdate(state))

    def _observe_effect_start(self, path: str, node: dict[str, Any]) -> None:
        self.post_message(self.RunEffectStart(path, node))

    def _observe_effect(self, path: str, node: dict[str, Any]) -> None:
        self.post_message(self.RunEffectComplete(path, node))

    def _observe_report(self, path: str, level: str, message: str, data: Any) -> None:
        self.post_message(self.RunReport(path, level, message, data))

    def _observe_finish(self, result: RunResult) -> None:
        cancelled = self._session is not None and self._session.cancelled
        if self._store is not None:
            self._store.finish(result.state if result.ok else None)
        self.post_message(self.RunFinished(result, cancelled=cancelled))

    def on_run_screen_run_state_update(self, message: RunStateUpdate) -> None:
        message.stop()
        self._updates += 1
        # Recorded, not drawn: the repaint timer picks this up on its next
        # tick, so a burst of writes costs one render, not one each.
        self._run_state = message.state
        if self._session is not None and self._session.running:
            self._set_status(f"{RUNNING} ({self._updates} state updates)")

    def on_run_screen_run_effect_start(self, message: RunEffectStart) -> None:
        message.stop()
        # The whole point of the start hook: the score is on the node before
        # the model is called, so the row can say how hard the effect is
        # while it is still running rather than once it has finished.
        meta = message.node.get("meta")
        score = meta.get("complexity") if isinstance(meta, dict) else None
        if score is not None:
            self._scores[message.path] = score

    def on_run_screen_run_effect_complete(self, message: RunEffectComplete) -> None:
        message.stop()
        # Parallel siblings merge their state back only once the last one
        # lands; this is what lets the tree mark them off as they finish.
        self._completed.add(message.path)

    def on_run_screen_run_report(self, message: RunReport) -> None:
        message.stop()
        line = report_line_text(message.message)
        self._report_log.append((message.level, line))
        if len(self._report_log) > MAX_LOG_LINES:
            del self._report_log[: len(self._report_log) - MAX_LOG_LINES]
        self._latest_report = line
        self._render_log()
        self._render_status()

    def on_run_screen_run_finished(self, message: RunFinished) -> None:
        message.stop()
        self.last_result = message.result
        self._set_running(False)
        self._end_execution(message.result)
        if message.cancelled:
            self._set_status(CANCELLED, "-failed")
        elif message.result.ok:
            status = f"{DONE} ({self._updates} state updates)"
            if message.result.warnings:
                status += f" — {len(message.result.warnings)} warning(s)"
                status += "".join(f"\n{line}" for line in message.result.warnings)
            self._set_status(status, "-done")
        else:
            self._set_status(f"{FAILED}: {message.result.error}", "-failed")

    # -- the execution view --------------------------------------------------

    def _reset_execution(self, plan: tuple[PlanNode, ...]) -> None:
        """Adopt a new plan and draw it as a wholly pending run."""
        self._plan = plan
        self._run_state = {}
        self._completed = set()
        self._scores = {}
        self._started_at = None
        self._final_elapsed = None
        self._in_flight = False
        self._report_log = []
        self._latest_report = ""
        self._paint()
        self._render_log()

    def _begin_execution(self) -> None:
        """Start the clock and the repaint tick for a launch."""
        self._run_state = {}
        self._completed = set()
        self._scores = {}
        self._started_at = self._clock()
        self._final_elapsed = None
        self._in_flight = True
        self._report_log = []
        self._latest_report = ""
        if self._store is not None:
            self._store.begin(label=self._form.choice.label if self._form else "")
        self._paint()
        self._render_log()
        self.reveal_execution()
        if self._repaint is None:
            self._repaint = self.set_interval(REFRESH_SECONDS, self._paint)

    def _end_execution(self, result: RunResult) -> None:
        """Freeze the wall clock and draw the run's final state."""
        self._in_flight = False
        if self._repaint is not None:
            self._repaint.stop()
            self._repaint = None
        if self._started_at is not None:
            self._final_elapsed = max(self._clock() - self._started_at, 0.0)
        if isinstance(result.state, dict) and result.state:
            self._run_state = result.state
        self._paint()

    def _paint(self) -> None:
        """Rebuild the tree and footer from whatever is known right now."""
        self._exec_nodes = build_tree(
            self._plan,
            self._run_state,
            completed=self._completed,
            scores=self._scores,
            # The session is the authority on whether work is in flight:
            # the first snapshot lands only once the first effect does.
            running=True if self._in_flight else None,
        )
        self._totals = totals_for(
            self._exec_nodes, self._run_state, elapsed=self._elapsed()
        )
        if not self.is_mounted:
            # A run outlives the screen when the user navigates away; the
            # model still tracks it, there is just nothing to draw on.
            return
        tree = self.query_one("#run-tree", Static)
        self._tree_width = _pane_width(tree)
        lines = render_lines(self._exec_nodes, width=self._tree_width)
        variables = getattr(self.app, "theme_variables", None)
        tree.update(_tree_text(lines, variables) if lines else Text(NO_TREE, style="dim"))
        # Zeroed totals beside an empty tree are noise, not information — the
        # footer earns its row once there is a run to total.
        footer = self.query_one("#run-footer", Static)
        footer.update(format_totals(self._totals))
        footer.set_class(not lines, "hidden")

    def _render_log(self) -> None:
        """Redraw the run log from :attr:`_report_log` (#615).

        Kept apart from :meth:`_paint`: a report arrives through its own
        message, not a state snapshot, so it must not wait on the repaint
        timer -- and an empty log stays hidden the same way the footer does
        before there is anything to show.
        """
        if not self.is_mounted:
            return
        log = self.query_one("#run-log", Static)
        variables = getattr(self.app, "theme_variables", None)
        log.update(_log_text(self._report_log, variables) if self._report_log else Text(""))
        log.set_class(not self._report_log, "hidden")

    def _elapsed(self) -> float | None:
        if self._final_elapsed is not None:
            return self._final_elapsed
        if self._started_at is None:
            return None
        return max(self._clock() - self._started_at, 0.0)

    @property
    def execution_nodes(self) -> tuple[ExecNode, ...]:
        """The tree as last drawn (used by tests)."""
        return self._exec_nodes

    @property
    def totals(self) -> Totals:
        """The footer's aggregate numbers as last drawn (used by tests)."""
        return self._totals

    @property
    def tree_text(self) -> str:
        """The tree pane's rows as plain text, outliving the widget.

        Rendered at the pane's current width, so what this returns is what
        the pane shows — including whether a narrow terminal has dropped
        the score column.
        """
        if not self._exec_nodes:
            return NO_TREE
        return render_text(self._exec_nodes, width=self._tree_width)

    @property
    def log_text(self) -> str:
        """The run log as plain text, one ``▸ <message>`` line per report
        (#615), outliving the widget."""
        return "\n".join(f"▸ {line}" for _level, line in self._report_log)

    @property
    def footer_text(self) -> str:
        """The footer bar as plain text, outliving the widget."""
        return format_totals(self._totals)

    def reveal_execution(self) -> None:
        """Scroll the tree into view — a launch is a request to watch it.

        Done once per launch rather than on every repaint, so a user who
        scrolls back up to the form is left alone.
        """
        try:
            self.query_one("#run-tree", Static).scroll_visible(top=True, animate=False)
        except Exception:
            return

    def show_state(self, state: dict[str, Any], *, elapsed: float | None = None) -> None:
        """Apply a state snapshot directly, without a run behind it.

        The scripted entry point: snapshot tests and embedders drive the
        execution view with a state they wrote themselves, pinning the
        wall clock rather than reading it.
        """
        self._run_state = state
        if elapsed is not None:
            self._final_elapsed = elapsed
        self._paint()

    # -- small helpers -------------------------------------------------------

    def _show_errors(self, errors: dict[str, str]) -> None:
        for index, (spec, _) in enumerate(self._fields):
            self.query_one(f"#run-error-{index}", Static).update(
                errors.get(spec.name, "")
            )

    def _set_running(self, running: bool) -> None:
        self.query_one("#run-launch", Button).disabled = running
        self.query_one("#run-cancel", Button).disabled = not running

    def _set_status(self, text: str, state_class: str = "") -> None:
        self._status_base = text
        self._status_class = state_class
        self._render_status()

    def _render_status(self) -> None:
        """Redraw the status line: whatever :meth:`_set_status` last said,
        plus the latest report's own line when there is one (#615) -- a
        report updates this independently of the next status change, so
        the line it adds is not lost until a later state update, launch or
        finish overwrites the base text it rides on.
        """
        text = self._status_base
        if self._latest_report:
            text = f"{text}\n\u25b8 {self._latest_report}"
        if not self.is_mounted:
            self._status_text = text
            return
        status = self.query_one("#run-status", Static)
        status.remove_class("-failed", "-done")
        if self._status_class:
            status.add_class(self._status_class)
        status.update(text)
        self._status_text = text

    @property
    def status_text(self) -> str:
        """The status line as plain text (used by tests)."""
        return self._status_text


def _pane_width(widget: Static) -> int | None:
    """The drawable width of the tree pane, or ``None`` before layout.

    A widget that has not been laid out reports a zero size, which is not
    the same claim as "there is no room" — the score column stays until
    the first real measurement says otherwise.
    """
    width = widget.content_size.width or widget.size.width
    return width if width > 0 else None


def _tree_text(lines: list[RenderLine], variables: Mapping[str, str] | None) -> Text:
    """Colour each tree row by the status of the effect it describes.

    Colours come from the running theme (``variables``) rather than from ANSI
    names, so "done" is the same green the rest of the app calls ``$success``
    — and stays legible when that theme is a light one.

    The score column is dimmed rather than status-coloured: it says how
    hard the effect is, which does not change as the effect runs.
    """
    text = Text()
    for index, line in enumerate(lines):
        if index:
            text.append("\n")
        if line.gutter:
            text.append(line.gutter, style="dim")
        text.append(line.text, style=status_style(line.status, variables))
    return text


def _log_text(
    entries: list[tuple[str, str]], variables: Mapping[str, str] | None
) -> Text:
    """The run log: one ``▸ <message>`` line per report, a ``warning``
    one styled in the theme's own warning colour (#615) -- the same lookup
    :func:`_tree_text` uses for ``RUNNING`` rows, rather than an ANSI name.
    """
    text = Text()
    for index, (level, line) in enumerate(entries):
        if index:
            text.append("\n")
        style = theme_colour("warning", variables) if level == "warning" else ""
        text.append(f"▸ {line}", style=style)
    return text


def _override_options(values: list[str]) -> list[tuple[str, str]]:
    """Dropdown options with the "leave it alone" sentinel first."""
    return [(f"{NO_OVERRIDE} default", NO_OVERRIDE), *((value, value) for value in values)]


def _model_options(values: list[str]) -> list[tuple[str, str]]:
    """Model options: sentinel, what we know about, then the escape hatch.

    ``custom…`` is always last and always present — no enumeration can be
    complete, and the flag equivalent (``--model``) takes any string.
    """
    return [*_override_options(values), (CUSTOM_MODEL, CUSTOM_MODEL)]


def _override_value(select: Select[str]) -> str | None:
    """``None`` when the dropdown is on the sentinel, else the chosen value."""
    value = select.value
    if value in (NO_OVERRIDE, Select.BLANK) or not isinstance(value, str):
        return None
    return value


#: Options for the four complexity-switch dropdowns (Scoring/Routing/
#: Decomposition/Splitting): leave the resolved config alone, or force the switch on
#: or off for this run — the TUI equivalent of --scoring/--routing/--decompose/--split.
def _switch_options() -> list[tuple[str, str]]:
    return [(f"{NO_OVERRIDE} default", NO_OVERRIDE), ("on", "on"), ("off", "off")]


def _switch_value(select: Select[str]) -> bool | None:
    """``True``/``False`` when forced, ``None`` on the sentinel."""
    value = select.value
    if value == "on":
        return True
    if value == "off":
        return False
    return None


def _ready_message(form: OrchestrationForm, profile: str | None = None) -> str:
    suffix = f" Profile: {profile}." if profile else ""
    required = sum(1 for spec in form.fields if spec.required)
    if not form.fields:
        return f"{form.choice.label} — no inputs declared.{suffix}"
    return (
        f"{form.choice.label} — {len(form.fields)} input"
        f"{'s' if len(form.fields) != 1 else ''}"
        f" ({required} required).{suffix}"
    )


def _safe_config() -> CircuitryConfig:
    """Resolved config, falling back to defaults rather than failing to open."""
    try:
        return resolve_config()
    except Exception:
        return CircuitryConfig()


def _safe_choices(root: Path | None) -> list[OrchestrationChoice]:
    try:
        return discover_orchestrations(root)
    except Exception:
        return []
