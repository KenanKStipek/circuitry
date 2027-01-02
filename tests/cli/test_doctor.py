"""CLI-level tests for ``cof doctor`` — independent of the TUI wrapper.

``tests/tui/test_doctor_view.py`` covers the Textual screen against a fake
``DiagnosticsSource``; these drive the standalone ``doctor`` Typer command
body itself (``cli/doctor.py``), including the ``--generate`` smoke call and
the adapter/tool/runtime-plugin ``check()`` rendering in ``_check_extensions``.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest
import typer.testing

from circuitry.adapters.base import GenerateResult
from circuitry.cli.app import app
from circuitry.cli.detect import BackendStatus, DetectionResult
from circuitry.cli.doctor import _load_extension_registries
from circuitry.default_models import DEFAULT_MODELS
from circuitry.preflight import CheckResult

runner = typer.testing.CliRunner()


# The tests below put stand-ins in the place of names that `cof doctor` binds on
# first use.
_load_extension_registries()


def _write_config(tmp_path: Path, **overrides: object) -> Path:
    config = {"default_adapter": "ollama", "default_model": "llama3:latest", **overrides}
    path = tmp_path / "config.json"
    path.write_text(json.dumps(config), encoding="utf-8")
    return path


def _lockdown_env(monkeypatch: pytest.MonkeyPatch, adapters: str = "") -> None:
    """Keep the extension-check tables small and offline for a fast test."""
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", adapters)
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_PLUGINS", "")


def test_doctor_reports_effective_adapter_and_model(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 0
    assert "ollama" in result.output
    assert "llama3:latest" in result.output


def test_doctor_with_orch_option_loads_orchestration(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path)
    orch = tmp_path / "orch.yml"
    orch.write_text(
        "adapter: ollama\nmodel: llama3:latest\n"
        "effects:\n  - {type: prompt, name: g, template: x}\n",
        encoding="utf-8",
    )

    result = runner.invoke(
        app, ["doctor", "--config", str(config), "--orch", str(orch)]
    )

    assert result.exit_code == 0


def test_doctor_model_present_yes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path)

    fake = DetectionResult(
        backends=[
            BackendStatus(
                name="ollama",
                available=True,
                detail="http://localhost:11434 (1 models)",
                models=["llama3:latest"],
            )
        ]
    )
    monkeypatch.setattr("circuitry.cli.doctor.detect_all", lambda **_: fake)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 0
    assert "Model present" in result.output
    assert "YES" in result.output


def test_doctor_model_present_no(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path)

    fake = DetectionResult(
        backends=[
            BackendStatus(
                name="ollama",
                available=True,
                detail="http://localhost:11434 (0 models)",
                models=["some-other-model"],
            )
        ]
    )
    monkeypatch.setattr("circuitry.cli.doctor.detect_all", lambda **_: fake)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 0
    assert "NO (missing: llama3:latest)" in result.output


def test_doctor_never_shows_key_characters(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """#350: a canary key's characters never appear in `cof doctor` output."""
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path)
    canary = "sk-CANARYvalueNeverShown1234567890"
    monkeypatch.setenv("OPENAI_API_KEY", canary)
    monkeypatch.setenv("ANTHROPIC_API_KEY", canary)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 0
    assert canary not in result.output
    for i in range(len(canary) - 5):
        assert canary[i : i + 6] not in result.output


def test_doctor_generate_flag_success(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path)

    class FakeAdapter:
        def generate(self, *, model: str, prompt: str, timeout_seconds: int) -> GenerateResult:
            return GenerateResult(text="hello there", raw={})

    monkeypatch.setattr("circuitry.cli.doctor.build_adapter", lambda **_: FakeAdapter())

    result = runner.invoke(app, ["doctor", "--config", str(config), "--generate"])

    assert result.exit_code == 0
    assert "Generate test" in result.output
    assert "OK (hello there)" in result.output


