"""`cof gen`: one turn of `agents/wizard.yml` with `always_draft` set.

The wizard drafts, validates and repairs; `gen` writes the draft only when the
turn reports it valid (and it then passes the `cof check` gate as well), in
`--format`, to `--out` or `./<name>.<ext>`.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any
from unittest.mock import patch

import pytest
import yaml

pytest.importorskip("typer")
from typer.testing import CliRunner

from circuitry.adapters.base import GenerateResult
from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult
from circuitry.cli.runtime_shim import run as real_run
from circuitry.tui.wizard_host import wizard_path

runner = CliRunner()

VALID_DRAFT = """\
name: greeting_bot
description: Greets the user.
effects:
  - type: prompt
    name: hello
    template: Hi
"""

# A prompt name the schema's pattern rejects.
INVALID_DRAFT = """\
effects:
  - type: prompt
    name: 1_bad_name
    template: Hi
"""

INVALID_ERRORS = ["effects[0].name: '1_bad_name' does not match the name pattern"]


def _wizard_state(
    yaml_text: str, *, valid: bool, errors: list[str] | None = None, say: str = "Built it."
) -> dict[str, Any]:
    """The state a drafting wizard turn leaves, at the turn contract's paths."""
    return {
        "prime": {
            "turn": {
                "decide": {
                    "kept": {"value": {"say": say}},
                    "check": {"value": {"ok": valid, "errors": errors or [], "yaml": yaml_text}},
                    "done": {"value": valid},
                }
            }
        }
    }


def _fake_run(
    yaml_text: str = VALID_DRAFT,
    *,
    valid: bool = True,
    errors: list[str] | None = None,
    warnings: list[str] | None = None,
    captured: list[RunRequest] | None = None,
    say: str = "Built it.",
):
    def _fake(req: RunRequest) -> RunResult:
        if captured is not None:
            captured.append(req)
        return RunResult(
            ok=True,
            state=_wizard_state(yaml_text, valid=valid, errors=errors, say=say),
            warnings=warnings or [],
        )

    return _fake


def _invoke(args: list[str], fake_run, config: CircuitryConfig | None = None):
    with patch("circuitry.cli.app.run", fake_run):
        with patch("circuitry.cli.app.resolve_config") as mock_cfg:
            mock_cfg.return_value = config or CircuitryConfig()
            # A wide console, so a long path is never wrapped mid-line.
            result = runner.invoke(app, ["gen", *args], env={"COLUMNS": "400"})
    return result, mock_cfg


@pytest.mark.parametrize(
    ("output_format", "suffix"), [("yaml", ".yml"), ("json", ".json"), ("toon", ".toon")]
)
def test_gen_writes_a_valid_draft_in_each_format(
    tmp_path: Path, output_format: str, suffix: str
) -> None:
    if output_format == "toon":
        decode = pytest.importorskip(
            "toon_format", reason="toon-format optional extra not installed"
        ).decode
    orch_name = str(tmp_path / "greeting_bot")

    result, _ = _invoke([orch_name, "make a greeting bot", "--format", output_format], _fake_run())

    assert result.exit_code == 0, result.output
    text = Path(f"{orch_name}{suffix}").read_text(encoding="utf-8")
    if output_format == "yaml":
        written = yaml.safe_load(text)
    elif output_format == "json":
        written = json.loads(text)
    else:
        written = decode(text)
    assert written == yaml.safe_load(VALID_DRAFT)
    assert [p.name for p in tmp_path.iterdir()] == [f"greeting_bot{suffix}"]


def test_gen_yaml_writes_the_draft_text_as_the_wizard_returned_it(tmp_path: Path) -> None:
    """`--format yaml` keeps the draft's comments and layout, as `cof wizard
    --out` does; only json and toon are converted."""
    commented = "# Greets whoever runs it.\n" + VALID_DRAFT.replace(
        "    template: Hi\n", "    template: Hi  # one short line\n"
    )
    out_path = tmp_path / "greeting_bot.yml"

    result, _ = _invoke(
        ["greeting_bot", "make a greeting bot", "--out", str(out_path)], _fake_run(commented)
    )

    assert result.exit_code == 0, result.output
    assert out_path.read_text(encoding="utf-8") == commented


