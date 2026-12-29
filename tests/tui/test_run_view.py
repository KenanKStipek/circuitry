"""Pilot tests for the Run view: pick, fill, launch, cancel.

Runs here go through the real ``runtime_shim.run`` with a fake adapter
injected, so a green test means the whole path — form → RunRequest →
worker thread → completion signal — actually works.
"""

from __future__ import annotations

import asyncio
import threading
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import pytest
import yaml

pytest.importorskip("textual")

from textual.pilot import Pilot
from textual.widgets import Button, Input, Label, Select, Static

from circuitry.adapters.base import GenerateResult
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult
from circuitry.tui.launch import CUSTOM_MODEL, NO_OVERRIDE, OrchestrationChoice
from circuitry.tui.run_view import (
    CANCELLED,
    DONE,
    FAILED,
    MAX_LOG_LINES,
    RunScreen,
    _log_text,
)
from circuitry.tui.screens import VIEWS

RUN_SPEC = next(spec for spec in VIEWS if spec.slug == "run")

TWO_INPUTS: dict[str, Any] = {
    "adapter": "echo",
    "model": "echo-1",
    "interface": {
        "inputs": {
            "text": {"type": "string", "required": True, "description": "Say something"},
            "max_words": {"type": "number", "required": False, "default": 20},
        }
    },
    "effects": [
        {
            "type": "prompt",
            "name": "summarize",
            "template": "{{input.text}} / {{input.max_words}}",
        }
    ],
}

NO_INPUTS: dict[str, Any] = {
    "adapter": "echo",
    "model": "echo-1",
    "effects": [{"type": "prompt", "name": "greet", "template": "hello"}],
}


@dataclass(frozen=True)
class EchoAdapter:
    name: str = "echo"

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        return GenerateResult(text=prompt, raw={"model": model})


@dataclass
class GateAdapter:
    """Blocks inside ``generate`` so a run can be cancelled mid-flight."""

    entered: threading.Event = field(default_factory=threading.Event)
    release: threading.Event = field(default_factory=threading.Event)
    name: str = "gate"

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        self.entered.set()
        self.release.wait(timeout=10)
        return GenerateResult(text=prompt, raw={})


def _write(tmp_path: Path, orch: dict[str, Any], name: str = "demo.yml") -> Path:
    path = tmp_path / name
    path.write_text(yaml.dump(orch, sort_keys=False), encoding="utf-8")
    return path


def _choice(path: Path) -> OrchestrationChoice:
    return OrchestrationChoice(
        key=str(path), label=path.name, path=path, source="local"
    )


def _screen(path: Path, **kwargs: Any) -> RunScreen:
    kwargs.setdefault("adapter", EchoAdapter())
    kwargs.setdefault("config", CircuitryConfig())
    return RunScreen(
        RUN_SPEC,
        choices=[_choice(path)],
        **kwargs,
    )


async def _open(pilot: Pilot[Any], screen: RunScreen) -> RunScreen:
    """Push the Run screen and select its single orchestration."""
    await pilot.app.push_screen(screen)
    await pilot.pause()
    screen.query_one("#run-orchestration", Select).value = screen._choices[0].key
    await pilot.pause()
    await pilot.pause()
    return screen


async def _settle(pilot: Pilot[Any], predicate: Any, timeout: float = 15.0) -> bool:
    """Pump the event loop until ``predicate`` holds (or we give up)."""
    deadline = asyncio.get_event_loop().time() + timeout
    while asyncio.get_event_loop().time() < deadline:
        if predicate():
            return True
        await pilot.pause()
        await asyncio.sleep(0.01)
    return predicate()


def _fill(screen: RunScreen, **values: str) -> None:
    for spec, box in screen._fields:
        if spec.name in values:
            box.value = values[spec.name]


def _errors(screen: RunScreen) -> list[str]:
    return [str(node.render()) for node in screen.query(".field-error").results(Static)]


# -- the generated form ------------------------------------------------------


