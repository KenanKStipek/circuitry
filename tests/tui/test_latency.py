"""Latency: a keypress must produce the next frame, not a stalled one.

Two claims, neither of them asserted by inspection:

1. **Navigation is next-frame.** Opening a view builds its screen on the UI
   thread, so anything that view does eagerly — scanning the filesystem for
   orchestrations, reading a library manifest — is paid for by the keystroke
   that opened it. What counts is how long that thread computes, not the
   clock: on a busy computer the clock measures the other programs too.

2. **Long work does not hold the keyboard.** A run that blocks inside the
   adapter must leave navigation, cancelling and the help overlay all live.
   That is what "never block input" means; a spinner over a frozen app is
   not a loading state. The run stays blocked until all of that has happened,
   so an app that waits for it never gets there.
"""

from __future__ import annotations

import asyncio
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Any

import pytest

pytest.importorskip("textual")

from textual.pilot import Pilot
from textual.widgets import Select

from circuitry.tui.app import CircuitryApp
from circuitry.tui.screens import VIEWS

#: How long the UI thread may compute for one view, in seconds. The heaviest,
#: Doctor, which mounts 100 check rows, takes about 0.5 s.
FRAME_BUDGET = 3.0

#: How long one view may take by the clock. Only one that waits for something,
#: the network for example, takes anywhere near as long.
PATIENCE = 30.0

#: The fastest of so many tries counts: beside other programs a processor is
#: slower too.
TRIES = 4


@dataclass(order=True)
class Took:
    computing: float
    by_the_clock: float


async def _time_of(pilot: Pilot[Any], key: str) -> Took:
    """What *key* costs until its frame is painted, all of it on this thread."""
    computed, began = time.thread_time(), time.perf_counter()
    await pilot.press(key)
    await pilot.pause()
    return Took(time.thread_time() - computed, time.perf_counter() - began)


def _assert_next_frame(measure: Callable[[], Took], what: str) -> None:
    took = measure()
    for _ in range(TRIES - 1):
        if took.computing < FRAME_BUDGET:
            break
        took = min(took, measure())
    assert took.computing < FRAME_BUDGET, f"{what} computed for {took.computing:.3f}s"
    assert took.by_the_clock < PATIENCE, f"{what} waited: {took.by_the_clock:.3f}s"


@dataclass
class BlockingAdapter:
    """Sits inside ``generate`` until released, like a slow backend would."""

    entered: threading.Event = field(default_factory=threading.Event)
    release: threading.Event = field(default_factory=threading.Event)
    left: threading.Event = field(default_factory=threading.Event)
    name: str = "blocking"

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> Any:
        from circuitry.adapters.base import GenerateResult

        self.entered.set()
        self.release.wait(timeout=2 * PATIENCE)
        self.left.set()
        return GenerateResult(text=prompt, raw={})


@pytest.mark.parametrize("spec", VIEWS, ids=[spec.slug for spec in VIEWS])
def test_opening_a_view_renders_the_next_frame(run_app: Any, spec: Any) -> None:
    """The keystroke that opens a view also paints it."""

    async def scenario(pilot: Pilot[Any]) -> Took:
        return await _time_of(pilot, spec.key)

    _assert_next_frame(lambda: run_app(scenario, size=(100, 30)), spec.slug)


def test_walking_every_view_stays_responsive(run_app: Any) -> None:
    """Tab all the way round the views; no single hop may stall."""

    async def scenario(pilot: Pilot[Any]) -> Took:
        hops = [await _time_of(pilot, "tab") for _ in range(len(VIEWS) + 1)]
        # The two maxima may be of different views.
        return Took(max(hop.computing for hop in hops), max(hop.by_the_clock for hop in hops))

    _assert_next_frame(lambda: run_app(scenario, size=(100, 30)), "one of the views")


def test_a_blocked_run_still_answers_the_keyboard(run_app: Any, tmp_path: Any) -> None:
    """A run stuck in the adapter must not take the app down with it.

    The run is launched, the adapter is held inside ``generate``, and the app
    is then asked to do the three things a stuck user reaches for: open help,
    close it, and leave the view. All three have to land while the worker is
    still blocked.
    """
    import yaml

    from circuitry.cli.config import CircuitryConfig
    from circuitry.tui.launch import OrchestrationChoice
    from circuitry.tui.run_view import RunScreen

    spec = next(view for view in VIEWS if view.slug == "run")
    path = tmp_path / "slow.yml"
    path.write_text(
        yaml.dump(
            {
                "adapter": "blocking",
                "model": "m",
                "effects": [{"type": "prompt", "name": "wait", "template": "hi"}],
            },
            sort_keys=False,
        ),
        encoding="utf-8",
    )
    adapter = BlockingAdapter()

    def build(_: Any) -> RunScreen:
        return RunScreen(
            spec,
            config=CircuitryConfig(),
            choices=[
                OrchestrationChoice(key=str(path), label=path.name, path=path, source="local")
            ],
            adapter=adapter,
        )

    class SlowRunApp(CircuitryApp):
        """The real shell, with Run wired to an adapter that will not answer."""

        def on_mount(self) -> None:
            self.push_screen(build(spec))

    async def scenario(pilot: Pilot[Any]) -> tuple[bool, bool, str]:
        await pilot.pause()
        # Pick the orchestration first: ``action_launch`` refuses to start
        # without a loaded form, and a Ctrl-R that quietly does nothing would
        # make every assertion below vacuously true.
        screen = pilot.app.screen
        screen.query_one("#run-orchestration", Select).value = str(path)
        await pilot.pause()
        await pilot.pause()
        # Ctrl-R launches; the adapter then parks the worker thread.
        await pilot.press("ctrl+r")
        deadline = asyncio.get_event_loop().time() + PATIENCE
        while not adapter.entered.is_set():
            if asyncio.get_event_loop().time() > deadline:
                break
            await pilot.pause()
            await asyncio.sleep(0.01)
        blocked = adapter.entered.is_set()

        await pilot.press("question_mark")  # help opens over a blocked run
        await pilot.pause()
        opened = type(pilot.app.screen).__name__
        await pilot.press("escape")  # and closes again
        await pilot.pause()
        await pilot.press("1")  # and the view keys still navigate
        await pilot.pause()
        still_blocked = not adapter.left.is_set()

        adapter.release.set()
        return blocked, still_blocked, opened

    blocked, still_blocked, opened = run_app(scenario, app=SlowRunApp(), size=(100, 30))
    assert blocked, "the adapter never blocked — the test proved nothing"
    assert opened == "HelpOverlay"
    assert still_blocked, "input stalled until the run was no longer blocked"
