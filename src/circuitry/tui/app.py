"""The Circuitry Textual application — the shell every view plugs into.

Responsibilities that live here and nowhere else: the screen stack and the
navigation on top of it (number keys, Tab, ``q``/Esc back-then-quit, Ctrl-C
always quits), moving the keyboard around inside a screen, the ``?`` help
overlay, and the CSS breakpoints that keep the chrome renderable in a tiny
terminal. Views themselves live in :mod:`circuitry.tui.screens`.

Tab belongs to the *views*, not to the focus ring — which leaves a screen's
own widgets with no way to hand the keyboard on. Ctrl-N and Ctrl-B do that
job: they are the only reason every dropdown, box and button in this app is
reachable without a mouse, so they are declared here alongside Tab rather
than left to whichever screen happens to notice it needs them.

Importing this module requires the ``tui`` extra — go through
:mod:`circuitry.tui` instead.
"""

from __future__ import annotations

from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Any, ClassVar

from rich.segment import Segment
from textual.app import App
from textual.binding import Binding, BindingType
from textual.color import Color
from textual.filter import LineFilter
from textual.screen import Screen

from ..output import without_controls
from .help import HelpOverlay, binding_rows
from .inspector import StateStore
from .screens import VIEWS, CircuitryScreen, HomeScreen, ViewScreen, ViewSpec

__all__ = ["PLANNED_VIEWS", "VIEWS", "CircuitryApp"]

#: Legacy view listing kept for callers that only need names and blurbs.
PLANNED_VIEWS: tuple[tuple[str, str], ...] = tuple((spec.name, spec.blurb) for spec in VIEWS)


class _OnlyText(LineFilter):
    """Every line a widget draws, as text that a terminal only shows
    (:func:`circuitry.output.without_controls`)."""

    def apply(self, segments: list[Segment], background: Color) -> list[Segment]:
        return [
            each if each.control else each._replace(text=without_controls(each.text))
            for each in segments
        ]