def test_selecting_an_orchestration_generates_its_typed_form(
    run_app: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[list[str], list[str], list[str]]:
        screen = await _open(pilot, _screen(path))
        # Scoped to the generated form: the setup pane also holds the
        # model dropdown's free-text box.
        boxes = list(screen.query("#run-form Input").results(Input))
        return (
            [spec.label for spec, _ in screen._fields],
            [box.value for box in boxes],
            [box.placeholder for box in boxes],
        )

    labels, values, placeholders = run_app(scenario)
    assert labels == ["text * (string)", "max_words (number)"]
    assert values == ["", "20"]  # the declared default is prefilled
    assert placeholders[0] == "Say something"


def test_an_orchestration_without_inputs_says_so(run_app: Any, tmp_path: Path) -> None:
    path = _write(tmp_path, NO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[int, str]:
        screen = await _open(pilot, _screen(path))
        return len(screen._fields), screen.status_text

    fields, status = run_app(scenario)
    assert fields == 0
    assert "no inputs declared" in status


def test_a_broken_orchestration_reports_instead_of_crashing(
    run_app: Any, tmp_path: Path
) -> None:
    path = tmp_path / "broken.yml"
    path.write_text("effects: [", encoding="utf-8")

    async def scenario(pilot: Pilot[Any]) -> tuple[str, bool]:
        screen = await _open(pilot, _screen(path))
        return screen.status_text, bool(pilot.app.is_running)

    status, running = run_app(scenario)
    assert status.startswith(f"{FAILED} to load")
    assert running


# -- validation --------------------------------------------------------------


def test_a_missing_required_input_blocks_the_launch(run_app: Any, tmp_path: Path) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[str, list[str], Any]:
        screen = await _open(pilot, _screen(path))
        _fill(screen, text="")
        screen.query_one("#run-launch", Button).press()
        await pilot.pause()
        return screen.status_text, _errors(screen), screen.last_result

    status, errors, result = run_app(scenario)
    assert "need attention" in status
    assert errors[0] == "text is required"
    assert result is None, "nothing should have been launched"


def test_a_mistyped_input_blocks_the_launch(run_app: Any, tmp_path: Path) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[list[str], Any]:
        screen = await _open(pilot, _screen(path))
        _fill(screen, text="hello", max_words="loads")
        screen.action_launch()
        await pilot.pause()
        return _errors(screen), screen.last_result

    errors, result = run_app(scenario)
    assert errors[0] == ""
    assert "expected a number" in errors[1]
    assert result is None


# -- launching ---------------------------------------------------------------


def test_a_skipped_project_config_warning_reaches_the_status_line(
    run_app: Any, tmp_path: Path
) -> None:
    """A run that completes with an untrusted-project-config warning must say
    so, not report a silent success (#278)."""
    from circuitry.cli.config_trust import ProjectConfigStatus

    path = _write(tmp_path, NO_INPUTS)
    cfg = CircuitryConfig(
        project_config=ProjectConfigStatus(tmp_path / "circuitry.config.json", "untrusted")
    )

    async def scenario(pilot: Pilot[Any]) -> str:
        screen = await _open(pilot, _screen(path, config=cfg))
        screen.query_one("#run-launch", Button).press()
        await _settle(pilot, lambda: screen.last_result is not None)
        return screen.status_text

    status = run_app(scenario)
    assert status.startswith(DONE)
    assert "warning" in status
    # The notice text itself is shown, not just a count (issue #283).
    assert "Skipped project config" in status


def test_form_fill_then_launch_reaches_completion(run_app: Any, tmp_path: Path) -> None:
    """The demo path: two inputs, launch, completion signal."""
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[str, RunResult | None, bool]:
        screen = await _open(pilot, _screen(path))
        _fill(screen, text="hello", max_words="5")
        screen.query_one("#run-launch", Button).press()
        await _settle(pilot, lambda: screen.last_result is not None)
        return (
            screen.status_text,
            screen.last_result,
            screen.query_one("#run-launch", Button).disabled,
        )

    status, result, launch_disabled = run_app(scenario)
    assert result is not None and result.ok, result
    assert result.state["prime"]["summarize"]["value"] == "hello / 5"
    assert status.startswith(DONE)
    assert launch_disabled is False  # ready for the next run


REPORTING: dict[str, Any] = {
    "adapter": "echo",
    "model": "echo-1",
    "effects": [
        {"type": "report", "message": "starting widgets"},
        {
            "type": "report",
            "level": "warning",
            "message": "careful with widgets",
        },
        {"type": "prompt", "name": "greet", "template": "hello"},
    ],
}


def test_a_report_shows_in_the_log_and_the_status_line(
    run_app: Any, tmp_path: Path
) -> None:
    """``cof tui``'s run view shows each report in its log as
    ``▸ <message>``, a warning styled in the theme's warning colour, and
    tracks the latest one on the status line (#615)."""
    path = _write(tmp_path, REPORTING)

    async def scenario(pilot: Pilot[Any]) -> tuple[str, str, RunResult | None]:
        screen = await _open(pilot, _screen(path))
        screen.query_one("#run-launch", Button).press()
        await _settle(pilot, lambda: screen.last_result is not None)
        return screen.log_text, screen.status_text, screen.last_result

    log_text, status, result = run_app(scenario)
    assert result is not None and result.ok, result
    assert log_text == "▸ starting widgets\n▸ careful with widgets"
    # The status line keeps its own headline and adds the latest report.
    assert status.startswith(DONE)
    assert "▸ careful with widgets" in status


def test_a_warning_report_is_styled_in_the_theme_s_warning_colour() -> None:
    """``_log_text`` (#615) styles a ``warning`` report's line with the
    theme's own warning colour, and leaves other levels unstyled."""
    text = _log_text(
        [("warning", "careful with widgets"), ("info", "starting widgets")],
        {"warning": "#ff0000"},
    )
    styled = [text.plain[start:end] for start, end, style in text.spans]
    assert styled == ["▸ careful with widgets"]
    assert text.spans[0].style == "#ff0000"


BRACKETED_REPORT: dict[str, Any] = {
    "adapter": "echo",
    "model": "echo-1",
    "effects": [
        {"type": "report", "message": "wrote [/tmp/out]"},
        {"type": "prompt", "name": "greet", "template": "hello"},
    ],
}


#: Textual takes `[/x]` for the end of a style, which crashes it, and a
#: `@click` for something to do when one clicks there.
MARKUP = "[/x][@click=app.screenshot('x.svg')]text[/]"


def test_what_a_document_says_is_no_markup(run_app: Any, tmp_path: Path) -> None:
    """Nor is an error, which quotes a document or a model."""
    document = {
        "interface": {"inputs": {MARKUP: {"type": "string", "default": "x"}}},
        "effects": [{"type": "tool", "name": "t", "provider": "json", "params": {"mode": MARKUP}}],
    }
    choice = OrchestrationChoice(
        key="k", label=MARKUP, path=_write(tmp_path, document), source="local", description=MARKUP
    )

    async def scenario(pilot: Pilot[Any]) -> tuple[str, str, int]:
        config = CircuitryConfig(default_model=MARKUP)
        screen = RunScreen(RUN_SPEC, choices=[choice], adapter=EchoAdapter(), config=config)
        await _open(pilot, screen)
        screen.query_one("#run-launch", Button).press()
        await _settle(pilot, lambda: screen.last_result is not None)
        await pilot.pause()
        labels = "\n".join(str(label.render()) for label in screen.query(Label))
        clicks = sum(
            "@click" in (segment.style.meta if segment.style else {})
            for strip in screen._compositor.render_strips()
            for segment in strip
        )
        return labels, screen.status_text, clicks

    labels, status, clicks = run_app(scenario)
    assert MARKUP in labels
    assert MARKUP in status
    assert clicks == 0


def test_a_report_containing_brackets_does_not_crash_the_status_line(
    run_app: Any, tmp_path: Path
) -> None:
    """A report message is free text, not markup: a literal ``[...]`` in
    it must not be parsed as a Textual tag and bring the app down (#615)."""
    path = _write(tmp_path, BRACKETED_REPORT)

    async def scenario(pilot: Pilot[Any]) -> tuple[str, str, RunResult | None]:
        screen = await _open(pilot, _screen(path))
        screen.query_one("#run-launch", Button).press()
        await _settle(pilot, lambda: screen.last_result is not None)
        return screen.log_text, screen.status_text, screen.last_result

    log_text, status, result = run_app(scenario)
    assert result is not None and result.ok, result
    assert "wrote [/tmp/out]" in log_text
    assert "wrote [/tmp/out]" in status


def test_the_run_log_trims_from_the_front_past_its_cap(
    run_app: Any, tmp_path: Path
) -> None:
    """The run log never grows past :data:`MAX_LOG_LINES`: pushing more
    reports than that drops the oldest, not the newest (#615)."""
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> str:
        screen = await _open(pilot, _screen(path))
        # Seed most of the cap directly -- pushing each through the real
        # handler (and its full render) would make this test itself slow.
        screen._report_log = [
            ("info", f"line {i}") for i in range(MAX_LOG_LINES - 1)
        ]
        for i in range(MAX_LOG_LINES - 1, MAX_LOG_LINES + 5):
            screen.on_run_screen_run_report(
                screen.RunReport("prime.status", "info", f"line {i}", None)
            )
        return screen.log_text

    log_text = run_app(scenario)
    lines = log_text.split("\n")
    assert len(lines) == MAX_LOG_LINES
    assert lines[0] == f"▸ line {5}"
    assert lines[-1] == f"▸ line {MAX_LOG_LINES + 4}"


def test_the_ui_stays_responsive_while_the_run_is_in_flight(
    run_app: Any, tmp_path: Path
) -> None:
    """The run is off the UI thread: keys still land while it is blocked."""
    path = _write(tmp_path, TWO_INPUTS)
    adapter = GateAdapter()

    async def scenario(pilot: Pilot[Any]) -> tuple[bool, str, bool]:
        screen = await _open(pilot, _screen(path, adapter=adapter))
        _fill(screen, text="hello")
        screen.action_launch()
        await _settle(pilot, adapter.entered.is_set)
        assert screen.query_one("#run-launch", Button).disabled
        assert not screen.query_one("#run-cancel", Button).disabled
        # The event loop is alive: a keypress is still processed.
        await pilot.press("question_mark")
        await pilot.pause()
        help_open = bool(pilot.app.help_is_open)
        await pilot.press("escape")
        adapter.release.set()
        await _settle(pilot, lambda: screen.last_result is not None)
        return help_open, screen.status_text, bool(pilot.app.is_running)

    help_open, status, alive = run_app(scenario)
    assert help_open, "the UI thread was blocked by the run"
    assert status.startswith(DONE)
    assert alive


def test_cancelling_stops_the_run_and_leaves_the_app_intact(
    run_app: Any, capture_frame: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)
    adapter = GateAdapter()

    async def scenario(pilot: Pilot[Any]) -> tuple[str, RunResult | None, bool, str]:
        screen = await _open(pilot, _screen(path, adapter=adapter))
        _fill(screen, text="hello")
        screen.action_launch()
        await _settle(pilot, adapter.entered.is_set)
        screen.query_one("#run-cancel", Button).press()
        await pilot.pause()
        adapter.release.set()
        await _settle(pilot, lambda: screen.last_result is not None)
        frame = await capture_frame(pilot)
        return screen.status_text, screen.last_result, bool(pilot.app.is_running), frame

    status, result, alive, frame = run_app(scenario)
    assert status == CANCELLED
    assert result is not None and result.ok is False
    assert result.error, "a cancelled run surfaces its error on the result"
    assert alive and frame.strip(), "the terminal is still being painted"


def test_launch_is_ignored_until_an_orchestration_is_picked(
    run_app: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[str, Any]:
        screen = _screen(path)
        await pilot.app.push_screen(screen)
        await pilot.pause()
        screen.action_launch()
        await pilot.pause()
        return screen.status_text, screen.last_result

    status, result = run_app(scenario)
    assert status == "Pick an orchestration first."
    assert result is None


def test_cancel_before_a_run_is_a_no_op(run_app: Any, tmp_path: Path) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> str:
        screen = await _open(pilot, _screen(path))
        screen.action_cancel_run()
        await pilot.pause()
        return screen.status_text

    assert "2 inputs" in run_app(scenario)


# -- overrides ---------------------------------------------------------------


def test_dropdowns_offer_configured_adapters_and_models(
    run_app: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)
    cfg = CircuitryConfig(
        default_adapter="ollama",
        default_model="llama3.1:8b",
        runtime={"adapters": {"openai": {"default_model": "gpt-4o-mini"}}},
    )

    async def scenario(pilot: Pilot[Any]) -> tuple[list[Any], list[Any]]:
        screen = RunScreen(
            RUN_SPEC, config=cfg, choices=[_choice(path)], adapter=EchoAdapter()
        )
        await _open(pilot, screen)
        return (
            [value for _, value in screen.query_one("#run-adapter", Select)._options],
            [value for _, value in screen.query_one("#run-model", Select)._options],
        )

    adapters, models = run_app(scenario)
    assert adapters == [NO_OVERRIDE, "ollama", "openai"]
    # The orchestration's own model joins the configured ones, and the
    # free-text escape hatch is always last.
    assert models == [
        NO_OVERRIDE,
        "echo-1",
        "gpt-4o-mini",
        "llama3.1:8b",
        CUSTOM_MODEL,
    ]


def test_chosen_overrides_ride_along_on_the_request(run_app: Any, tmp_path: Path) -> None:
    path = _write(tmp_path, TWO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> None:
        screen = await _open(pilot, _screen(path, runner=runner))
        _fill(screen, text="hello", max_words="7")
        screen.query_one("#run-adapter", Select).value = "ollama"
        screen.query_one("#run-model", Select).value = "echo-1"
        screen.query_one("#run-scoring", Select).value = "on"
        screen.query_one("#run-routing", Select).value = "off"
        await pilot.pause()
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)

    run_app(scenario)
    assert len(captured) == 1
    request = captured[0]
    assert request.adapter_override == "ollama"
    assert request.model_override == "echo-1"
    assert request.scoring_override is True
    assert request.routing_override is False
    assert request.decompose_override is None
    assert request.initial_state == {"text": "hello", "max_words": 7}
    assert request.skip_preflight is False
    assert request.state_observer is not None


def test_leaving_the_dropdowns_alone_overrides_nothing(
    run_app: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> None:
        screen = await _open(pilot, _screen(path, runner=runner))
        _fill(screen, text="hello")
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)

    run_app(scenario)
    assert captured[0].adapter_override is None
    assert captured[0].model_override is None
    assert captured[0].scoring_override is None
    assert captured[0].routing_override is None
    assert captured[0].decompose_override is None


@pytest.mark.parametrize(("source", "trusted"), [("local", True), ("bundled", False)])
def test_a_local_file_runs_trusted_and_a_bundled_one_limited(
    run_app: Any, tmp_path: Path, source: str, trusted: bool
) -> None:
    path = _write(tmp_path, TWO_INPUTS)
    choice = OrchestrationChoice(key=str(path), label=path.name, path=path, source=source)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> None:
        screen = await _open(
            pilot,
            RunScreen(
                RUN_SPEC,
                choices=[choice],
                adapter=EchoAdapter(),
                config=CircuitryConfig(),
                runner=runner,
            ),
        )
        _fill(screen, text="hello")
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)

    run_app(scenario)
    assert captured[0].trust_document is trusted


def test_a_library_hand_off_stays_limited_even_though_it_resolves_outside_the_scan(
    run_app: Any, tmp_path: Path
) -> None:
    """Library states its own trust explicitly (issue #283): a document from
    a GitHub or folder source is not among Run's own scanned choices, so
    before the fix it fell back to a source="local" guess and ran trusted.
    """
    path = _write(tmp_path, TWO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> None:
        pilot.app.pending_run = path
        pilot.app.pending_trust = False
        screen = RunScreen(
            RUN_SPEC,
            choices=[],
            adapter=EchoAdapter(),
            config=CircuitryConfig(),
            runner=runner,
        )
        await pilot.app.push_screen(screen)
        await pilot.pause()
        await pilot.pause()
        _fill(screen, text="hello")
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)

    run_app(scenario)
    assert captured[0].trust_document is False


@pytest.mark.parametrize("remote", [True, False])
def test_a_library_hand_off_carries_its_remote_source_flag(
    run_app: Any, tmp_path: Path, remote: bool
) -> None:
    """Capability consent (#275, #334): the Library view's hand-off states
    whether the entry resolved from a remote (refreshable) source, and Run
    must carry that through to the request unchanged — it cannot be
    recovered from the handed-off path alone."""
    path = _write(tmp_path, TWO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> None:
        pilot.app.pending_run = path
        pilot.app.pending_trust = False
        pilot.app.pending_remote_library_source = remote
        screen = RunScreen(
            RUN_SPEC,
            choices=[],
            adapter=EchoAdapter(),
            config=CircuitryConfig(),
            runner=runner,
        )
        await pilot.app.push_screen(screen)
        await pilot.pause()
        await pilot.pause()
        _fill(screen, text="hello")
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)

    run_app(scenario)
    assert captured[0].remote_library_source is remote


# -- complexity switches (issue #110) ----------------------------------------


def test_complexity_switch_dropdowns_default_to_the_sentinel(
    run_app: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[Any, Any, Any]:
        screen = await _open(pilot, _screen(path))
        return (
            screen.query_one("#run-scoring", Select).value,
            screen.query_one("#run-routing", Select).value,
            screen.query_one("#run-decompose", Select).value,
        )

    scoring, routing, decompose = run_app(scenario)
    assert (scoring, routing, decompose) == (NO_OVERRIDE, NO_OVERRIDE, NO_OVERRIDE)


def test_all_three_complexity_switches_ride_along_on_the_request(
    run_app: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> None:
        screen = await _open(pilot, _screen(path, runner=runner))
        _fill(screen, text="hello")
        screen.query_one("#run-scoring", Select).value = "on"
        screen.query_one("#run-routing", Select).value = "on"
        screen.query_one("#run-decompose", Select).value = "off"
        await pilot.pause()
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)

    run_app(scenario)
    request = captured[0]
    assert request.scoring_override is True
    assert request.routing_override is True
    assert request.decompose_override is False


def test_complexity_switch_toggled_back_to_default_stops_overriding(
    run_app: Any, tmp_path: Path
) -> None:
    """Round-trip: on -> back to the sentinel must clear the override, not
    freeze it at whatever it was last set to."""
    path = _write(tmp_path, TWO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> None:
        screen = await _open(pilot, _screen(path, runner=runner))
        _fill(screen, text="hello")
        select = screen.query_one("#run-routing", Select)
        select.value = "on"
        await pilot.pause()
        select.value = NO_OVERRIDE
        await pilot.pause()
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)

    run_app(scenario)
    assert captured[0].routing_override is None


def test_tui_launch_matches_the_equivalent_run_request(
    run_app: Any, tmp_path: Path
) -> None:
    """TUI-to-run parity (the issue's demo): the request the toggle builds
    is byte-identical to constructing one directly with the same override,
    the same shape `cof run --routing`/`--no-routing` would thread through."""
    path = _write(tmp_path, NO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    def launch_with(value: str) -> RunRequest:
        captured.clear()

        async def scenario(pilot: Pilot[Any]) -> None:
            screen = await _open(pilot, _screen(path, runner=runner))
            screen.query_one("#run-routing", Select).value = value
            await pilot.pause()
            screen.action_launch()
            await _settle(pilot, lambda: screen.last_result is not None)

        run_app(scenario)
        return captured[0]

    on_request = launch_with("on")
    off_request = launch_with("off")

    assert on_request.routing_override is True
    assert off_request.routing_override is False
    # Nothing but the one switch differs between the two launches.
    assert on_request.adapter_override == off_request.adapter_override
    assert on_request.model_override == off_request.model_override
    assert on_request.scoring_override == off_request.scoring_override
    assert on_request.decompose_override == off_request.decompose_override


# -- adapter-reported models -------------------------------------------------


def _model_values(screen: RunScreen) -> list[Any]:
    return [value for _, value in screen.query_one("#run-model", Select)._options]


def test_picking_an_adapter_fills_the_model_dropdown(
    run_app: Any, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The demo: select ollama, see the tags this machine actually has."""
    monkeypatch.setattr(
        "circuitry.tui.launch.list_adapter_models",
        lambda *, adapter_name, runtime: ["gpt-oss:20b", "phi3:mini"],
    )
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[list[Any], str]:
        screen = await _open(pilot, _screen(path))
        screen.query_one("#run-adapter", Select).value = "ollama"
        await _settle(pilot, lambda: "gpt-oss:20b" in _model_values(screen))
        note = str(screen.query_one("#run-model-note", Static).render())
        return _model_values(screen), note

    values, note = run_app(scenario)
    # Adapter-reported tags merge with the config/orchestration-derived ones.
    assert values == [NO_OVERRIDE, "echo-1", "gpt-oss:20b", "phi3:mini", CUSTOM_MODEL]
    assert "2 models from ollama" in note


def test_an_adapter_that_reports_nothing_leaves_the_list_alone(
    run_app: Any, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A missing hook or an unreachable daemon degrades, never errors."""

    def nothing(*, adapter_name: str, runtime: dict[str, Any]) -> list[str]:
        return []

    monkeypatch.setattr("circuitry.tui.launch.list_adapter_models", nothing)
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[list[Any], str, bool]:
        screen = await _open(pilot, _screen(path))
        screen.query_one("#run-adapter", Select).value = "openai"
        await _settle(
            pilot,
            lambda: "did not report"
            in str(screen.query_one("#run-model-note", Static).render()),
        )
        return (
            _model_values(screen),
            str(screen.query_one("#run-model-note", Static).render()),
            bool(pilot.app.is_running),
        )

    values, note, running = run_app(scenario)
    assert values == [NO_OVERRIDE, "echo-1", CUSTOM_MODEL]
    assert "openai did not report any models" in note
    assert running


def test_a_slow_answer_for_a_stale_adapter_is_dropped(
    run_app: Any, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The user moved on; a late reply must not repopulate the dropdown."""
    monkeypatch.setattr(
        "circuitry.tui.launch.list_adapter_models",
        lambda *, adapter_name, runtime: [],
    )
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> list[Any]:
        screen = await _open(pilot, _screen(path))
        screen.query_one("#run-adapter", Select).value = "openai"
        await pilot.pause()
        screen.post_message(screen.AdapterModelsLoaded("ollama", ["ghost:7b"]))
        await pilot.pause()
        await pilot.pause()
        return _model_values(screen)

    assert "ghost:7b" not in run_app(scenario)


def test_custom_swaps_the_dropdown_for_a_box_and_threads_the_value(
    run_app: Any, tmp_path: Path
) -> None:
    """The escape hatch: any string, exactly like ``--model``."""
    path = _write(tmp_path, TWO_INPUTS)
    captured: list[RunRequest] = []

    def runner(request: RunRequest) -> RunResult:
        captured.append(request)
        return RunResult(ok=True, state={}, warnings=[])

    async def scenario(pilot: Pilot[Any]) -> tuple[bool, bool]:
        screen = await _open(pilot, _screen(path, runner=runner))
        _fill(screen, text="hello")
        screen.query_one("#run-model", Select).value = CUSTOM_MODEL
        await pilot.pause()
        box = screen.query_one("#run-model-custom", Input)
        hidden = screen.query_one("#run-model", Select).has_class("hidden")
        box.value = "gpt-oss:20b"
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)
        return hidden, box.has_class("hidden")

    select_hidden, box_hidden = run_app(scenario)
    assert select_hidden and not box_hidden
    assert captured[0].model_override == "gpt-oss:20b"


@pytest.mark.parametrize("then", ["a document is chosen", "an adapter answers"])
def test_a_typed_model_stays_when_the_dropdown_is_filled_again(
    run_app: Any, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, then: str
) -> None:
    monkeypatch.setattr(
        "circuitry.tui.launch.list_adapter_models",
        lambda *, adapter_name, runtime: ["phi3:mini"],
    )
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> str | None:
        screen = _screen(path)
        await pilot.app.push_screen(screen)
        await pilot.pause()
        screen.query_one("#run-model", Select).value = CUSTOM_MODEL
        await pilot.pause()
        screen.query_one("#run-model-custom", Input).value = "mine"
        if then == "a document is chosen":
            screen.query_one("#run-orchestration", Select).value = screen._choices[0].key
            await _settle(pilot, lambda: "echo-1" in _model_values(screen))
        else:
            screen.query_one("#run-adapter", Select).value = "ollama"
            await _settle(pilot, lambda: "phi3:mini" in _model_values(screen))
        await pilot.pause()
        return screen._model_override()

    assert run_app(scenario) == "mine"


def test_an_empty_custom_box_gives_the_dropdown_back(
    run_app: Any, tmp_path: Path
) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> tuple[bool, Any, Any]:
        screen = await _open(pilot, _screen(path))
        screen.query_one("#run-model", Select).value = CUSTOM_MODEL
        await pilot.pause()
        box = screen.query_one("#run-model-custom", Input)
        box.post_message(Input.Submitted(box, ""))
        await pilot.pause()
        await pilot.pause()
        return (
            screen.query_one("#run-model", Select).has_class("hidden"),
            screen.query_one("#run-model", Select).value,
            screen._model_override(),
        )

    select_hidden, value, override = run_app(scenario)
    assert not select_hidden
    assert value == NO_OVERRIDE
    assert override is None


# -- failure reporting -------------------------------------------------------


def test_a_failed_run_surfaces_its_error(run_app: Any, tmp_path: Path) -> None:
    path = _write(tmp_path, TWO_INPUTS)

    def runner(request: RunRequest) -> RunResult:
        return RunResult(ok=False, state={}, warnings=[], error="adapter exploded")

    async def scenario(pilot: Pilot[Any]) -> str:
        screen = await _open(pilot, _screen(path, runner=runner))
        _fill(screen, text="hello")
        screen.action_launch()
        await _settle(pilot, lambda: screen.last_result is not None)
        return screen.status_text

    assert run_app(scenario) == f"{FAILED}: adapter exploded"


# -- keyboard ----------------------------------------------------------------


def test_enter_walks_the_form_then_lands_on_launch(run_app: Any, tmp_path: Path) -> None:
    """Tab belongs to view navigation, so Enter is what moves through fields."""
    path = _write(tmp_path, TWO_INPUTS)

    async def scenario(pilot: Pilot[Any]) -> list[str | None]:
        screen = await _open(pilot, _screen(path))
        focused: list[str | None] = []
        screen._fields[0][1].focus()
        await pilot.pause()
        for _ in range(2):
            await pilot.press("enter")
            await pilot.pause()
            node = pilot.app.focused
            focused.append(node.id if node is not None else None)
        return focused

    assert run_app(scenario) == ["run-field-1", "run-launch"]
