"""The Profile view — build and switch named profiles without YAML surgery.

Pick an orchestration and it is compiled through the validate-only path; the
tree that comes back is rendered one row per effect, each with a
provider/model picker and an enabled toggle. Around it sit the three other
things a profile can say: run-level adapter/model defaults, initial-state
inputs, and the persistence target.

Editing is deliberately dumb: every widget writes straight into a
:class:`~circuitry.tui.profile_edit.ProfileDraft`, and the draft is the only
thing that knows how to become a file. So what the editor saves is a plain
profile document — the engine's loader reads it back with no notion that a
TUI wrote it.

A widget writes there in the moment that somebody uses it (:func:`_tell`), and
what the screen itself puts into one is never heard (``prevent``). So the draft
is always what was done up to now, in that order. Only the panels whose shape
follows the document are built afterwards, by :meth:`ProfileScreen._build`,
from the draft as it is by then.

Two refusals are worth calling out, because both are the *engine's* rules
rather than the view's:

* A conditional's ``if`` and a loop's ``while`` cannot carry an override.
  Their rows render (the tree should match the file you are looking at) but
  the toggle springs back and the status line quotes
  :func:`~circuitry.cli.profiles.condition_target_message` verbatim.
* Overrides naming effects the orchestration no longer defines are listed as
  orphans with a one-key cleanup, rather than failing the load.

Everything that is not a widget lives in :mod:`circuitry.tui.profile_edit`.
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, ClassVar

from textual.app import ComposeResult
from textual.binding import Binding, BindingType
from textual.containers import Horizontal, Vertical
from textual.message import Message
from textual.screen import ModalScreen
from textual.widget import Widget
from textual.widgets import Button, Input, Label, Select, Static, Switch

from ..cli.config import CircuitryConfig, resolve_config
from ..cli.library_sources import cached_library_root
from ..cli.orchestration_loader import load_orchestration_file
from ..core.compiler import compile_orchestration
from .launch import (
    InputField,
    OrchestrationChoice,
    adapter_options,
    build_initial_state,
    discover_orchestrations,
    input_fields,
    model_options,
    placeholder_for,
)
from .layout import ResponsiveLayout, as_text
from .profile_edit import (
    BACKENDS,
    CUSTOM,
    DEFAULT_PROFILE_NAME,
    NO_OVERRIDE,
    BackendField,
    EffectNode,
    EffectOverride,
    PersistenceDraft,
    ProfileDraft,
    ProfileEditError,
    backend_by_name,
    build_effect_tree,
    condition_refusal,
    discover_profiles,
    load_draft,
    profile_dir_for,
)
from .screens import ViewScreen, ViewSpec

if TYPE_CHECKING:  # pragma: no cover - typing only
    from textual.events import Mount

__all__ = ["ConfirmDiscard", "ProfileScreen"]

#: Picker option that starts a profile from scratch.
NEW_PROFILE = "+ new profile"

#: Persistence picker option meaning "this profile says nothing about it".
NO_PERSISTENCE = "— leave it to config"

EMPTY_STATE = "Pick an orchestration to edit a profile for it."
NO_EFFECTS = "This orchestration declares no named effects to override."
DIRTY_MARK = "● unsaved"
CLEAN_MARK = "saved"


class ConfirmDiscard(ResponsiveLayout, ModalScreen[bool]):
    """Gate in front of walking away from unsaved profile edits."""

    BINDINGS: ClassVar[list[BindingType]] = [
        Binding("y", "confirm", "Discard"),
        Binding("enter", "confirm", "Discard", show=False),
        Binding("n", "cancel", "Keep editing"),
        Binding("escape", "cancel", "Keep editing", show=False),
        Binding("q", "cancel", "Keep editing", show=False),
    ]

    DEFAULT_CSS = """
    ConfirmDiscard { align: center middle; }

    ConfirmDiscard #discard-dialog {
        width: 80%;
        max-width: 56;
        height: auto;
        padding: 1 2;
        border: round $warning;
        background: $surface;
    }

    ConfirmDiscard.-compact #discard-dialog {
        width: 100%;
        max-width: 100%;
        padding: 0 1;
    }

    ConfirmDiscard.-tiny #discard-dialog { padding: 0; border: none; }
    ConfirmDiscard #discard-title { text-style: bold; color: $warning; }
    ConfirmDiscard #discard-hint { color: $text-muted; }
    ConfirmDiscard.-tiny #discard-title { display: none; }
    """

    def __init__(self, profile_name: str) -> None:
        super().__init__(id="confirm-discard")
        self.profile_name = profile_name

    def compose(self) -> ComposeResult:
        with Vertical(id="discard-dialog"):
            yield Static("Unsaved profile changes", id="discard-title")
            yield Static(
                f"{self.profile_name} has edits that are not on disk.",
                id="discard-body",
                markup=False,
            )
            yield Static("y discard · n keep editing", id="discard-hint")

    def action_confirm(self) -> None:
        self.dismiss(True)

    def action_cancel(self) -> None:
        self.dismiss(False)


#: What a person does to the editor's widgets.
_USES = (Select.Changed, Input.Changed, Switch.Changed, Input.Submitted, Button.Pressed)

#: What the screen's own writes must not say.
_CHANGES = (Select.Changed, Input.Changed, Switch.Changed)


def _tell(widget: Widget, message: Message) -> bool:
    """Tell the editor of ``message`` now, if that is what somebody did to ``widget``.

    A message is heard later, and what was done after it is there by then: a save
    would miss the last choice, and an old value could go into another profile's
    draft. Returns whether it was such a message; it isn't posted then.
    """
    if not isinstance(message, _USES):
        return False
    if widget.check_message_enabled(message) and widget.is_attached:
        screen = widget.screen
        if isinstance(screen, ProfileScreen):
            screen.hear(message)
    return True


class _List(Select[str]):
    #: The step, the input or the backend's key that this is for.
    about: EffectNode | str | None = None

    def post_message(self, message: Message) -> bool:
        return _tell(self, message) or super().post_message(message)


class _Box(Input):
    about: EffectNode | str | None = None

    def post_message(self, message: Message) -> bool:
        return _tell(self, message) or super().post_message(message)


class _Switch(Switch):
    about: EffectNode | str | None = None

    def post_message(self, message: Message) -> bool:
        return _tell(self, message) or super().post_message(message)


class _Button(Button):
    def post_message(self, message: Message) -> bool:
        return _tell(self, message) or super().post_message(message)


@dataclass(frozen=True)
class _Row:
    """The widgets of one step's row."""

    node: EffectNode
    provider: _List
    model: _List
    custom: _Box
    enabled: _Switch


