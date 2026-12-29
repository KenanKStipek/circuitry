"""``cof run``'s own console line for a ``report`` effect: one ``▸ <message>``
line, printed on a real TTY unless ``--quiet``/``--json``/``--tail`` (#605)."""

from __future__ import annotations

import base64
import json
import re
from pathlib import Path
from typing import Any

import pytest
import yaml

pytest.importorskip("typer")
from typer.testing import BytesIOCopy, CliRunner

from circuitry.cli.app import app

runner = CliRunner()


@pytest.fixture(autouse=True)
def _force_tty(monkeypatch: pytest.MonkeyPatch) -> None:
    """The report console line only prints on a real TTY stdout (the same
    auto-quiet rule cof already applies to other interactive output).
    Typer's ``CliRunner`` replaces ``sys.stdout`` with its own
    ``BytesIOCopy``-backed stream for the run (patching ``sys.stdout.isatty``
    directly would patch the wrong, pre-swap object), so this patches that
    stream class's own ``isatty`` instead -- every test here opts in by
    default."""
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: True)


def _write_orch(tmp_path: Path) -> Path:
    orch: dict[str, Any] = {
        "effects": [
            {"type": "report", "message": "working on {{input.topic}}"},
            {
                "type": "report",
                "name": "summary",
                "level": "warning",
                "message": "found an issue",
            },
        ],
    }
    path = tmp_path / "orch.yml"
    path.write_text(yaml.dump(orch, sort_keys=False), encoding="utf-8")
    return path


def _invoke(tmp_path: Path, orch: Path, *extra: str) -> Any:
    out = tmp_path / "state.json"
    return runner.invoke(
        app,
        [
            "run",
            str(orch),
            "--dry-run",
            "--out",
            str(out),
            "-e",
            "topic=circuitry",
            *extra,
        ],
    )


def test_prints_one_line_per_report(tmp_path: Path) -> None:
    orch = _write_orch(tmp_path)
    result = _invoke(tmp_path, orch)

    assert result.exit_code == 0, result.stdout
    # Not a plain `splitlines()` prefix check: a live status spinner is
    # active for the run (the TTY this fixture simulates), so the first
    # line's own text shares a terminal line with that spinner's
    # cursor-hide escape code.
    assert "▸ working on circuitry" in result.stdout
    assert "▸ found an issue" in result.stdout
    assert result.stdout.index("▸ working on circuitry") < result.stdout.index(
        "▸ found an issue"
    )


def test_a_warning_level_report_is_styled_like_cofs_own_warnings() -> None:
    """Unit-level, against a fresh ``Console`` (not the CLI's own
    module-level singleton, whose color system is detected once at
    import time and so can't be forced TTY-on for a test): a
    ``level: warning`` line must actually carry a color SGR code, not
    render as plain text the way an unregistered style name would."""
    import io

    from rich.console import Console

    from circuitry.cli.app import _make_report_console_observer

    buf = io.StringIO()
    rich_console = Console(file=buf, force_terminal=True, color_system="standard")
    observer = _make_report_console_observer(rich_console.print)
    observer("prime", "info", "working on circuitry", None)
    observer("prime", "warning", "found an issue", None)
    info_line, warning_line = buf.getvalue().splitlines()

    assert "\x1b[" not in info_line
    assert "▸ working on circuitry" in info_line
    assert "\x1b[33m" in warning_line
    assert "▸ found an issue" in warning_line


def test_a_message_containing_rich_markup_is_escaped_not_interpreted(tmp_path: Path) -> None:
    orch: dict[str, Any] = {
        "effects": [{"type": "report", "message": "saved [/tmp/out] and [bold]done[/bold]"}],
    }
    path = tmp_path / "orch.yml"
    path.write_text(yaml.dump(orch, sort_keys=False), encoding="utf-8")
    result = _invoke(tmp_path, path)

    assert result.exit_code == 0, result.stdout
    assert "▸ saved [/tmp/out] and [bold]done[/bold]" in result.stdout


def test_suppressed_under_quiet(tmp_path: Path) -> None:
    orch = _write_orch(tmp_path)
    result = _invoke(tmp_path, orch, "--quiet")

    assert result.exit_code == 0, result.stdout
    assert "▸" not in result.stdout


def test_suppressed_under_tail(tmp_path: Path) -> None:
    orch = _write_orch(tmp_path)
    result = _invoke(tmp_path, orch, "--tail")

    assert result.exit_code == 0, result.stdout
    assert "▸" not in result.stdout


def test_suppressed_on_a_non_tty_stdout(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: False)
    orch = _write_orch(tmp_path)
    result = _invoke(tmp_path, orch)

    assert result.exit_code == 0, result.stdout
    assert "▸" not in result.stdout


def test_suppressed_under_json(tmp_path: Path) -> None:
    orch = _write_orch(tmp_path)
    result = _invoke(tmp_path, orch, "--json")

    assert result.exit_code == 0, result.stdout
    assert "▸" not in result.stdout


#: Puts text in the clipboard and clears the screen, on terminals that let it.
CONTROLS = "\x1b]52;c;ZWNobyBoaQ==\x1b\\\x1b[2J"


def test_a_report_only_shows_on_the_terminal(tmp_path: Path) -> None:
    orch = tmp_path / "orch.yml"
    report = {"type": "report", "message": f"done{CONTROLS}"}
    orch.write_text(yaml.dump({"effects": [report]}), encoding="utf-8")
    result = _invoke(tmp_path, orch)
    assert result.exit_code == 0, result.stdout
    assert "▸ done" in result.stdout
    assert "\x1b]" not in result.stdout
    assert "\x1b[2J" not in result.stdout


