"""What recorders hear of a run, and what a wrong name in `plugins` says
(#1114)."""

from __future__ import annotations

import json
import logging
from pathlib import Path
from typing import Any

import pytest
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.runtime_plugins import load_plugins

DOCUMENT = "name: run for {{input.who}}\neffects:\n  - {name: say, type: yield, template: hi}\n"
NEEDS_INPUT = "interface: {inputs: {who: {type: string, required: true}}}\n" + DOCUMENT


def _run(
    tmp_path: Path, text: str, *, plugins: list[str], profile: str | None = None, **state: Any
) -> RunResult:
    document = tmp_path / "doc.yml"
    document.write_text(text, encoding="utf-8")
    cfg = CircuitryConfig.from_dict(
        {
            "plugins": plugins,
            "runtime": {"runtime_plugins": {"jsonl-file": {"path": str(tmp_path / "runs.jsonl")}}},
        }
    )
    return run(
        RunRequest(
            orchestration_path=document,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state=state,
            verbose=False,
            config=cfg,
            profile_name=profile,
        )
    )


def _lines(tmp_path: Path) -> list[dict[str, Any]]:
    text = (tmp_path / "runs.jsonl").read_text(encoding="utf-8")
    return [json.loads(line) for line in text.splitlines()]


JSONL = "circuitry.runtime_plugins.jsonl_file"


@pytest.mark.parametrize(
    ("text", "profile", "error"),
    [
        (NEEDS_INPUT, None, "who"),
        # Before the run knows its settings, so before its plugins are loaded.
        (DOCUMENT, "nowhere", "nowhere"),
        ("effects: [", None, "while parsing"),
    ],
    ids=["missing-input", "missing-profile", "unreadable-document"],
)
def test_a_failure_before_the_first_step_reaches_the_plugins(
    tmp_path: Path, text: str, profile: str | None, error: str
) -> None:
    result = _run(tmp_path, text, plugins=[JSONL], profile=profile)

    assert not result.ok
    lines = _lines(tmp_path)
    assert [line["event"] for line in lines] == ["run_start", "run_failure"]
    assert lines[1]["error"] == result.error
    assert error in lines[1]["error"]
    assert lines[0]["run_id"] == lines[1]["run_id"]
    assert "prime" not in result.state


def test_the_label_is_in_every_line_of_jsonl_file(tmp_path: Path) -> None:
    assert _run(tmp_path, DOCUMENT, plugins=[JSONL], input={"who": "Ada"}).ok
    lines = _lines(tmp_path)
    assert {line["event"] for line in lines} == {"run_start", "effect_complete", "run_success"}
    assert {line["label"] for line in lines} == {"run for Ada"}


def test_a_run_without_a_label_has_no_label_in_the_lines(tmp_path: Path) -> None:
    assert _run(tmp_path, DOCUMENT.split("\n", 1)[1], plugins=[JSONL]).ok
    assert all("label" not in line for line in _lines(tmp_path))


def test_a_wrong_name_is_one_sentence_with_its_place(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    (tmp_path / "doc.yml").write_text(DOCUMENT, encoding="utf-8")
    config = tmp_path / "config.json"
    config.write_text(json.dumps({"plugins": ["not_there.plugin"]}), encoding="utf-8")

    result = CliRunner().invoke(app, ["run", "doc.yml", "-c", str(config), "--tail"])

    assert result.exit_code == 0
    assert result.stdout == "hi\n"
    assert "Traceback" not in result.stderr
    assert "".join(result.stderr.split()) == "".join(
        f"Warning: {config}: 'plugins' is the old way to say what writes a run down. In its "
        'place, write {"runtime": {"record_to": [{"module": "not_there.plugin"}]}}. The old '
        "form goes on working. "
        "Warning: There is no recorder 'not_there.plugin': Python finds no module "
        f"'not_there'. It is in 'plugins' in {config}. The run goes on without it.".split()
    )

    doctor = CliRunner().invoke(app, ["doctor", "-c", str(config)], env={"COLUMNS": "400"})
    assert "There is no recorder 'not_there.plugin'" in doctor.stdout
    assert f"in 'plugins' in {config}." in doctor.stdout


def test_a_wrong_name_in_the_document_names_the_document(tmp_path: Path) -> None:
    document = tmp_path / "doc.yml"
    document.write_text("plugins: [json]\n" + DOCUMENT, encoding="utf-8")
    result = run(
        RunRequest(
            orchestration_path=document, state_path=None, out_path=None, dry_run=False,
            validate_only=False, verbose=False, config=CircuitryConfig(), trust_document=True,
        )
    )
    assert result.ok
    assert any(
        "'json' is no recorder" in warning and f"in {document}." in warning
        for warning in result.warnings
    )


@pytest.mark.parametrize("name", ["", ".relative", "not_there", "json:nothing", "json:loads "])
def test_no_wrong_name_is_logged_with_a_traceback(
    name: str, caplog: pytest.LogCaptureFixture
) -> None:
    with caplog.at_level(logging.WARNING):
        [result] = load_plugins([name])
    assert result.plugin is None and result.error
    if name != "json:loads ":
        assert result.wrong_name
        assert caplog.records == []


def test_a_module_that_a_plugin_imports_is_not_a_wrong_name(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    (tmp_path / "broken_plugin_1114.py").write_text("import not_there_1114\n", encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    [result] = load_plugins(["broken_plugin_1114"])
    assert not result.wrong_name
    assert "not_there_1114" in (result.error or "")
    assert caplog.records[0].exc_info
