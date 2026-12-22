"""``conftest.settled_frame`` waits for a footer that draws its keys late."""

from __future__ import annotations

from collections.abc import Callable
from functools import partial
from typing import Any

import pytest

pytest.importorskip("textual")

from conftest import screen_text, settled_frame
from textual.pilot import Pilot
from textual.widgets import Footer


class HeldFooters:
    """Holds back every footer's recompose until :meth:`release`."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        self.holding = True
        self._held: list[tuple[Footer, Callable[[], Any]]] = []
        original = Footer.call_after_refresh

        def call_after_refresh(
            footer: Footer, callback: Callable[..., Any], *args: Any, **kwargs: Any
        ) -> bool:
            call = partial(original, footer, callback, *args, **kwargs)
            if self.holding:
                self._held.append((footer, call))
                return True
            return call()

        monkeypatch.setattr(Footer, "call_after_refresh", call_after_refresh)

    def release(self) -> None:
        self.holding = False
        for footer, call in self._held:
            footer.call_later(call)  # recompose has to run as the footer, not the app
        self._held.clear()


@pytest.fixture
def held_footers(monkeypatch: pytest.MonkeyPatch) -> HeldFooters:
    return HeldFooters(monkeypatch)


def _last_row(frame: str) -> str:
    return frame.split("\n")[-1]


def test_a_late_footer_is_waited_for(run_app: Any, held_footers: HeldFooters) -> None:
    async def scenario(pilot: Pilot[Any]) -> tuple[str, str]:
        await pilot.pause()
        early = screen_text(pilot.app)
        pilot.app.set_timer(0.3, held_footers.release)
        return early, await settled_frame(pilot)

    early, settled = run_app(scenario)
    assert _last_row(early).strip() == ""
    assert "? Help" in _last_row(settled)
    assert "Back / Quit" in _last_row(settled)


def test_outdated_keys_are_waited_for(run_app: Any, held_footers: HeldFooters) -> None:
    """Moving into a text box takes ``? Help`` off the footer."""

    async def scenario(pilot: Pilot[Any]) -> tuple[str, str]:
        held_footers.release()
        await pilot.press("1")
        await settled_frame(pilot)
        held_footers.holding = True
        await pilot.press("slash")
        await pilot.pause()
        early = screen_text(pilot.app)
        pilot.app.set_timer(0.3, held_footers.release)
        return early, await settled_frame(pilot)

    early, settled = run_app(scenario, size=(120, 24))
    assert "? Help" in _last_row(early)
    assert "? Help" not in _last_row(settled)
    assert _last_row(settled).strip()


def test_a_late_footer_behind_the_help_overlay_is_waited_for(
    run_app: Any, held_footers: HeldFooters
) -> None:
    async def scenario(pilot: Pilot[Any]) -> tuple[str, str]:
        await pilot.press("question_mark")
        await pilot.pause()
        early = screen_text(pilot.app)
        pilot.app.set_timer(0.3, held_footers.release)
        return early, await settled_frame(pilot)

    early, settled = run_app(scenario)
    assert "^n" not in _last_row(early)
    assert _last_row(settled).startswith(" ^n Next")


def test_a_hidden_footer_is_not_waited_for(run_app: Any, held_footers: HeldFooters) -> None:
    async def scenario(pilot: Pilot[Any]) -> str:
        return await settled_frame(pilot, tries=50)

    assert "1  Library" in run_app(scenario, size=(20, 4))


def test_a_footer_that_never_draws_fails_by_name(
    run_app: Any, held_footers: HeldFooters
) -> None:
    async def scenario(pilot: Pilot[Any]) -> None:
        with pytest.raises(AssertionError, match=r"chrome-footer.*HomeScreen.*last row is ' +'"):
            await settled_frame(pilot, tries=3)

    run_app(scenario)