class ProfileScreen(ViewScreen):
    """Effect-tree pickers, panels, and named-profile save/switch."""

    CSS = """
    ProfileScreen .form-label { color: $text-muted; margin-top: 1; }
    ProfileScreen .panel-heading { text-style: bold; color: $accent; margin-top: 1; }
    ProfileScreen .panel-note { color: $text-muted; }

    ProfileScreen .effect-row { height: auto; }
    ProfileScreen .effect-row Static { width: 1fr; }
    ProfileScreen .effect-row Select { width: 22; }
    ProfileScreen .effect-row Input { width: 22; }
    ProfileScreen .row-condition Static { color: $text-muted; }
    ProfileScreen .row-reflector Static { color: $warning; }
    ProfileScreen .row-group { color: $text-muted; }

    ProfileScreen #profile-status { margin-top: 1; text-style: bold; }
    ProfileScreen #profile-status.-failed { color: $error; }
    ProfileScreen #profile-status.-done { color: $success; }
    ProfileScreen #profile-dirty { color: $warning; }
    ProfileScreen #profile-actions { height: auto; margin-top: 1; }
    ProfileScreen #profile-orphans { height: auto; }
    ProfileScreen .orphan-row { color: $error; }

    ProfileScreen.-compact .form-label { margin-top: 0; }
    ProfileScreen.-compact .panel-heading { margin-top: 0; }
    """

    BINDINGS: ClassVar[list[BindingType]] = [
        # Terse on purpose: the footer truncates from the right, and a long
        # description here is paid for by "? Help" falling off the end.
        Binding("ctrl+s", "save", "Save"),
        Binding("ctrl+d", "save_as", "Duplicate"),
        Binding("ctrl+o", "drop_orphans", "Drop orphans"),
        Binding("ctrl+r", "run_with_profile", "Run it"),
        Binding("q", "leave", "Back / Quit", show=False),
        Binding("escape", "leave", "Back / Quit", show=False),
    ]

    def __init__(
        self,
        spec: ViewSpec,
        *,
        config: CircuitryConfig | None = None,
        choices: list[OrchestrationChoice] | None = None,
        root: Path | None = None,
        cwd: Path | None = None,
        name: str | None = None,
        id: str | None = None,
        classes: str | None = None,
    ) -> None:
        super().__init__(spec, name=name, id=id, classes=classes)
        self._config = config if config is not None else _safe_config()
        self._choices: list[OrchestrationChoice] = (
            choices if choices is not None else _safe_choices(root)
        )
        self._cwd = cwd
        #: The folder that the chosen document came in, when it is a library's.
        self._came_in: Path | None = None
        self._choice: OrchestrationChoice | None = None
        self._orch: dict[str, Any] = {}
        self._tree: list[EffectNode] = []
        self._input_fields: list[InputField] = []
        #: What the box of each input says, also when it isn't a value of its type.
        self._input_texts: dict[str, str] = {}
        self._backend_fields: list[BackendField] = []
        #: The steps whose model is being typed: `custom…` is chosen there.
        self._typed_models: set[str] = set()
        #: The entry of the list of profiles that the draft was opened from.
        self._picked = NEW_PROFILE
        #: The names in that list.
        self._listed: list[str] = []
        #: The panels that :meth:`_build` still has to look at.
        self._unbuilt: set[str] = set()
        #: How often the draft was put into the widgets.
        self._times_shown = 0
        #: Rows as they are on the screen; index is the suffix of every row widget id.
        self._rows: list[EffectNode] = []
        #: The widgets of the panels as they are on the screen, ``None`` if none are.
        self._row_widgets: list[_Row] | None = None
        self._input_boxes: list[tuple[InputField, _Box]] | None = None
        self._backend_boxes: list[tuple[BackendField, _Box]] = []
        #: The backend and the fields that these boxes are for.
        self._shown_backend: tuple[str, list[BackendField]] | None = None
        self.draft = ProfileDraft()
        self._status_text = EMPTY_STATE

    # -- composition ---------------------------------------------------------

    def compose_body(self) -> ComposeResult:
        # A widget that is made in here doesn't tell of its first value either.
        with self.prevent(*_CHANGES):
            yield from self._form()

    def _form(self) -> ComposeResult:
        yield Static(self.spec.name, classes="view-title")
        yield Static(self.spec.blurb, classes="view-blurb")

        yield Label("Orchestration", classes="form-label")
        yield _List(
            as_text((choice.option, choice.key) for choice in self._choices),
            prompt="Pick an orchestration",
            id="profile-orchestration",
        )

        yield Label("Profile", classes="form-label")
        yield _List(
            [(NEW_PROFILE, NEW_PROFILE)],
            value=NEW_PROFILE,
            allow_blank=False,
            id="profile-picker",
        )
        yield Label("Name", classes="form-label")
        yield _Box(value=self.draft.name, id="profile-name")

        # The pickers that always exist are composed once and updated in
        # place. Only the panels whose *shape* follows the selected
        # orchestration (inputs, effect rows, backend fields) are remounted.
        yield Static("Run defaults", classes="panel-heading")
        yield Label("Adapter", classes="form-label")
        yield _picker("profile-adapter", [], None)
        yield _custom_box("profile-adapter-custom", "adapter name")
        yield Label("Model", classes="form-label")
        yield _picker("profile-model", [], None)
        yield _custom_box("profile-model-custom", "model name")

        yield Static("Inputs", classes="panel-heading")
        yield Vertical(id="profile-inputs")

        yield Static("Effects", classes="panel-heading")
        yield Vertical(id="profile-effects")

        yield Static("Persistence", classes="panel-heading")
        yield _List(
            as_text(_backend_options(NO_PERSISTENCE)),
            value=NO_PERSISTENCE,
            allow_blank=False,
            id="persistence-backend",
        )
        yield Vertical(id="profile-persistence")

        yield Vertical(id="profile-orphans")

        yield Horizontal(
            _Button("Save", variant="primary", id="profile-save"),
            _Button("Save as…", id="profile-save-as"),
            _Button("Run with this profile", id="profile-run"),
            id="profile-actions",
        )
        yield Static(EMPTY_STATE, id="profile-status", markup=False)
        yield Static(CLEAN_MARK, id="profile-dirty")

    def _on_mount(self, event: Mount) -> None:
        super()._on_mount(event)
        self._show()

    # -- orchestration selection ---------------------------------------------

    def hear(self, message: Message) -> None:
        """Take in what somebody just did to a widget (see :func:`_tell`)."""
        if isinstance(message, Select.Changed):
            self._hear_list(message.select, message.value)
        elif isinstance(message, Input.Changed):
            self._hear_box(message.input, message.value)
        elif isinstance(message, Switch.Changed):
            self._hear_switch(message.switch, message.value)
        elif isinstance(message, Input.Submitted):
            # Enter commits rather than walking off the end of a long form.
            self.action_save()
        elif isinstance(message, Button.Pressed):
            self._hear_button(message.button.id or "")

    def _hear_list(self, select: Select[Any], value: Any) -> None:
        select_id = select.id or ""
        if select_id == "profile-orchestration":
            self._select_orchestration(value)
        elif select_id == "profile-picker":
            self._select_profile(str(value))
        elif select_id == "profile-adapter":
            self._on_default_changed("adapter", value)
        elif select_id == "profile-model":
            self._on_default_changed("model", value)
        elif select_id == "persistence-backend":
            self._select_backend(str(value))
        elif select_id.startswith("fx-provider-"):
            self._on_row_select(select, "provider", value)
        elif select_id.startswith("fx-model-"):
            self._on_row_select(select, "model", value)

    def _select_orchestration(self, value: Any) -> None:
        choice = next((c for c in self._choices if c.key == value), None)
        if choice is None:
            self._close_orchestration()
            self._set_status(EMPTY_STATE)
            return
        try:
            orch = load_orchestration_file(choice.path)
            # The validate-only path: if it does not compile there is no
            # effect tree to pick models for, and saying so beats rendering
            # a tree built from a file the engine would reject.
            from ..core.prompt_files import default_project_root, document_folder

            _document_dir = document_folder(choice.path)
            came_in = cached_library_root(choice.path, runtime=self._config.runtime)
            compile_orchestration(
                orch=orch,
                document_dir=_document_dir,
                confinement_root=came_in or default_project_root(_document_dir),
                trusted=came_in is None or self._config.trust_orchestration_runtime,
            )
        except Exception as exc:
            self._close_orchestration()
            self._set_status(f"{choice.label} does not compile: {exc}", "-failed")
            return

        self._choice = choice
        self._came_in = came_in
        self._orch = orch
        self._tree = build_effect_tree(orch)
        self._input_fields = input_fields(orch)
        self._set_status(_ready_message(choice, self._tree))
        # What was listed until now can still be chosen in this moment, and
        # Textual ends the program for a choice that a list doesn't have.
        self._list_profiles(NEW_PROFILE, also=self._listed)
        self._build_later("profiles", "inputs", "effects", "orphans")
        name = self.draft.name
        if name in self._existing_names():
            # This document's own one. With the draft of the document before it,
            # the next save would put that into this one's file.
            self._adopt(ProfileDraft(), NEW_PROFILE)
            self._select_profile(name)
        else:
            self._show()

    def _close_orchestration(self) -> None:
        self._choice = None
        self._orch = {}
        self._input_fields = []
        self._list_profiles(NEW_PROFILE)
        self._show()
        self._build_later("inputs", "effects")

    def _list_profiles(self, picked: str, *, also: Iterable[str] = ()) -> None:
        """List the profiles this orchestration can already see, on ``picked``."""
        self._listed = sorted({*self._existing_names(), *also})
        self._picked = picked if picked in self._listed else NEW_PROFILE
        _fill(
            self.query_one("#profile-picker", Select),
            [(name, name) for name in (NEW_PROFILE, *self._listed)],
            self._picked,
        )

    # -- profile switching -----------------------------------------------------

    def _select_profile(self, value: str) -> None:
        if value == NEW_PROFILE:
            self._adopt(ProfileDraft(), NEW_PROFILE)
            self._set_status("New profile — nothing overridden yet.")
            return
        try:
            if self._choice is None:
                raise ProfileEditError("pick an orchestration first.")
            draft = load_draft(
                value, orchestration_path=self._choice.path, **self._where_profiles_are()
            )
        except Exception as exc:
            self._set_status(f"Could not open profile {value!r}: {exc}", "-failed")
            self._show_picked()
            return
        self._adopt(draft, value)
        orphans = self.draft.orphans(self._tree)
        if orphans:
            self._set_status(
                f"{value} loaded — {len(orphans)} override"
                f"{'s' if len(orphans) != 1 else ''} no longer exist "
                "(Ctrl-O drops them).",
                "-failed",
            )
        else:
            self._set_status(f"{value} loaded.")

    def _adopt(self, draft: ProfileDraft, picked: str) -> None:
        """Make ``draft`` the working copy, opened from the entry ``picked``."""
        self.draft = draft
        self._picked = picked
        self._show()
        self._build_later("inputs", "effects", "persistence", "orphans")

    # -- showing the draft -----------------------------------------------------

    def _show(self) -> None:
        """Put the draft into every widget there is. None of them tells of it."""
        self._times_shown += 1
        self._input_texts = {
            spec.name: _input_text(self.draft.inputs.get(spec.name))
            for spec in self._input_fields
        }
        self._backend_fields = _backend_fields(self.draft.persistence)
        self._typed_models = set()
        self._show_name()
        self._show_picked()
        self._show_defaults()
        self._show_inputs()
        self._show_rows()
        self._show_persistence()
        self._refresh_dirty()

    def _build_later(self, *panels: str) -> None:
        """Have :meth:`_build` look at ``panels``, on this screen's own turn."""
        if not self._unbuilt:
            self.call_later(self._build)
        self._unbuilt.update(panels)

    async def _build(self) -> None:
        """Rebuild the panels whose shape isn't that of the document any more.

        Whatever is done meanwhile goes into the draft, and marks a panel again
        if it changes its shape.
        """
        while self._unbuilt:
            panel = self._unbuilt.pop()
            if panel == "profiles":
                self._list_profiles(self._picked)
            elif panel == "inputs":
                await self._render_inputs(self._input_fields)
            elif panel == "effects":
                await self._render_tree(self._shown_tree)
            elif panel == "persistence":
                await self._render_persistence()
            else:
                await self._render_orphans()

    def _show_name(self) -> None:
        _put(self.query_one("#profile-name", Input), self.draft.name)

    def _show_picked(self) -> None:
        _put(self.query_one("#profile-picker", Select), self._picked)

    # -- run defaults panel ---------------------------------------------------

    def _show_defaults(self) -> None:
        """Repoint the adapter/model pickers at the draft and this orchestration."""
        models = model_options(self._config, self._orch or None)
        for kind, options, current in (
            ("adapter", adapter_options(self._config), self.draft.adapter),
            ("model", models, self.draft.model),
        ):
            _fill_picker(self.query_one(f"#profile-{kind}", Select), options, current)
            _hide(self.query_one(f"#profile-{kind}-custom", Input))
        backend = self._backend
        _fill(
            self.query_one("#persistence-backend", Select), _backend_options(backend), backend
        )

    def _on_default_changed(self, kind: str, value: Any) -> None:
        box = self.query_one(f"#profile-{kind}-custom", Input)
        setattr(self.draft, kind, self._resolve_picker(box, value))
        self._refresh_dirty()

    def _resolve_picker(self, box: Input, value: Any) -> str | None:
        """Turn a picker value into what the profile should say.

        ``custom…`` reveals the free-text box next to it and hands the field
        over to whatever is typed there; anything else hides the box again.
        """
        if value == CUSTOM:
            box.display = True
            # The list takes the focus back when it closes, which is after this.
            self.call_later(self.call_after_refresh, self._focus_shown, box)
            return box.value.strip() or None
        _hide(box)
        return None if value == NO_OVERRIDE else str(value)

    def _focus_shown(self, box: Input) -> None:
        if box.is_attached and box.display:
            box.focus()

    # -- inputs panel ---------------------------------------------------------

    async def _render_inputs(self, fields: list[InputField]) -> None:
        shown = self._input_boxes
        if shown is not None and [spec for spec, _ in shown] == fields:
            return
        panel = self.query_one("#profile-inputs", Vertical)
        self._input_boxes = None
        await panel.remove_children()
        times_shown = self._times_shown
        boxes: list[tuple[InputField, _Box]] = []
        widgets: list[Widget] = []
        # Never awaited in here: Textual's ``prevent`` holds for every widget of the
        # program, and what somebody does in the meantime would be lost.
        with self.prevent(*_CHANGES):
            for index, spec in enumerate(fields):
                box = _Box(
                    value=self._input_texts.get(spec.name, ""),
                    placeholder=placeholder_for(spec),
                    id=f"pin-{index}",
                )
                box.about = spec.name
                boxes.append((spec, box))
                widgets += [Label(spec.label, classes="form-label", markup=False), box]
        if not widgets:
            widgets = [
                Static("This orchestration declares no inputs.", classes="panel-note")
            ]
        await panel.mount(*widgets)
        self._input_boxes = boxes
        if times_shown != self._times_shown:
            self._show_inputs()

    def _show_inputs(self) -> None:
        for spec, box in self._input_boxes or ():
            _put(box, self._input_texts.get(spec.name, ""))

    def _sync_inputs(self) -> list[str]:
        """Re-derive ``draft.inputs`` from what the boxes say; returns type errors."""
        state, errors = build_initial_state(self._input_fields, self._input_texts)
        # Only what was actually typed belongs in the profile: an untouched
        # optional field must not bake its declared default into the file.
        typed = {name for name, text in self._input_texts.items() if text.strip()}
        self.draft.inputs = {k: v for k, v in state.items() if k in typed}
        return [message for name, message in errors.items() if name in typed]

    # -- effect tree ----------------------------------------------------------

    @property
    def _shown_tree(self) -> list[EffectNode]:
        """The tree of the open document; there is none without one."""
        return self._tree if self._choice is not None else []

    async def _render_tree(self, tree: list[EffectNode]) -> None:
        if self._row_widgets is not None and self._rows == tree:
            return
        panel = self.query_one("#profile-effects", Vertical)
        self._row_widgets = None
        self._rows = []
        await panel.remove_children()
        times_shown = self._times_shown
        providers = adapter_options(self._config)
        models = model_options(self._config, self._orch or None)
        rows: list[_Row] = []
        widgets: list[Widget] = []
        with self.prevent(*_CHANGES):
            for index, node in enumerate(tree):
                if node.kind == "group":
                    widgets.append(
                        Static(node.row_label(), classes="row-group", markup=False)
                    )
                    continue
                typed = node.path in self._typed_models
                override = self.draft.override(node.path)
                row = _row(index, node, override, providers, models, typed=typed)
                row_class = "row-condition" if node.kind == "condition" else ""
                if node.is_reflector:
                    row_class = "row-reflector"
                rows.append(row)
                widgets.append(
                    Horizontal(
                        Static(node.row_label(), markup=False),
                        row.provider,
                        row.model,
                        row.custom,
                        row.enabled,
                        classes=f"effect-row {row_class}".strip(),
                        id=f"fx-row-{index}",
                    )
                )
        await panel.mount(*(widgets or [Static(NO_EFFECTS, classes="panel-note")]))
        self._rows = list(tree)
        self._row_widgets = rows
        if times_shown != self._times_shown:
            self._show_rows()

    def _show_rows(self) -> None:
        providers = adapter_options(self._config)
        models = model_options(self._config, self._orch or None)
        for row in self._row_widgets or ():
            override = self.draft.override(row.node.path)
            _fill_picker(row.provider, providers, override.provider, custom=False)
            if row.node.path in self._typed_models:
                _fill_picker(row.model, models, CUSTOM)
                _put(row.custom, override.model or "")
            else:
                _fill_picker(row.model, models, override.model)
                _hide(row.custom)
            _put(row.enabled, override.enabled is not False)

    def _on_row_select(self, select: Select[Any], kind: str, value: Any) -> None:
        node = self._node_of(select)
        if node is None or select.parent is None:
            return
        if kind == "provider":
            self.draft.set_provider(
                node.path, None if value == NO_OVERRIDE else str(value)
            )
        else:
            if value == CUSTOM:
                self._typed_models.add(node.path)
            else:
                self._typed_models.discard(node.path)
            box = select.parent.query_one(Input)
            self.draft.set_model(node.path, self._resolve_picker(box, value))
        self._refresh_dirty()

    def _hear_switch(self, switch: Switch, value: bool) -> None:
        node = self._node_of(switch)
        if node is None:
            return
        if node.kind == "condition":
            # The engine's rule, in the engine's words — springing the switch
            # back is the only part of this the view decides.
            _put(switch, True)
            self._set_status(
                condition_refusal(node.path, profile_name=self.draft.name), "-failed"
            )
            return
        self.draft.set_enabled(node.path, value)
        self._refresh_dirty()
        if not value and node.is_container:
            self._set_status(
                f"{node.path} disabled — its whole subtree is skipped for this run."
            )

    def _node_of(self, widget: Any) -> EffectNode | None:
        """The step of the open document that a row's widget is for.

        ``None`` for a row of the document before, if this one has no such step:
        those rows stay until :meth:`_build` gets to them.
        """
        about = getattr(widget, "about", None)
        if not isinstance(about, EffectNode):
            return None
        return next(
            (
                node
                for node in self._shown_tree
                if (node.path, node.kind) == (about.path, about.kind)
            ),
            None,
        )

    # -- persistence panel -----------------------------------------------------

    @property
    def _backend(self) -> str:
        persistence = self.draft.persistence
        return persistence.backend if persistence is not None else NO_PERSISTENCE

    async def _render_persistence(self) -> None:
        """One labelled box per key the selected backend reads."""
        fields = self._backend_fields
        shown = (self._backend, fields)
        if self._shown_backend == shown:
            return
        panel = self.query_one("#profile-persistence", Vertical)
        self._shown_backend = None
        self._backend_boxes = []
        await panel.remove_children()
        times_shown = self._times_shown
        boxes: list[tuple[BackendField, _Box]] = []
        widgets: list[Widget] = []
        with self.prevent(*_CHANGES):
            for spec_field in fields:
                box = _Box(
                    value=self._backend_text(spec_field.key),
                    placeholder=spec_field.placeholder,
                    id=f"pers-{spec_field.key}",
                )
                box.about = spec_field.key
                boxes.append((spec_field, box))
                widgets += [
                    Label(
                        f"{spec_field.label}{' *' if spec_field.required else ''}",
                        classes="form-label",
                        markup=False,
                    ),
                    box,
                ]
        if shown[0] == NO_PERSISTENCE:
            widgets = [
                Static(
                    "This profile leaves persistence to the orchestration or "
                    "config.",
                    classes="panel-note",
                )
            ]
        await panel.mount(*widgets)
        self._backend_boxes = boxes
        self._shown_backend = shown
        if times_shown != self._times_shown:
            self._show_persistence()

    def _backend_text(self, key: str) -> str:
        persistence = self.draft.persistence
        return persistence.values.get(key, "") if persistence is not None else ""

    def _show_persistence(self) -> None:
        for spec_field, box in self._backend_boxes:
            _put(box, self._backend_text(spec_field.key))

    def _select_backend(self, value: str) -> None:
        current = self.draft.persistence
        if value == NO_PERSISTENCE:
            self.draft.persistence = None
        else:
            spec = backend_by_name(value)
            declared = {f.key for f in spec.fields} if spec is not None else set()
            keep = current.values if current is not None else {}
            # Backends take disjoint keys; carrying a Mongo URI over into a
            # sqlite block would write a chimera the loader passes straight
            # through to the driver.
            self.draft.persistence = PersistenceDraft(
                backend=value,
                values={k: v for k, v in keep.items() if k in declared},
            )
        self._backend_fields = _backend_fields(self.draft.persistence)
        # The boxes stay as they are if it is the one before the last again.
        self._show_persistence()
        self._build_later("persistence")
        self._refresh_dirty()

    def _set_backend_value(self, key: str, text: str) -> None:
        current = self.draft.persistence
        if current is None or key not in {f.key for f in self._backend_fields}:
            return  # A box of the backend before, which goes when `_build` gets to it.
        values = {k: v for k, v in current.values.items() if k != key}
        if text:
            values[key] = text
        self.draft.persistence = PersistenceDraft(
            backend=current.backend, values=values, enabled=current.enabled
        )

    # -- orphans ---------------------------------------------------------------

    async def _render_orphans(self) -> None:
        panel = self.query_one("#profile-orphans", Vertical)
        await panel.remove_children()
        orphans = self.draft.orphans(self._tree)
        if not orphans:
            return
        await panel.mount(Static("Orphan overrides", classes="panel-heading"))
        await panel.mount(
            Static(
                "\n".join(f"  {path} — no such effect any more" for path in orphans),
                classes="orphan-row",
                markup=False,
            )
        )
        await panel.mount(
            Static("Ctrl-O removes all of them.", classes="panel-note")
        )

    def action_drop_orphans(self) -> None:
        dropped = self.draft.drop_orphans(self._tree)
        if not dropped:
            self._set_status("No orphan overrides to drop.")
            return
        self._build_later("orphans")
        self._refresh_dirty()
        self._set_status(
            f"Dropped {len(dropped)} orphan override"
            f"{'s' if len(dropped) != 1 else ''}: {', '.join(dropped)}."
        )

    # -- text boxes -------------------------------------------------------------

    def _hear_box(self, box: Input, value: str) -> None:
        widget_id = box.id or ""
        text = value.strip()
        about = getattr(box, "about", None)
        if widget_id == "profile-name":
            self.draft.name = text
        elif widget_id in ("profile-adapter-custom", "profile-model-custom"):
            kind = "adapter" if "adapter" in widget_id else "model"
            setattr(self.draft, kind, text or None)
        elif widget_id.startswith("fx-custom-"):
            node = self._node_of(box)
            if node is not None:
                self.draft.set_model(node.path, text or None)
        elif widget_id.startswith("pin-") and about in self._input_texts:
            self._input_texts[about] = value
            self._sync_inputs()
        elif widget_id.startswith("pers-") and isinstance(about, str):
            self._set_backend_value(about, text)
        self._refresh_dirty()

    # -- actions ----------------------------------------------------------------

    def _hear_button(self, button_id: str) -> None:
        if button_id == "profile-save":
            self.action_save()
        elif button_id == "profile-save-as":
            self.action_save_as()
        elif button_id == "profile-run":
            self.action_run_with_profile()

    def action_save(self) -> Path | None:
        """Validate the draft and write it next to the orchestration, or for a
        library's document where the user is."""
        if self._choice is None:
            self._set_status("Pick an orchestration first.", "-failed")
            return None
        input_errors = self._sync_inputs()
        problems = [*input_errors, *self.draft.problems(self._orch)]
        orphans = self.draft.orphans(self._tree)
        if orphans:
            problems.append(
                f"orphan override(s) {', '.join(orphans)} — Ctrl-O drops them."
            )
        folder = profile_dir_for(self._choice.path, **self._where_profiles_are())
        if folder is None:
            problems.append(
                "This came from a library, and so did the folder you are in: "
                "start cof tui in one of yours to save a profile for it."
            )
        if folder is None or problems:
            self._set_status(problems[0], "-failed")
            return None
        try:
            path = self.draft.save(folder)
        except OSError as exc:
            self._set_status(f"Could not write the profile: {exc}", "-failed")
            return None
        self._list_profiles(self.draft.name)
        self._refresh_dirty()
        self._set_status(
            f"Saved {path} — cof run {self._choice.label} "
            f"--profile {self.draft.name}",
            "-done",
        )
        return path

    def action_save_as(self) -> None:
        """Duplicate the draft under a new name, ready to be edited and saved."""
        base = self.draft.name or DEFAULT_PROFILE_NAME
        self.draft = self.draft.duplicate(_next_name(base, self._existing_names()))
        self._show_name()
        self._refresh_dirty()
        self._set_status(
            f"Duplicated as {self.draft.name} — rename it and press Ctrl-S to save."
        )
        self.query_one("#profile-name", Input).focus()

    def action_run_with_profile(self) -> None:
        """Save if needed, then hand orchestration + profile to the Run view."""
        if self._choice is None:
            self._set_status("Pick an orchestration first.", "-failed")
            return
        if self.draft.dirty and self.action_save() is None:
            return
        launch = getattr(self.app, "launch_run", None)
        if not callable(launch):  # pragma: no cover - only a stub app lacks it
            self._set_status("This app has no Run view to hand off to.", "-failed")
            return
        launch(
            self._choice.path,
            profile=self.draft.name,
            trust_document=self._choice.source == "local",
        )

    def action_leave(self) -> None:
        """``q``/``Esc``, but never silently over the top of unsaved edits."""
        self.confirm_leave(self._leave)

    def _leave(self) -> None:
        back = getattr(self.app, "action_back_or_quit", None)
        if callable(back):
            back()

    def confirm_leave(self, proceed: Any) -> None:
        """Screen guard hook — see :meth:`CircuitryScreen.confirm_leave`."""
        if not self.draft.dirty:
            proceed()
            return

        def _answer(discard: bool | None) -> None:
            if discard:
                self.draft.mark_clean()
                proceed()

        self.app.push_screen(ConfirmDiscard(self.draft.name or "This profile"), _answer)

    # -- status ------------------------------------------------------------------

    def _where_profiles_are(self) -> dict[str, Any]:
        """For a document that came from a library, a run looks elsewhere."""
        return {"cwd": self._cwd, "came_in": self._came_in, "runtime": self._config.runtime}

    def _existing_names(self) -> set[str]:
        if self._choice is None:
            return set()
        found = discover_profiles(self._choice.path, **self._where_profiles_are())
        return {name for name, _ in found}

    def _refresh_dirty(self) -> None:
        mark = DIRTY_MARK if self.draft.dirty else CLEAN_MARK
        self.query_one("#profile-dirty", Static).update(f"{self.draft.name}  {mark}")

    def _set_status(self, text: str, state_class: str = "") -> None:
        status = self.query_one("#profile-status", Static)
        status.remove_class("-failed", "-done")
        if state_class:
            status.add_class(state_class)
        status.update(text)
        self._status_text = text

    @property
    def status_text(self) -> str:
        """The status line as plain text (used by tests)."""
        return self._status_text