def test_gen_out_writes_the_orchestration_document(tmp_path: Path) -> None:
    """gen --out writes the generated orchestration itself (#258), not a
    side artifact — matching `wizard --out`."""
    orch_name = str(tmp_path / "greeting_bot")
    out_path = tmp_path / "custom_name.yml"

    result, _ = _invoke([orch_name, "make a greeting bot", "--out", str(out_path)], _fake_run())

    assert result.exit_code == 0, result.output
    assert yaml.safe_load(out_path.read_text(encoding="utf-8")) == yaml.safe_load(VALID_DRAFT)
    # The default <name>.yml path is NOT also written when --out redirects.
    assert not Path(f"{orch_name}.yml").exists()


def test_gen_prints_the_wizards_message_with_the_written_path(tmp_path: Path) -> None:
    """The wizard's `say` text, which names the assumptions it drafted on,
    is printed with the path the document was written to."""
    out_path = tmp_path / "greeting_bot.yml"
    say = "I assumed English and a one-line greeting; change the template to suit."

    result, _ = _invoke(
        ["greeting_bot", "make a greeting bot", "--out", str(out_path)], _fake_run(say=say)
    )

    assert result.exit_code == 0, result.output
    assert "greeting_bot.yml (checked: Valid)\n" in result.output
    assert result.output.endswith(f"(checked: Valid)\nwizard  {say}\n")


def test_gen_prints_no_wizard_line_when_the_wizard_says_nothing(tmp_path: Path) -> None:
    out_path = tmp_path / "greeting_bot.yml"

    result, _ = _invoke(
        ["greeting_bot", "make a greeting bot", "--out", str(out_path)], _fake_run(say="")
    )

    assert result.exit_code == 0, result.output
    assert "wizard  " not in result.output


def test_gen_prints_the_run_warnings(tmp_path: Path) -> None:
    """cof gen must surface result.warnings — e.g. a skipped project config —
    not swallow them (#278)."""
    orch_name = str(tmp_path / "greeting_bot")
    warning = "Skipped project config /tmp/circuitry.config.json: it is not trusted."

    result, _ = _invoke([orch_name, "make a greeting bot"], _fake_run(warnings=[warning]))

    assert result.exit_code == 0, result.output
    assert warning in result.stderr


def test_gen_runs_one_always_draft_turn_of_the_wizard(tmp_path: Path) -> None:
    captured: list[RunRequest] = []

    result, _ = _invoke(
        [str(tmp_path / "bot"), "make a greeting bot"], _fake_run(captured=captured)
    )

    assert result.exit_code == 0, result.output
    assert len(captured) == 1
    assert captured[0].orchestration_path == wizard_path()
    assert captured[0].initial_state == {"goal": "make a greeting bot", "always_draft": True}


def test_gen_options_reach_the_run(tmp_path: Path) -> None:
    """--config, --retries, --live-state and --verbose reach the wizard's run."""
    captured: list[RunRequest] = []
    config_path = tmp_path / "circuitry.config.json"
    live_state_path = tmp_path / "live.json"

    result, mock_cfg = _invoke(
        [
            str(tmp_path / "bot"),
            "make a greeting bot",
            "--config", str(config_path),
            "--retries", "5",
            "--live-state", str(live_state_path),
            "--verbose",
        ],
        _fake_run(captured=captured),
        config=CircuitryConfig(default_adapter="openai", default_model="gpt-5-mini"),
    )

    assert result.exit_code == 0, result.output
    mock_cfg.assert_called_once_with(explicit_path=config_path)
    req = captured[0]
    assert req.live_state_path == live_state_path
    assert req.verbose is True
    assert req.config is not None
    assert req.config.default_adapter == "openai"
    assert req.config.default_model == "gpt-5-mini"
    assert req.config.runtime["default_prompt_retries"] == 5


def test_gen_an_invalid_draft_exits_1_prints_the_errors_and_writes_nothing(tmp_path: Path) -> None:
    """A draft the wizard's repair loop could not fix is never written."""
    orch_name = str(tmp_path / "bot")

    result, _ = _invoke(
        [orch_name, "make a bot"],
        _fake_run(INVALID_DRAFT, valid=False, errors=INVALID_ERRORS),
    )

    assert result.exit_code == 1
    assert "did not validate" in result.output
    assert INVALID_ERRORS[0] in result.output
    assert list(tmp_path.iterdir()) == []


def test_gen_a_turn_without_a_draft_exits_1_and_writes_nothing(tmp_path: Path) -> None:
    def _no_draft(req: RunRequest) -> RunResult:
        return RunResult(ok=True, state={"prime": {}}, warnings=[])

    result, _ = _invoke([str(tmp_path / "bot"), "make a bot"], _no_draft)

    assert result.exit_code == 1
    assert "no draft" in result.output
    assert list(tmp_path.iterdir()) == []


