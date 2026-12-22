"""`meta.exit_code` of a step whose process exits non-zero (#963)."""

from __future__ import annotations

import stat
import sys
from pathlib import Path
from typing import Any

import pytest

from circuitry.core.prompt import RetryPolicyDef
from circuitry.core.store import Store
from circuitry.core.tool import ToolDefinition, ToolRuntime
from circuitry.plugins._subprocess import ProcessExitError
from circuitry.plugins.factory import build_plugin

#: Every tool that reports `failed (exit N)`: its provider, the binary it runs, its params, and
#: its error text around the binary's own path.
_FAILING_TOOLS: list[tuple[str, str, dict[str, Any], str]] = [
    ("shell", "emit", {"command": "emit", "allowed_commands": ["emit"]}, "{bin} failed (exit 7): boom"),
    ("git", "git", {"args": ["status"]}, "{bin} failed (exit 7): boom"),
    (
        "ffmpeg",
        "ffmpeg",
        {"input": "in.mp4", "output": "out.mp4"},
        "ffmpeg failed (exit 7)\ncmd: {bin} -y -i in.mp4 out.mp4\nstderr: boom",
    ),
    (
        "diff_patch",
        "patch",
        {"mode": "patch", "patch": "x", "target": "{tmp}/target.txt"},
        "diff_patch: patch failed (exit 7): boom",
    ),
    ("gpg", "gpg", {"mode": "decrypt", "input": "x"}, "gpg failed (exit 7): boom"),
    (
        "pdf_render",
        "weasyprint",
        {"input": "<p>x</p>", "output": "{tmp}/out.pdf"},
        "pdf_render: weasyprint failed (exit 7): boom",
    ),
]


def _fake_binary(directory: Path, name: str, body: str) -> Path:
    path = directory / name
    path.write_text(f"#!{sys.executable}\nimport sys, time\n{body}\n", encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return path


def _run(provider: str, params: dict[str, Any], **fields: Any) -> dict[str, Any]:
    store = Store({})
    defn = ToolDefinition(
        name="step", provider=provider, params=params, on_error="continue", **fields
    )
    ToolRuntime(defn).execute(store=store, ctx={})
    node: dict[str, Any] = store.state["step"]
    return node


@pytest.mark.parametrize(
    ("provider", "binary", "params", "message"),
    _FAILING_TOOLS,
    ids=[case[0] for case in _FAILING_TOOLS],
)
def test_a_nonzero_exit_records_its_code(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    provider: str,
    binary: str,
    params: dict[str, Any],
    message: str,
) -> None:
    path = _fake_binary(tmp_path, binary, 'print("partial"); sys.stderr.write("boom"); sys.exit(7)')
    monkeypatch.setenv("PATH", str(tmp_path))
    (tmp_path / "target.txt").write_text("a\n", encoding="utf-8")
    params = {
        key: value.replace("{tmp}", str(tmp_path)) if isinstance(value, str) else value
        for key, value in params.items()
    }

    node = _run(provider, params, retries=RetryPolicyDef(max_attempts=2, backoff_ms=0))

    meta = node["meta"]
    assert meta["error"] == message.replace("{bin}", str(path))
    assert meta["exit_code"] == 7
    assert meta["stdout"] is None
    assert meta["stderr"] is None
    assert [attempt["exit_code"] for attempt in meta["attempts"]] == [7, 7]

    # An embedding caller's `except RuntimeError` still catches it.
    with pytest.raises(RuntimeError) as raised:
        build_plugin(plugin_name=provider, runtime={}).execute(params=params, timeout_seconds=30)
    assert isinstance(raised.value, ProcessExitError)
    assert raised.value.exit_code == 7


def test_a_timeout_and_a_missing_binary_record_no_code(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _fake_binary(tmp_path, "emit", "time.sleep(30)")
    monkeypatch.setenv("PATH", str(tmp_path))

    timed_out = _run("shell", {"command": "emit", "allowed_commands": ["emit"]}, timeout_ms=1000)
    assert "exceeded timeout of 1s" in timed_out["meta"]["error"]
    assert timed_out["meta"]["exit_code"] is None

    missing = _run("shell", {"command": "absent", "allowed_commands": ["absent"]})
    assert missing["meta"]["error"]
    assert missing["meta"]["exit_code"] is None


def test_a_passing_retry_clears_the_failed_attempts_code(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    marker = tmp_path / "ran"
    _fake_binary(
        tmp_path,
        "emit",
        f"import pathlib\nm = pathlib.Path({str(marker)!r})\nif m.exists(): sys.exit(0)\n"
        "m.touch(); sys.exit(4)",
    )
    monkeypatch.setenv("PATH", str(tmp_path))

    node = _run(
        "shell",
        {"command": "emit", "allowed_commands": ["emit"]},
        retries=RetryPolicyDef(max_attempts=2, backoff_ms=0),
    )

    assert node["meta"]["error"] is None
    assert node["meta"]["exit_code"] == 0
    assert [attempt["exit_code"] for attempt in node["meta"]["attempts"]] == [4, 0]