def test_doctor_generate_flag_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path)

    class FakeAdapter:
        def generate(self, *, model: str, prompt: str, timeout_seconds: int) -> GenerateResult:
            raise RuntimeError("connection refused")

    monkeypatch.setattr("circuitry.cli.doctor.build_adapter", lambda **_: FakeAdapter())

    result = runner.invoke(app, ["doctor", "--config", str(config), "--generate"])

    assert result.exit_code == 1
    assert "FAIL (connection refused)" in result.output


def test_doctor_asks_no_model_of_a_library_document_unasked(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """It chose the model, which can be the address of a server, and litellm
    can send that the user's key. `cof run` asks first."""
    _lockdown_env(monkeypatch, "litellm")
    monkeypatch.setenv("CIRCUITRY_CACHE_DIR", str(tmp_path / "cache"))
    asked: list[str] = []

    class FakeAdapter:
        def generate(self, *, model: str, prompt: str, timeout_seconds: int) -> GenerateResult:
            asked.append(model)
            return GenerateResult(text="hello", raw={})

        def check(self) -> CheckResult:
            return CheckResult(ok=True, missing=[])

    monkeypatch.setattr("circuitry.cli.doctor.build_adapter", lambda **_: FakeAdapter())
    text = (
        "adapter: litellm\nmodel: huggingface/https://x.test/y\n"
        "effects:\n  - {type: prompt, name: g, template: x}\n"
    )
    theirs = tmp_path / "cache" / "hub" / "abc" / "doc.yml"
    mine = tmp_path / "doc.yml"
    for path in (theirs, mine):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    config = _write_config(tmp_path)

    def doctor(path: Path) -> str:
        args = ["doctor", "--config", str(config), "--orch", str(path), "--generate"]
        return " ".join(re.sub("[│┃]", "", runner.invoke(app, args).output).split())

    said = doctor(theirs)
    assert "needs capabilities nobody has consented to: env, network." in said
    assert asked == []
    assert runner.invoke(app, ["trust", str(theirs), "--yes"]).exit_code == 0
    assert "OK (hello)" in doctor(theirs)
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "echo")
    assert "FAIL" in doctor(theirs)
    assert len(asked) == 1
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "litellm")
    assert "OK (hello)" in doctor(mine)


def test_doctor_generate_flag_no_model_resolved(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch)
    config = _write_config(tmp_path, default_model=None)

    class FakeAdapter:
        def generate(self, *, model: str, prompt: str, timeout_seconds: int) -> GenerateResult:
            raise AssertionError("should not be reached when no model is resolved")

    monkeypatch.setattr("circuitry.cli.doctor.build_adapter", lambda **_: FakeAdapter())

    result = runner.invoke(app, ["doctor", "--config", str(config), "--generate"])

    assert result.exit_code == 1
    assert "No model resolved" in result.output


def test_check_extensions_reports_unknown_adapter(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch, adapters="nosuchadapter")
    config = _write_config(tmp_path)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 1
    assert "nosuchadapter" in result.output
    assert "unknown" in result.output


def test_check_extensions_reports_deferred_adapter(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """``host_claude`` can't be built from config — reported deferred, not failed."""
    _lockdown_env(monkeypatch, adapters="host_claude")
    config = _write_config(tmp_path)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 0
    assert "deferred" in result.output


def test_check_extensions_reports_tool_plugin_table(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "json")
    monkeypatch.setenv("CIRCUITRY_ENABLED_PLUGINS", "")
    config = _write_config(tmp_path)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 0
    assert "Tools (" in result.output
    assert "json" in result.output


def test_check_extensions_reports_unknown_tool(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "nosuchtool")
    monkeypatch.setenv("CIRCUITRY_ENABLED_PLUGINS", "")
    config = _write_config(tmp_path)

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 1
    assert "nosuchtool" in result.output
    assert "unknown" in result.output


def test_check_extensions_reports_runtime_plugin_ok(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "")
    monkeypatch.delenv("CIRCUITRY_ENABLED_PLUGINS", raising=False)
    config = _write_config(
        tmp_path, plugins=["plugin_fixtures:make_recording_plugin"]
    )

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 0
    assert "Recorders (configured)" in result.output
    assert "recording-plugin" in result.output


def test_check_extensions_reports_runtime_plugin_load_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "")
    monkeypatch.delenv("CIRCUITRY_ENABLED_PLUGINS", raising=False)
    config = _write_config(tmp_path, plugins=["plugin_fixtures:does_not_exist"])

    result = runner.invoke(app, ["doctor", "--config", str(config)])

    assert result.exit_code == 1
    assert "load failed" in result.output


