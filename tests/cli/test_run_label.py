"""`cof run`'s label: the document's own top-level `name:` template (#908), or
`--label` (#752) — the CLI entry point. `core/test_label.py` covers the
clean/render functions directly; this covers wiring: precedence, where it
lands (`--out`'s `runtime.last_run.label`, `--events`' `run_start`), resume,
and `use` children never contributing one.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

pytest.importorskip("typer")
from typer.testing import BytesIOCopy, CliRunner

from circuitry.cli.app import _label_override_header_line, app

runner = CliRunner()


def _write(path: Path, content: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def _last_run(out: Path) -> dict:
    return json.loads(out.read_text(encoding="utf-8"))["runtime"]["last_run"]


def _tool_step(name: str = "t") -> str:
    return (
        f"  - type: tool\n    name: {name}\n    provider: json\n"
        "    params:\n      input: '1'\n"
    )


def test_label_rendered_from_the_name_and_an_input(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: 'ticket {{input.ticket}}'\n"
        "interface:\n  inputs:\n    ticket: {type: string, default: '42'}\n"
        "effects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    result = runner.invoke(app, ["run", str(orch), "--out", str(out), "--quiet"])
    assert result.exit_code == 0, result.output
    assert _last_run(out)["label"] == "ticket 42"


def test_labels_a_limited_document_run_by_library_name(tmp_path: Path) -> None:
    folder = tmp_path / "lib"
    _write(
        folder / "scoped_doc.yml",
        "name: 'ticket {{input.ticket}}'\n"
        "interface:\n  inputs:\n    ticket: {type: string, default: '42'}\n"
        "effects:\n" + _tool_step(),
    )
    config = tmp_path / "config.json"
    config.write_text(
        json.dumps(
            {
                "default_adapter": "openai",
                "default_model": "gpt-test",
                "runtime": {
                    "library": {
                        "sources": [{"type": "folder", "name": "local", "path": str(folder)}]
                    }
                },
            }
        ),
        encoding="utf-8",
    )
    out = tmp_path / "out.json"
    result = runner.invoke(
        app, ["run", "scoped_doc", "-c", str(config), "--out", str(out), "--quiet"]
    )
    assert result.exit_code == 0, result.output
    assert _last_run(out)["label"] == "ticket 42"


def test_label_override_header_line_escapes_rich_markup() -> None:
    assert _label_override_header_line("[/x]") == "[bold]Label (override):[/bold] \\[/x]"


def test_label_override_header_line_is_none_when_cleaning_empties_it() -> None:
    assert _label_override_header_line("   ") is None


def test_cli_label_markup_does_not_crash_the_run_header(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A `--label` value that looks like Rich markup must not raise
    `MarkupError` when the run header prints it (not under `--quiet`/`--json`,
    so on a terminal, which the test harness's own stdout isn't).
    """
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: True)
    orch = _write(tmp_path / "doc.yml", "effects:\n" + _tool_step())
    result = runner.invoke(app, ["run", str(orch), "--label", "[/x]"])
    assert result.exit_code == 0, result.output
    assert "Label (override): [/x]" in result.output


def test_no_label_key_when_document_has_none(tmp_path: Path) -> None:
    orch = _write(tmp_path / "doc.yml", "effects:\n" + _tool_step())
    out = tmp_path / "out.json"
    result = runner.invoke(app, ["run", str(orch), "--out", str(out), "--quiet"])
    assert result.exit_code == 0, result.output
    assert "label" not in _last_run(out)