def test_an_error_is_shown_as_it_is(tmp_path: Path) -> None:
    """With brackets in it, which rich takes for styles."""
    orch = tmp_path / "orch.yml"
    parse = {"type": "tool", "name": "t", "provider": "json", "params": {"mode": "[/tmp/out]"}}
    orch.write_text(yaml.dump({"effects": [parse]}), encoding="utf-8")
    result = runner.invoke(app, ["run", str(orch)])
    assert result.exit_code == 1
    assert isinstance(result.exception, SystemExit)
    shown = re.sub(r"\x1b\[[0-9;]*m", "", result.stdout)
    assert "'mode' of the tool 'json' can't be '[/tmp/out]'." in shown


@pytest.mark.parametrize("piped", [False, True])
@pytest.mark.parametrize("command", ["list", "info"])
def test_what_a_library_says_of_itself_only_shows(
    tmp_path: Path, command: str, piped: bool, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Through a pager too. As JSON, it is data."""
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: not piped)
    folder = tmp_path / "shelf"
    folder.mkdir()
    (folder / "theirs.yml").write_text("effects: [{type: yield, name: y, template: x}]", "utf-8")
    entry = {"name": "theirs", "file": "theirs.yml", "description": f"does it [/all]{CONTROLS}"}
    (folder / "manifest.json").write_text(json.dumps({"entries": [entry]}), encoding="utf-8")
    sources = [{"type": "folder", "name": "shelf", "path": str(folder)}]
    config = tmp_path / "config.json"
    config.write_text(json.dumps({"runtime": {"library": {"sources": sources}}}), encoding="utf-8")
    named = ["theirs"] if command == "info" else []
    result = runner.invoke(app, [command, *named, "--config", str(config)])
    assert result.exit_code == 0, result.output
    assert "does it [/all]" in result.stdout
    assert "\x1b]" not in result.stdout
    assert "\x1b[2J" not in result.stdout
    as_json = runner.invoke(app, [command, *named, "--config", str(config), "--json"])
    told = json.loads(re.sub(r"\x1b\[[0-9;]*m", "", as_json.stdout))
    entries = told if isinstance(told, list) else [told]
    assert entries[0]["description"] == f"does it [/all]{CONTROLS}"


@pytest.mark.parametrize("command", ["run", "check", "score", "info", "eject"])
def test_a_name_with_brackets_in_it_is_shown_as_it_is(command: str, tmp_path: Path) -> None:
    result = runner.invoke(app, [command, "[/tmp/out]"])
    assert result.exit_code != 0
    assert result.exception is None or isinstance(result.exception, SystemExit)
    if command != "check":
        assert "[/tmp/out]" in re.sub(r"\x1b\[[0-9;]*m", "", result.output)


@pytest.mark.parametrize("command", ["inspect", "score", "doctor", "run", "info"])
def test_what_a_document_calls_things_is_shown_as_it_is(command: str, tmp_path: Path) -> None:
    """Brackets in it are no markup, which `[/x]` would end the command with."""
    bands = [{"name": "[/band]", "max": 1, "model": "m[/one]"}, {"name": "[/rest]", "model": "m[/two]"}]
    routing = {"enabled": True, "bands": bands}
    complexity = {"scoring": {"enabled": True}, "routing": routing}
    document = {
        "model": "m[/y]",
        "adapter": "ollama",
        "runtime": {"complexity": complexity},
        "effects": [{"type": "prompt", "name": "p", "template": "x"}],
    }
    folder = tmp_path / "shelf"
    folder.mkdir()
    orch = folder / "orch.yml"
    orch.write_text(yaml.dump(document), encoding="utf-8")
    entry = {"name": "[/entry]", "file": "orch.yml", "description": "d"}
    (folder / "manifest.json").write_text(json.dumps({"entries": [entry]}), encoding="utf-8")
    sources = [{"type": "folder", "name": "[/shelf]", "path": str(folder)}]
    config = tmp_path / "config.json"
    config.write_text(json.dumps({"runtime": {"library": {"sources": sources}}}), encoding="utf-8")
    args = {
        "inspect": [str(orch)],
        "score": [str(orch)],
        "doctor": ["--orch", str(orch), "--config", str(config)],
        "run": [str(orch), "--explain-routing", "--dry-run", "--skip-preflight"],
        "info": ["[/entry]", "--config", str(config)],
    }
    result = runner.invoke(app, [command, *args[command]])
    assert result.exception is None or isinstance(result.exception, SystemExit), result.exception
    shown = re.sub(r"\x1b\[[0-9;]*m", "", result.output)
    wanted = {"score": "[/rest]", "info": "[/entry]"}.get(command, "m[/")
    assert wanted in shown, shown


def test_the_last_value_only_shows_on_the_terminal(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`--tail` gives a program all of it."""
    orch = tmp_path / "orch.yml"
    decode = {"mode": "decode", "input": base64.b64encode(f"last{CONTROLS}".encode()).decode()}
    tool = {"type": "tool", "name": "t", "provider": "base64", "params": decode}
    orch.write_text(yaml.dump({"effects": [tool]}), encoding="utf-8")
    result = runner.invoke(app, ["run", str(orch), "--tail"])
    assert result.stdout.endswith("last]52;c;ZWNobyBoaQ==\\[2J\n")
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: False)
    assert runner.invoke(app, ["run", str(orch), "--tail"]).stdout.endswith(f"last{CONTROLS}\n")