# -- widget helpers ------------------------------------------------------------


def _picker_options(
    options: list[str], current: str | None, *, custom: bool = True
) -> list[tuple[str, str]]:
    """Known values, bracketed by the "leave it alone" and "type it" sentinels.

    A value the config does not enumerate — a model only this profile names —
    is folded in rather than silently reset to the default. That is the
    free-text fallback surviving a reload. ``custom=False`` for pickers with
    no free-text box beside them, so the sentinel can never be saved as a
    literal value.
    """
    values = [
        (f"{NO_OVERRIDE} default", NO_OVERRIDE),
        *((value, value) for value in options),
    ]
    if custom:
        values.append((CUSTOM, CUSTOM))
    if current and current not in {value for _, value in values}:
        values.insert(len(options) + 1, (current, current))
    return values


def _picker(
    widget_id: str, options: list[str], current: str | None, *, custom: bool = True
) -> _List:
    return _List(
        as_text(_picker_options(options, current, custom=custom)),
        value=current or NO_OVERRIDE,
        allow_blank=False,
        id=widget_id,
    )


def _put(widget: Select[str] | Input | Switch, value: Any) -> None:
    """Give ``widget`` a value that nobody chose, so it doesn't tell of it."""
    with widget.prevent(*_CHANGES):
        widget.value = value