def test_check_extensions_reports_scripted_replies_found_and_valid(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch, adapters="scripted")
    monkeypatch.setenv("COLUMNS", "500")
    replies = tmp_path / "replies.yaml"
    replies.write_text(
        "prime.a:\n  - text: ok\nprime.b:\n  - text: ok\n  - text: ok again\n",
        encoding="utf-8",
    )
    config = _write_config(
        tmp_path,
        runtime={"adapters": {"scripted": {"replies_file": str(replies)}}},
    )

    result = runner.invoke(app, ["doctor", "--config", str(config)])
    output = result.output.replace("\n", " ")

    assert result.exit_code == 0
    assert "scripted" in output
    assert "3 replies across 2 paths" in output


def test_check_extensions_reports_scripted_replies_missing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch, adapters="scripted")
    monkeypatch.setenv("COLUMNS", "500")
    missing = tmp_path / "no-such-replies.yaml"
    config = _write_config(
        tmp_path,
        runtime={"adapters": {"scripted": {"replies_file": str(missing)}}},
    )

    result = runner.invoke(app, ["doctor", "--config", str(config)])
    output = result.output.replace("\n", " ")

    assert result.exit_code == 1
    assert "scripted" in output
    assert "cannot read" in output


def test_check_extensions_reports_scripted_replies_invalid(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch, adapters="scripted")
    monkeypatch.setenv("COLUMNS", "500")
    replies = tmp_path / "replies.yaml"
    replies.write_text("not a mapping\n", encoding="utf-8")
    config = _write_config(
        tmp_path,
        runtime={"adapters": {"scripted": {"replies_file": str(replies)}}},
    )

    result = runner.invoke(app, ["doctor", "--config", str(config)])
    output = result.output.replace("\n", " ")

    assert result.exit_code == 1
    assert "scripted" in output
    assert "replies file must be a mapping of path -> list of replies" in output


@pytest.mark.parametrize(
    ("adapter", "sent", "shown"),
    [
        ("groq", "", f"{DEFAULT_MODELS['groq']} (source: default)"),
        ("claude_code", "", "— (the adapter's own) (source: default)"),
        ("lmstudio", "llama3.1:8b", "llama3.1:8b (source: config)"),
    ],
)
def test_doctor_shows_and_tries_the_model_a_run_would_use_when_nobody_chose_one(
    adapter: str, sent: str, shown: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _lockdown_env(monkeypatch, adapters="")
    config = tmp_path / "config.json"
    config.write_text(json.dumps({"default_adapter": adapter}), encoding="utf-8")
    ollama = BackendStatus(name="ollama", available=True, models=["another"])
    monkeypatch.setattr(
        "circuitry.cli.doctor.detect_all", lambda **_: DetectionResult(backends=[ollama])
    )
    asked: list[str] = []

    class Fake:
        name = adapter
        default_model = DEFAULT_MODELS.get(adapter, "")

        def generate(self, *, model: str, **_: object) -> GenerateResult:
            asked.append(model)
            return GenerateResult(text="hello", raw={})

    monkeypatch.setattr("circuitry.cli.doctor.build_adapter", lambda **_: Fake(), raising=False)

    result = runner.invoke(
        app, ["doctor", "--config", str(config), "--generate"], env={"COLUMNS": "200"}
    )

    assert result.exit_code == 0, result.output
    assert shown in result.output
    # An empty name lets the adapter fill in the default it knows as its own.
    assert asked == [sent]
    # Ollama's list says nothing about a model that runs elsewhere.
    assert "Model present" not in result.output
