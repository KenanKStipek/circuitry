"""Shared Textual test harness for the TUI suite.

Four fixtures for plain test functions (the repo has no async plugin — the
event loop is owned by the harness, not the test):

``run_app``
    Drive a Textual pilot from a plain test function and get whatever your
    scenario returns.
``render``
    Boot the app at a given size, optionally press some keys, and get the
    rendered frame back as text.
``capture_frame``
    Read the frame from inside a scenario: ``await capture_frame(pilot)``.
    It waits for the footer's keys, which ``pilot.pause()`` does not.
``snapshot``
    Compare rendered text against a file in ``tests/tui/__snapshots__``.
    Set ``CIRCUITRY_SNAPSHOT_UPDATE=1`` to (re)write the files; a missing
    snapshot is a failure otherwise, so CI never passes on an empty record.

Usage::

    def test_number_key_opens_a_view(run_app):
        async def scenario(pilot):
            await pilot.press("2")
            await pilot.pause()
            return pilot.app.current_view().slug

        assert run_app(scenario) == "run"

    def test_home_is_stable(render, snapshot):
        snapshot.assert_match(render(size=(80, 24)), "home-80x24")

    def test_tiny_terminal_still_renders(render):
        assert render(size=(10, 4))  # no exception, non-empty frame

Pass ``app=...`` to any of them to drive a subclass or a pre-configured app
instead of a default :class:`CircuitryApp`.
"""

from __future__ import annotations

import asyncio
import os
from collections.abc import Awaitable, Callable, Iterable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, TypeVar

import pytest

pytest.importorskip("textual")

from textual.app import App
from textual.pilot import Pilot
from textual.screen import Screen
from textual.widgets import Footer

from circuitry.tui.app import CircuitryApp

T = TypeVar("T")

#: Default terminal size for pilot runs — comfortably above every breakpoint.
DEFAULT_SIZE = (80, 24)

SNAPSHOT_DIR = Path(__file__).parent / "__snapshots__"
SNAPSHOT_UPDATE_ENV = "CIRCUITRY_SNAPSHOT_UPDATE"


#: How long :func:`settled_frame` waits for the footer: 500 steps of 10 ms.
SETTLE_STEP = 0.01
SETTLE_TRIES = 500


def screen_text(app: App[Any]) -> str:
    """Render the app's current frame to plain text, without waiting.

    The one place that touches Textual's compositor, so a future API change
    is a single-line fix for the whole suite. ``_compositor`` is private, but
    Textual has no public way to read a frame as text. Tests read frames
    through :func:`settled_frame`.
    """
    strips = app.screen._compositor.render_strips()
    return "\n".join(strip.text for strip in strips)


def _screens_in_frame(app: App[Any]) -> list[Screen[Any]]:
    """The current screen, and those that show through its background."""
    screens: list[Screen[Any]] = []
    for screen in reversed(app.screen_stack):
        screens.append(screen)
        if screen.styles.background.a >= 1:
            break
    return screens


def _footer_is_drawn(footer: Footer, rows: list[str]) -> bool:
    """Whether ``rows`` shows ``footer`` with the keys its screen has now."""
    keys = [key for key in footer.query("FooterKey") if not key.has_class("-command-palette")]
    bindings = [active.binding for active in footer.screen.active_bindings.values()]
    if {key.action for key in keys} != {b.action for b in bindings if b.show}:
        return False

    top = footer.app.screen
    for key in keys:
        if not key.region:
            return False  # composed, but not laid out yet
        area = key.content_region
        for x, char in enumerate(key.render().plain, start=area.x):
            if not footer.region.contains(x, area.y):
                continue  # past the footer's right edge
            # On the current screen the key itself is at this cell; a key of a
            # screen below shows where the current screen has no widget.
            owner = key if footer.screen is top else top
            if top.get_widget_at(x, area.y)[0] is owner and rows[area.y][x] != char:
                return False
    return True