def _fill(select: Select[str], options: list[tuple[str, str]], value: str) -> None:
    """Give ``select`` other entries. Textual picks the first one, then we ours."""
    with select.prevent(*_CHANGES):
        select.set_options(as_text(options))
        select.value = value


def _fill_picker(
    select: Select[str], options: list[str], current: str | None, *, custom: bool = True
) -> None:
    """Repoint an already-mounted picker without remounting it."""
    _fill(select, _picker_options(options, current, custom=custom), current or NO_OVERRIDE)


def _hide(box: Input) -> None:
    box.display = False
    _put(box, "")


def _backend_options(current: str) -> list[tuple[str, str]]:
    """The backends, and the one that the file names if it isn't one of these
    (``sqlite3`` is an alias that a run knows)."""
    options = [
        (NO_PERSISTENCE, NO_PERSISTENCE),
        *((f"{spec.name} — {spec.blurb}", spec.name) for spec in BACKENDS),
    ]
    if current not in {value for _, value in options}:
        options.append((current, current))
    return options


def _custom_box(widget_id: str, placeholder: str) -> _Box:
    box = _Box(value="", placeholder=placeholder, id=widget_id)
    # Only revealed by choosing "custom…"; an enumerated value keeps it out
    # of the way, because the picker is already showing it.
    box.display = False
    return box