def test_gen_failure_shows_error(tmp_path: Path) -> None:
    """gen should show error and exit 1 when run fails."""

    def _failing_run(req: RunRequest) -> RunResult:
        return RunResult(ok=False, state={}, warnings=[], error="adapter not configured")

    result, _ = _invoke([str(tmp_path / "something"), "make something"], _failing_run)

    assert result.exit_code == 1
    assert "adapter not configured" in result.output
    assert list(tmp_path.iterdir()) == []


def test_gen_checks_the_draft_as_cof_check_does_before_writing(tmp_path: Path) -> None:
    """A draft the turn reports valid still passes the `cof check` gate
    before it lands: a document without `effects` exits 1, writing nothing."""
    result, _ = _invoke(
        [str(tmp_path / "bot"), "make a bot"],
        _fake_run("name: not_an_orchestration\n", valid=True),
    )

    assert result.exit_code == 1
    assert "failed `cof check`" in result.output
    assert list(tmp_path.iterdir()) == []


# ── Through the real wizard, with a scripted model ──

INTERPRET_MARKER = "You are interpreting a design conversation"
DECIDE_MARKER = "Should the wizard ask ONE clarifying question"
DRAFT_MARKER = "=== THIS TURN ==="
REPAIR_MARKER = "=== REPAIR TASK ==="


@dataclass
class ScriptedAdapter:
    """Answers each wizard prompt from the first reply whose marker it contains."""

    replies: dict[str, str]
    name: str = "scripted"
    prompts: list[str] = field(default_factory=list)

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
        self.prompts.append(prompt)
        for marker, text in self.replies.items():
            if marker in prompt:
                return GenerateResult(text=text, raw={"marker": marker})
        raise AssertionError(f"Unscripted prompt:\n{prompt[:400]}")

    def check(self) -> Any:  # pragma: no cover - never exercised in tests
        from circuitry.preflight import CheckResult

        return CheckResult(ok=True, missing=[])


def _turn_reply(yaml_text: str) -> str:
    return json.dumps({"say": "Built it.", "yaml": yaml_text, "done": True})


def _scripted_wizard_run(adapter: ScriptedAdapter):
    def _run(req: RunRequest) -> RunResult:
        return real_run(replace(req, adapter=adapter, skip_preflight=True))

    return _run


def test_gen_drafts_through_the_wizards_repair_loop(tmp_path: Path) -> None:
    """The real wizard runs: its first draft fails validation, the repair
    passes, and the repaired document is what `gen` writes. The model is
    never asked whether to ask a question."""
    adapter = ScriptedAdapter(
        replies={
            INTERPRET_MARKER: json.dumps(
                {
                    "intent": "Greet the user.",
                    "unknowns": [],
                    "ready_to_draft": True,
                    "reason": "Concrete.", "tools": [],
                }
            ),
            DECIDE_MARKER: "yes",
            REPAIR_MARKER: _turn_reply(VALID_DRAFT),
            DRAFT_MARKER: _turn_reply(INVALID_DRAFT),
        }
    )
    out_path = tmp_path / "bot.json"

    result, _ = _invoke(
        ["bot", "make a greeting bot", "--format", "json", "--out", str(out_path)],
        _scripted_wizard_run(adapter),
        config=CircuitryConfig(default_adapter="scripted", default_model="test"),
    )

    assert result.exit_code == 0, result.output
    assert json.loads(out_path.read_text(encoding="utf-8")) == yaml.safe_load(VALID_DRAFT)
    assert sum(REPAIR_MARKER in p for p in adapter.prompts) == 1
    assert not any(DECIDE_MARKER in p for p in adapter.prompts)


def test_gen_writes_nothing_when_the_wizards_repairs_all_fail(tmp_path: Path) -> None:
    adapter = ScriptedAdapter(
        replies={
            INTERPRET_MARKER: json.dumps(
                {
                    "intent": "Greet the user.",
                    "unknowns": [],
                    "ready_to_draft": True,
                    "reason": "Concrete.", "tools": [],
                }
            ),
            REPAIR_MARKER: _turn_reply(INVALID_DRAFT),
            DRAFT_MARKER: _turn_reply(INVALID_DRAFT),
        }
    )
    out_path = tmp_path / "bot.yml"

    result, _ = _invoke(
        ["bot", "make a greeting bot", "--out", str(out_path)],
        _scripted_wizard_run(adapter),
        config=CircuitryConfig(default_adapter="scripted", default_model="test"),
    )

    assert result.exit_code == 1
    assert "did not validate" in result.output
    assert "1_bad_name" in result.output
    assert list(tmp_path.iterdir()) == []