async def settled_frame(pilot: Pilot[Any], *, tries: int = SETTLE_TRIES) -> str:
    """Wait until every displayed footer has drawn its keys; return the frame.

    ``Footer`` rebuilds its keys one screen refresh after the bindings change,
    and ``pilot.pause()`` does not wait for that refresh, so a frame read right
    after it can have a blank or an outdated key line.
    """
    app = pilot.app
    for attempt in range(tries):
        if attempt:
            await pilot.pause(SETTLE_STEP)
        frame = screen_text(app)
        rows = frame.split("\n")
        footers = [
            footer
            for screen in _screens_in_frame(app)
            for footer in screen.query(Footer)
            if footer.display
        ]
        late = [footer for footer in footers if not _footer_is_drawn(footer, rows)]
        if not late:
            return frame
    raise AssertionError(
        f"{late[0]!r} on {late[0].screen!r} did not draw its keys in {tries} tries; "
        f"the frame's last row is {rows[-1]!r}"
    )


@pytest.fixture
def capture_frame() -> Callable[[Pilot[Any]], Awaitable[str]]:
    """Return :func:`settled_frame`, for rendering mid-scenario.

    Usage::

        def test_frame(run_app, capture_frame):
            async def scenario(pilot):
                await pilot.resize_terminal(10, 4)
                await pilot.pause()
                return await capture_frame(pilot)

            assert run_app(scenario).count("\\n") == 3
    """
    return settled_frame


@pytest.fixture
def run_app() -> Callable[..., Any]:
    """Return a runner that drives ``scenario(pilot)`` inside a live app."""

    def _run(
        scenario: Callable[[Pilot[Any]], Awaitable[T]],
        *,
        app: App[Any] | None = None,
        size: tuple[int, int] = DEFAULT_SIZE,
    ) -> T:
        async def _drive() -> T:
            application = app if app is not None else CircuitryApp()
            async with application.run_test(size=size) as pilot:
                await pilot.pause()
                return await scenario(pilot)

        return asyncio.run(_drive())

    return _run


@pytest.fixture
def render(run_app: Callable[..., Any]) -> Callable[..., str]:
    """Return a helper that renders the app (after optional keypresses)."""

    def _render(
        *,
        app: App[Any] | None = None,
        size: tuple[int, int] = DEFAULT_SIZE,
        keys: Sequence[str] = (),
        resizes: Iterable[tuple[int, int]] = (),
    ) -> str:
        async def _scenario(pilot: Pilot[Any]) -> str:
            for key in keys:
                await pilot.press(key)
                await pilot.pause()
            for width, height in resizes:
                await pilot.resize_terminal(width, height)
                await pilot.pause()
            return await settled_frame(pilot)

        return str(run_app(_scenario, app=app, size=size))

    return _render


@dataclass(frozen=True)
class Snapshot:
    """Text snapshot comparison rooted at ``tests/tui/__snapshots__``."""

    directory: Path
    update: bool

    def path(self, name: str) -> Path:
        return self.directory / f"{name}.txt"

    def assert_match(self, text: str, name: str) -> None:
        """Compare ``text`` with the stored snapshot ``name``."""
        path = self.path(name)
        payload = text if text.endswith("\n") else text + "\n"
        if self.update:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(payload, encoding="utf-8")
            return
        if not path.exists():
            pytest.fail(
                f"missing snapshot {path.name}; record it with "
                f"{SNAPSHOT_UPDATE_ENV}=1 pytest tests/tui"
            )
        expected = path.read_text(encoding="utf-8")
        assert payload == expected, (
            f"snapshot {name} changed; re-record with "
            f"{SNAPSHOT_UPDATE_ENV}=1 pytest tests/tui if this is intended"
        )


@pytest.fixture
def snapshot() -> Snapshot:
    """Snapshot comparator; set ``CIRCUITRY_SNAPSHOT_UPDATE=1`` to re-record."""
    return Snapshot(SNAPSHOT_DIR, os.environ.get(SNAPSHOT_UPDATE_ENV) == "1")