def test_missing_input_renders_empty_no_label_no_warning(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: '{{input.ticket}}'\neffects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    result = runner.invoke(app, ["run", str(orch), "--out", str(out), "--quiet"])
    assert result.exit_code == 0, result.output
    assert "label" not in _last_run(out)
    assert "Warning:" not in result.output


def test_cli_label_wins_over_document_name(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: 'from the document'\neffects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    result = runner.invoke(
        app, ["run", str(orch), "--out", str(out), "--label", "from the flag", "--quiet"]
    )
    assert result.exit_code == 0, result.output
    assert _last_run(out)["label"] == "from the flag"


def test_cli_label_literal_text_not_rendered(tmp_path: Path) -> None:
    orch = _write(tmp_path / "doc.yml", "effects:\n" + _tool_step())
    out = tmp_path / "out.json"
    result = runner.invoke(
        app,
        ["run", str(orch), "--out", str(out), "--label", "{{input.ticket}}", "--quiet"],
    )
    assert result.exit_code == 0, result.output
    assert _last_run(out)["label"] == "{{input.ticket}}"


def test_malformed_name_template_warns_once_and_run_succeeds(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: '{{#open'\neffects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    result = runner.invoke(app, ["run", str(orch), "--out", str(out)])
    assert result.exit_code == 0, result.output
    assert "label" not in _last_run(out)
    assert result.output.count("Warning:") == 1
    assert "malformed Mustache template" in result.output
    assert "the run continues without a name" in result.output


def test_control_characters_and_overlong_label_are_cleaned(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: \"{{input.raw}}\"\n"
        "interface:\n  inputs:\n    raw: {type: string, required: true}\n"
        "effects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    raw = "a\x1b[31mb\x07c" + "x" * 70
    result = runner.invoke(
        app, ["run", str(orch), "--out", str(out), "-e", f"raw={raw}", "--quiet"]
    )
    assert result.exit_code == 0, result.output
    label = _last_run(out)["label"]
    assert label == ("abc" + "x" * 70)[:64]
    assert len(label) == 64


def test_use_childs_own_name_is_ignored(tmp_path: Path) -> None:
    _write(
        tmp_path / "child.yml",
        "name: 'child label should never surface'\neffects:\n" + _tool_step("ct"),
    )
    orch = _write(
        tmp_path / "parent.yml",
        "name: 'parent label'\neffects:\n"
        "  - type: use\n    name: child_use\n    path: child.yml\n",
    )
    out = tmp_path / "out.json"
    result = runner.invoke(app, ["run", str(orch), "--out", str(out), "--quiet"])
    assert result.exit_code == 0, result.output
    assert _last_run(out)["label"] == "parent label"


def test_events_run_start_carries_the_label_right_after_orchestration(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: 'ticket 42'\neffects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    events = tmp_path / "events.jsonl"
    result = runner.invoke(
        app, ["run", str(orch), "--out", str(out), "--events", str(events), "--quiet"]
    )
    assert result.exit_code == 0, result.output
    run_start = json.loads(events.read_text(encoding="utf-8").splitlines()[0])
    assert run_start["ev"] == "run_start"
    assert run_start["label"] == "ticket 42"
    keys = list(run_start.keys())
    assert keys.index("label") == keys.index("orchestration") + 1


def test_events_run_start_omits_label_when_unlabelled(tmp_path: Path) -> None:
    orch = _write(tmp_path / "doc.yml", "effects:\n" + _tool_step())
    out = tmp_path / "out.json"
    events = tmp_path / "events.jsonl"
    result = runner.invoke(
        app, ["run", str(orch), "--out", str(out), "--events", str(events), "--quiet"]
    )
    assert result.exit_code == 0, result.output
    run_start = json.loads(events.read_text(encoding="utf-8").splitlines()[0])
    assert "label" not in run_start


def test_live_state_carries_the_label(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: 'ticket 42'\neffects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    live_state = tmp_path / "live.json"
    result = runner.invoke(
        app,
        ["run", str(orch), "--out", str(out), "--live-state", str(live_state), "--quiet"],
    )
    assert result.exit_code == 0, result.output
    live = json.loads(live_state.read_text(encoding="utf-8"))
    assert live["runtime"]["last_run"]["label"] == "ticket 42"


def test_resume_without_label_re_renders_from_the_same_inputs(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: 'ticket {{input.ticket}}'\n"
        "interface:\n  inputs:\n    ticket: {type: string, default: '1'}\n"
        "effects:\n" + _tool_step(),
    )
    out1 = tmp_path / "out1.json"
    result = runner.invoke(
        app, ["run", str(orch), "--out", str(out1), "-e", "ticket=99", "--quiet"]
    )
    assert result.exit_code == 0, result.output
    assert _last_run(out1)["label"] == "ticket 99"

    out2 = tmp_path / "out2.json"
    result = runner.invoke(
        app,
        [
            "run", str(orch), "--resume", "last", "--state", str(out1),
            "--out", str(out2), "--quiet",
        ],
    )
    assert result.exit_code == 0, result.output
    assert _last_run(out2)["label"] == "ticket 99"


def test_resume_with_label_flag_wins(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: 'ticket {{input.ticket}}'\n"
        "interface:\n  inputs:\n    ticket: {type: string, default: '1'}\n"
        "effects:\n" + _tool_step(),
    )
    out1 = tmp_path / "out1.json"
    result = runner.invoke(
        app, ["run", str(orch), "--out", str(out1), "-e", "ticket=99", "--quiet"]
    )
    assert result.exit_code == 0, result.output

    out2 = tmp_path / "out2.json"
    result = runner.invoke(
        app,
        [
            "run", str(orch), "--resume", "last", "--state", str(out1),
            "--out", str(out2), "--label", "resumed override", "--quiet",
        ],
    )
    assert result.exit_code == 0, result.output
    assert _last_run(out2)["label"] == "resumed override"


def test_last_replays_the_label(tmp_path: Path) -> None:
    """`--last` replays every stashed argument, `--label` included — even
    the stashed `--out` wins over a fresh invocation's own, the same as
    every other replayed flag, so this writes back to `out1` again."""
    orch = _write(
        tmp_path / "doc.yml",
        "effects:\n" + _tool_step(),
    )
    out1 = tmp_path / "out1.json"
    result = runner.invoke(
        app,
        ["run", str(orch), "--out", str(out1), "--label", "stashed label", "--quiet"],
    )
    assert result.exit_code == 0, result.output
    assert _last_run(out1)["label"] == "stashed label"

    result = runner.invoke(app, ["run", "--last", "--quiet"])
    assert result.exit_code == 0, result.output
    assert _last_run(out1)["label"] == "stashed label"


def test_a_top_level_label_is_refused_saying_to_use_name(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "label: 'ticket 42'\neffects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    result = runner.invoke(app, ["run", str(orch), "--out", str(out), "--quiet"])
    assert result.exit_code == 1, result.output
    assert "top level: key 'label' is now 'name' — use name: instead." in result.output


def test_a_description_changes_nothing_about_the_run(tmp_path: Path) -> None:
    orch = _write(
        tmp_path / "doc.yml",
        "name: 'ticket 42'\ndescription: Says what this does.\neffects:\n" + _tool_step(),
    )
    out = tmp_path / "out.json"
    result = runner.invoke(app, ["run", str(orch), "--out", str(out), "--quiet"])
    assert result.exit_code == 0, result.output
    assert "Warning" not in result.output
    assert _last_run(out)["label"] == "ticket 42"
    assert "Says what this does." not in out.read_text(encoding="utf-8")