def test_gen_says_once_what_the_repairs_left(tmp_path: Path) -> None:
    """The draft is written: a warning doesn't make it invalid."""
    wrong_path = VALID_DRAFT.replace("template: Hi", "template: Hi {{prime.nobody.value}}")
    interpretation = {
        "intent": "Greet the user.", "unknowns": [], "ready_to_draft": True, "reason": "Concrete.", "tools": []
    }
    adapter = ScriptedAdapter(
        replies={
            INTERPRET_MARKER: json.dumps(interpretation),
            REPAIR_MARKER: _turn_reply(wrong_path),
            DRAFT_MARKER: _turn_reply(wrong_path),
        }
    )
    out_path = tmp_path / "bot.yml"

    result, _ = _invoke(
        ["bot", "make a greeting bot", "--out", str(out_path)],
        _scripted_wizard_run(adapter),
        config=CircuitryConfig(default_adapter="scripted", default_model="test"),
    )

    assert sum(REPAIR_MARKER in p for p in adapter.prompts) == 3
    assert result.exit_code == 0, result.output
    assert result.output.count("'prime.nobody' has no value") == 1
    assert result.output.count("Warning:") == 1
    assert yaml.safe_load(out_path.read_text(encoding="utf-8")) == yaml.safe_load(wrong_path)


def test_gen_says_that_the_model_could_not_be_asked_for_a_repair(tmp_path: Path) -> None:
    """The draft is valid and written. No check of the file can know of the call."""
    wrong_path = VALID_DRAFT.replace("template: Hi", "template: Hi {{prime.nobody.value}}")
    interpretation = {
        "intent": "Greet the user.", "unknowns": [], "ready_to_draft": True, "reason": "Concrete.", "tools": []
    }

    class NoRepairs(ScriptedAdapter):
        def generate(
            self, *, model: str, prompt: str, timeout_seconds: int = 120
        ) -> GenerateResult:
            if REPAIR_MARKER in prompt:
                raise RuntimeError("the network is down")
            return super().generate(model=model, prompt=prompt, timeout_seconds=timeout_seconds)

    adapter = NoRepairs(
        replies={INTERPRET_MARKER: json.dumps(interpretation), DRAFT_MARKER: _turn_reply(wrong_path)}
    )
    out_path = tmp_path / "bot.yml"

    result, _ = _invoke(
        ["bot", "make a greeting bot", "--out", str(out_path)],
        _scripted_wizard_run(adapter),
        config=CircuitryConfig(default_adapter="scripted", default_model="test"),
    )

    assert result.exit_code == 0, result.output
    assert result.output.count("The model couldn't be asked for a repair: ") == 1
    assert "the network is down" in result.output
    assert result.output.count("'prime.nobody' has no value") == 1
    assert out_path.is_file()


def test_gen_an_invalid_draft_says_its_warnings_too(tmp_path: Path) -> None:
    def _fake(req: RunRequest) -> RunResult:
        state = _wizard_state(INVALID_DRAFT, valid=False, errors=INVALID_ERRORS)
        state["prime"]["turn"]["decide"]["check"]["value"]["warnings"] = ["[a] is ignored"]
        return RunResult(ok=True, state=state, warnings=[])

    result, _ = _invoke([str(tmp_path / "bot"), "make a bot"], _fake)

    assert result.exit_code == 1
    assert "Warning: [a] is ignored" in result.output


def test_gen_keeps_the_hosts_allowlists(tmp_path: Path) -> None:
    """With retries, which it has unless told otherwise, too."""
    captured: list[RunRequest] = []
    config = CircuitryConfig(enabled_adapters=["ollama"], enabled_tools=[], enabled_plugins=[])
    for retries in ("1", "3"):
        args = ["demo", "do it", "--out", str(tmp_path / f"{retries}.yml"), "--retries", retries]
        result, _ = _invoke(args, _fake_run(captured=captured), config)
        assert result.exit_code == 0, result.output
    for request in captured:
        assert request.config is not None
        assert request.config.enabled_adapters == ["ollama"]
        assert request.config.enabled_tools == []
        assert request.config.enabled_plugins == []
    assert captured[-1].config.runtime["default_prompt_retries"] == 3