class CircuitryApp(App[None]):
    """Minimal Textual shell for the `cof` TUI."""

    TITLE = "Circuitry"
    SUB_TITLE = "cof"

    #: Set by :meth:`launch_run` — the orchestration the Run view should pick
    #: up when it opens. ``None`` when the user navigated there themselves.
    pending_run: Path | None = None

    #: Set alongside :attr:`pending_run` when the hand-off carries a named
    #: profile (the Profile view's "run with this profile").
    pending_profile: str | None = None

    #: Set alongside :attr:`pending_run` — whether the handed-off document
    #: should be trusted, decided by whoever calls :meth:`launch_run` rather
    #: than inferred from where Run's own picker thinks the path lives.
    pending_trust: bool = False

    #: Set alongside :attr:`pending_run` — whether it resolved from a remote
    #: (refreshable, e.g. github) library source run by bare name, so Run
    #: applies the same capability consent gate (#275) `cof run` does for one
    #: (#334). Only the Library view's "run this entry" sets this; Run's own
    #: picker (bundled curation + local files) never reaches one directly.
    pending_remote_library_source: bool = False

    def __init__(self, **kwargs: Any) -> None:
        super().__init__(**kwargs)
        self._only_text = _OnlyText()
        #: State published by whatever run is in flight, read by the Runs
        #: view. Owned by the app rather than a screen because a run
        #: outlives the screen it was launched from — views replace one
        #: another, and switching away must not stop the inspector
        #: following the run.
        self.run_states = StateStore()

    def get_line_filters(self) -> Sequence[LineFilter]:
        return [self._only_text, *super().get_line_filters()]

    CSS = """
    CircuitryScreen #body {
        height: 1fr;
        padding: 1 2;
    }

    CircuitryScreen.-compact #body {
        padding: 0 1;
    }

    CircuitryScreen.-tiny #body {
        padding: 0;
    }

    /* A 4-row terminal has no rows to spare for chrome. */
    CircuitryScreen.-tiny #chrome-header,
    CircuitryScreen.-tiny #chrome-footer {
        display: none;
    }

    #home-title {
        text-style: bold;
        color: $accent;
    }

    #home-tagline {
        color: $text-muted;
        margin-bottom: 1;
    }

    CircuitryScreen.-compact #home-tagline {
        display: none;
    }

    #home-views {
        border: round $panel;
        height: auto;
    }

    /* A row must fill the list, not hug its text — otherwise it never learns
       how much room it has and ellipsising it is guesswork. */
    #home-views ViewRow {
        width: 1fr;
    }

    CircuitryScreen.-compact #home-views {
        border: none;
    }

    .view-title {
        text-style: bold;
        color: $accent;
    }

    .view-blurb {
        margin-bottom: 1;
    }

    CircuitryScreen.-compact .view-blurb {
        margin-bottom: 0;
    }

    .view-note {
        color: $text-muted;
    }
    """

    # Declaration order is the order the help overlay lists them in, so the
    # view keys lead. Priority is needed where a screen-level binding would
    # otherwise win: Ctrl-C (copy) and Tab/Shift+Tab (focus cycling).
    #
    # Ctrl-N / Ctrl-B are deliberately *not* priority: they are plain control
    # characters no widget in this app claims, and leaving them non-priority
    # means a widget that one day wants them can still have them.
    BINDINGS: ClassVar[list[BindingType]] = [
        *(
            Binding(spec.key, f"show_view('{spec.slug}')", spec.name, show=False)
            for spec in VIEWS
        ),
        # Tab is off the footer, not out of the app: it is the least
        # surprising key in any TUI, and the fifteen cells it was spending
        # there are worth more to "? Help" on a screen with six bindings.
        Binding("tab", "next_view", "Next view", show=False, priority=True),
        Binding("shift+tab", "previous_view", "Previous view", show=False, priority=True),
        Binding("ctrl+n", "focus_next", "Next field"),
        Binding("ctrl+b", "focus_previous", "Previous field", show=False),
        Binding("question_mark", "help", "Help", key_display="?"),
        Binding("q", "back_or_quit", "Back / Quit"),
        Binding("escape", "back_or_quit", "Back / Quit", show=False),
        Binding("ctrl+c", "quit", "Quit", show=False, priority=True),
        # Textual binds Ctrl-Q itself, but not at priority. Declaring it
        # here keeps every key that can end the session in one list and
        # makes the two of them behave alike — both get out, always.
        Binding("ctrl+q", "quit", "Quit", show=False, priority=True),
    ]

    def get_default_screen(self) -> HomeScreen:
        """Home is the bottom of the screen stack; every view stacks on it."""
        return HomeScreen(id="home")

    # -- screen stack helpers ------------------------------------------------

    @property
    def help_is_open(self) -> bool:
        """True when the help overlay is the top screen."""
        return isinstance(self.screen_stack[-1], HelpOverlay)

    def base_screen(self) -> Screen[None]:
        """The topmost screen that is not the help overlay."""
        for screen in reversed(self.screen_stack):
            if not isinstance(screen, HelpOverlay):
                return screen
        return self.screen_stack[0]

    def current_view(self) -> ViewSpec | None:
        """The view currently on screen, or ``None`` when home is showing."""
        screen = self.base_screen()
        return screen.spec if isinstance(screen, ViewScreen) else None

    def close_help(self) -> bool:
        """Dismiss the help overlay if it is open. Returns whether it was."""
        if not self.help_is_open:
            return False
        self.pop_screen()
        return True

    def leaving(self, proceed: Callable[[], None]) -> None:
        """Let the current screen gate a navigation away from itself.

        Every route off a screen — number keys, ``Tab``, ``q``/``Esc`` — funnels
        through here, so a screen holding unsaved work only has to override
        :meth:`CircuitryScreen.confirm_leave` once. Anything that is not one of
        ours (a modal, say) has no say and the navigation just happens.
        """
        screen = self.base_screen()
        if isinstance(screen, CircuitryScreen):
            screen.confirm_leave(proceed)
        else:
            proceed()

    # -- navigation ----------------------------------------------------------

    def show_view(self, spec: ViewSpec) -> None:
        """Bring ``spec``'s screen to the front, replacing any current view."""
        self.close_help()
        current = self.current_view()
        if current is None:
            self.push_screen(spec.build())
            return
        if current.slug == spec.slug:
            return
        # The screen being left gets the last word — see
        # ``CircuitryScreen.confirm_leave``. Default is to proceed at once.
        def _switch() -> None:
            self.switch_screen(spec.build())

        self.leaving(_switch)

    def launch_run(
        self,
        path: Path,
        *,
        profile: str | None = None,
        trust_document: bool,
        remote_library_source: bool = False,
    ) -> None:
        """Hand a saved orchestration — and optionally a profile — to Run.

        The Chat view's "run it now", the Profile view's "run with this
        profile" and the Run view are separate stories, so the hand-off is a
        value on the app rather than a call into a screen that may still be a
        placeholder: Run reads ``app.pending_run`` / ``app.pending_profile`` /
        ``app.pending_trust`` / ``app.pending_remote_library_source`` on mount
        and needs nothing from here.

        ``trust_document`` is required rather than defaulted so every caller
        states its own answer instead of inheriting one meant for a
        different source — see issue #283. ``remote_library_source`` defaults
        to False since only the Library view's hand-off can ever be True.
        """
        self.pending_run = path
        self.pending_profile = profile
        self.pending_trust = trust_document
        self.pending_remote_library_source = remote_library_source
        for spec in VIEWS:
            if spec.slug == "run":
                self.show_view(spec)
                return

    def show_home(self) -> None:
        """Return to the home screen, dropping any view on top of it."""
        self.close_help()
        if len(self.screen_stack) > 1:
            self.leaving(self._pop_to_home)

    def _pop_to_home(self) -> None:
        while len(self.screen_stack) > 1:
            self.pop_screen()

    def _cycle_view(self, step: int) -> None:
        order: list[ViewSpec | None] = [None, *VIEWS]
        index = order.index(self.current_view())
        target = order[(index + step) % len(order)]
        if target is None:
            self.show_home()
        else:
            self.show_view(target)

    # -- actions -------------------------------------------------------------

    def action_show_view(self, slug: str) -> None:
        """Open the view with this slug (bound to the number keys)."""
        for spec in VIEWS:
            if spec.slug == slug:
                self.show_view(spec)
                return

    def action_next_view(self) -> None:
        self._cycle_view(1)

    def action_previous_view(self) -> None:
        self._cycle_view(-1)

    def action_back_or_quit(self) -> None:
        """Close help, else go back to home, else quit.

        One key that always means "get me out of here", with quitting only
        ever one level deep so it is never a surprise.
        """
        if self.close_help():
            return
        if self.current_view() is not None:
            self.show_home()
            return
        self.exit()

    def action_help(self) -> None:
        """Toggle the help overlay for the screen underneath."""
        if self.close_help():
            return
        screen = self.base_screen()
        heading = getattr(screen, "sub_title", "") or "Circuitry"
        self.push_screen(HelpOverlay(binding_rows(self), title=f"Keys — {heading}"))