def _row(
    index: int,
    node: EffectNode,
    override: EffectOverride,
    providers: list[str],
    models: list[str],
    *,
    typed: bool,
) -> _Row:
    """The provider picker, model picker, free-text box and toggle for a row."""
    # The provider picker has no free-text box beside it: adapter names come
    # from a closed registry, and an unenumerated one is folded in by
    # ``_picker_options`` anyway.
    row = _Row(
        node,
        _picker(f"fx-provider-{index}", providers, override.provider, custom=False),
        _picker(f"fx-model-{index}", models, CUSTOM if typed else override.model),
        _custom_box(f"fx-custom-{index}", "model name"),
        _Switch(value=override.enabled is not False, id=f"fx-enabled-{index}"),
    )
    if typed:
        row.custom.value = override.model or ""
        row.custom.display = True
    row.provider.disabled = row.model.disabled = node.kind == "condition"
    for widget in (row.provider, row.model, row.custom, row.enabled):
        widget.about = node
    return row


def _backend_fields(current: PersistenceDraft | None) -> list[BackendField]:
    """The selected backend's fields, plus any extra keys the file carries."""
    if current is None:
        return []
    spec = backend_by_name(current.backend)
    fields = list(spec.fields) if spec is not None else []
    declared = {f.key for f in fields}
    for key in sorted(current.values):
        if key not in declared:
            # e.g. sqlite's `db_path` alias, or a key a newer engine accepts.
            fields.append(BackendField(key, key, placeholder="passed through"))
    return fields


def _index_of(widget_id: str) -> int:
    try:
        return int(widget_id.rsplit("-", 1)[-1])
    except ValueError:  # pragma: no cover - ids are generated, not typed
        return -1


def _input_text(value: Any) -> str:
    if value is None:
        return ""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float, str)):
        return str(value)
    import json

    return json.dumps(value, ensure_ascii=False)


def _next_name(base: str, taken: set[str]) -> str:
    """``fast`` → ``fast-copy`` → ``fast-copy-2`` …"""
    candidate = f"{base}-copy"
    if candidate not in taken:
        return candidate
    counter = 2
    while f"{candidate}-{counter}" in taken:
        counter += 1
    return f"{candidate}-{counter}"


def _ready_message(choice: OrchestrationChoice, tree: list[EffectNode]) -> str:
    overridable = sum(1 for node in tree if node.overridable)
    return (
        f"{choice.label} — {overridable} overridable effect"
        f"{'s' if overridable != 1 else ''}."
    )


def _safe_config() -> CircuitryConfig:
    try:
        return resolve_config()
    except Exception:
        return CircuitryConfig()


def _safe_choices(root: Path | None) -> list[OrchestrationChoice]:
    try:
        return discover_orchestrations(root)
    except Exception:
        return []
