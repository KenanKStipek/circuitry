"""Textual pilot smoke test: the app boots, renders home, and quits."""

from __future__ import annotations

import asyncio

import pytest

pytest.importorskip("textual")

from textual.widgets import ListView, Static

from circuitry.tui.app import PLANNED_VIEWS, CircuitryApp


def test_home_renders_every_planned_view() -> None:
    async def _drive() -> str:
        app = CircuitryApp()
        async with app.run_test() as pilot:
            await pilot.pause()
            views = app.query_one("#home-views", ListView)
            assert len(views.children) == len(PLANNED_VIEWS)
            return "\n".join(str(item.render()) for item in views.query("Label"))

    rendered = asyncio.run(_drive())
    for name, blurb in PLANNED_VIEWS:
        assert name in rendered
        assert blurb in rendered


def test_q_quits_cleanly() -> None:
    async def _drive() -> CircuitryApp:
        app = CircuitryApp()
        async with app.run_test() as pilot:
            await pilot.pause()
            assert app.is_running
            await pilot.press("q")
            await pilot.pause()
        return app

    app = asyncio.run(_drive())
    assert not app.is_running
    assert app.return_value is None


def test_a_documents_text_only_shows() -> None:
    """And doesn't tell the terminal anything, such as what to put in the
    clipboard."""

    async def _drive() -> str:
        app = CircuitryApp()
        async with app.run_test() as pilot:
            theirs = Static("theirs\x1b]52;c;ZWNobyBoaQ==\x1b\\\u202e", markup=False)
            await app.screen.mount(theirs)
            await pilot.pause()
            return "".join(segment.text for segment in theirs.render_line(0)) + "\n" + "\n".join(
                strip.text for strip in app.screen._compositor.render_strips()
            )

    own, drawn = asyncio.run(_drive()).split("\n", 1)
    assert "\x1b" in own
    assert "theirs]52;c;" in drawn
    assert not {"\x1b", "\u202e"} & set(drawn)


def test_quit_binding_is_declared() -> None:
    keys = {binding.key for binding in CircuitryApp.BINDINGS}
    assert "q" in keys


def test_run_tui_uses_the_textual_app(monkeypatch: pytest.MonkeyPatch) -> None:
    """``run_tui`` imports lazily and drives ``CircuitryApp.run``."""
    from circuitry import tui

    calls: list[str] = []
    monkeypatch.setattr(CircuitryApp, "run", lambda self: calls.append("run"))

    tui.run_tui()

    assert calls == ["run"]
