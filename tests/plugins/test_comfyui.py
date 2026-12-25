"""Tests for the ComfyUI tool plugin's curl plumbing.

Covers: #280 (no argv echo in error messages), #300 (workflow body on
stdin, not `-d`), and the general curl-hygiene (`-q` first, no header on
argv) applied to every curl invocation under
`src/circuitry/plugins/`.
"""

from __future__ import annotations

import http.server
import json
import shutil
import subprocess
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import pytest
from curl_test_support import (
    assert_not_in_argv,
    assert_q_first,
    read_config_url,
    read_config_url_and_form,
)
from link_support import forbid_reading

from circuitry.plugins.comfyui import ComfyUIPlugin, _validate_image_dir


@pytest.fixture(autouse=True)
def _curl_present(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(shutil, "which", lambda n: "/usr/bin/curl" if n == "curl" else None)


class _FakePopen:
    """Wraps a `subprocess.CompletedProcess`-shaped fake result as a
    Popen-shaped one — run_tracked (#356) uses `subprocess.Popen` +
    `communicate`, not `subprocess.run`. ``on_communicate``, when given, is
    called with the `input` `communicate()` receives (the old
    `kwargs.get("input")` capture point, which moved from the Popen call
    to the communicate() call).
    """

    def __init__(
        self,
        completed: subprocess.CompletedProcess[Any],
        on_communicate: Any = None,
    ) -> None:
        self._completed = completed
        self._on_communicate = on_communicate

    @property
    def returncode(self) -> int:
        return self._completed.returncode

    def communicate(self, input: Any = None, timeout: Any = None) -> Any:
        if self._on_communicate is not None:
            self._on_communicate(input)
        return (self._completed.stdout, self._completed.stderr)

    def __enter__(self) -> _FakePopen:
        return self

    def __exit__(self, *exc: Any) -> bool:
        return False


def test_bad_scheme_refusal_never_names_a_password_in_the_base_url() -> None:
    """Issue #819: `__post_init__`'s scheme refusal echoed the raw
    `base_url`, userinfo included."""
    password = "pw_value_pw_value"
    with pytest.raises(ValueError, match="base_url must start with") as excinfo:
        ComfyUIPlugin(base_url=f"ftp://alice:{password}@localhost:8188")
    assert password not in str(excinfo.value)
    assert "alice" not in str(excinfo.value)


def test_curl_json_post_sends_body_on_stdin_not_argv(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    canary = "canary prompt text " * 20

    captured: dict[str, Any] = {}

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        captured["cmd"] = cmd
        return _FakePopen(
            subprocess.CompletedProcess(cmd, 0, stdout=json.dumps({"ok": True}), stderr=""),
            lambda input: captured.__setitem__("input", input),
        )

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    result = plugin._curl_json(
        url="http://localhost:8188/prompt",
        method="POST",
        payload={"prompt": canary},
        timeout_seconds=10,
    )
    assert result == {"ok": True}
    assert_q_first(captured["cmd"])
    assert_not_in_argv(captured["cmd"], canary)
    assert canary in (captured["input"] or "")


def test_curl_json_large_body_over_200kib_works(monkeypatch: pytest.MonkeyPatch) -> None:
    large_payload = {"image_b64": "a" * (250 * 1024)}

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        def _check_body(input: Any) -> None:
            assert len(input or "") > 200 * 1024

        return _FakePopen(
            subprocess.CompletedProcess(cmd, 0, stdout=json.dumps({"ok": True}), stderr=""),
            _check_body,
        )

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    result = plugin._curl_json(
        url="http://localhost:8188/prompt",
        method="POST",
        payload=large_payload,
        timeout_seconds=10,
    )
    assert result == {"ok": True}


def test_curl_json_failure_does_not_echo_cmd(monkeypatch: pytest.MonkeyPatch) -> None:
    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        return _FakePopen(subprocess.CompletedProcess(cmd, 22, stdout="", stderr="HTTP 500"))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    with pytest.raises(RuntimeError) as exc:
        plugin._curl_json(
            url="http://localhost:8188/prompt",
            method="POST",
            payload={"prompt": "x"},
            timeout_seconds=10,
        )
    assert "cmd=" not in str(exc.value)


def test_curl_bytes_failure_does_not_echo_cmd(monkeypatch: pytest.MonkeyPatch) -> None:
    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        return _FakePopen(subprocess.CompletedProcess(cmd, 22, stdout=b"", stderr=b"HTTP 404"))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    with pytest.raises(RuntimeError) as exc:
        plugin._curl_bytes(url="http://localhost:8188/view?x=1", timeout_seconds=10)
    assert "cmd=" not in str(exc.value)


def test_curl_bytes_uses_q_first(monkeypatch: pytest.MonkeyPatch) -> None:
    captured: dict[str, Any] = {}

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        captured["cmd"] = cmd
        return _FakePopen(subprocess.CompletedProcess(cmd, 0, stdout=b"bytes", stderr=b""))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    plugin._curl_bytes(url="http://localhost:8188/view?x=1", timeout_seconds=10)
    assert_q_first(captured["cmd"])


def test_check_uses_q_first(monkeypatch: pytest.MonkeyPatch) -> None:
    captured: dict[str, Any] = {}

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        captured["cmd"] = cmd
        return _FakePopen(subprocess.CompletedProcess(cmd, 0, stdout="", stderr=""))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    plugin.check()
    assert_q_first(captured["cmd"])


def test_curl_bytes_url_travels_through_config_not_argv(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Issue #818: `_curl_bytes` goes through the same `--config` path as
    `run_curl` -- a `base_url` with userinfo must never reach argv."""
    captured: dict[str, Any] = {}
    password = "pw_value_pw_value"

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        captured["cmd"] = cmd
        captured["url"] = read_config_url(cmd)
        return _FakePopen(subprocess.CompletedProcess(cmd, 0, stdout=b"bytes", stderr=b""))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url=f"http://alice:{password}@localhost:8188")
    plugin._curl_bytes(url=f"http://alice:{password}@localhost:8188/view?x=1", timeout_seconds=10)
    assert_not_in_argv(captured["cmd"], password, "alice")
    assert captured["url"] == f"http://alice:{password}@localhost:8188/view?x=1"


def test_curl_bytes_refuses_a_bad_scheme_before_any_io(monkeypatch: pytest.MonkeyPatch) -> None:
    """Issue #818: `check_url` runs before curl is ever invoked."""

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        raise AssertionError("curl must never run for a refused scheme")

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    with pytest.raises(ValueError, match="unsupported URL scheme"):
        plugin._curl_bytes(url="ftp://localhost:8188/view?x=1", timeout_seconds=10)


def test_upload_image_url_and_form_fields_travel_through_config_not_argv(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Issue #818: `_upload_image` goes through the same `--config` path
    as `run_curl`, with its form fields added too -- a `base_url` with
    userinfo, and the image path, must never reach argv."""
    image = tmp_path / "ref.png"
    image.write_bytes(b"\x89PNG\r\n\x1a\n")
    captured: dict[str, Any] = {}
    password = "pw_value_pw_value"

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        captured["cmd"] = cmd
        captured["url"], captured["form"] = read_config_url_and_form(cmd)
        return _FakePopen(
            subprocess.CompletedProcess(cmd, 0, stdout=json.dumps({"name": "ref.png"}), stderr="")
        )

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url=f"http://alice:{password}@localhost:8188")
    plugin._upload_image(image_path=str(image), timeout_seconds=10)
    assert_not_in_argv(captured["cmd"], password, "alice", str(image))
    assert captured["url"] == f"http://alice:{password}@localhost:8188/upload/image"
    assert ("image", f"@{image}") in captured["form"]
    assert ("type", "input") in captured["form"]
    assert ("overwrite", "true") in captured["form"]


def test_upload_image_refuses_a_bad_port_before_reading_the_file(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Issue #818: `check_url` runs before the reference image is read
    (a bad scheme is already refused by `__post_init__`, so this uses an
    out-of-range port instead to exercise the same ordering). The image
    path itself does not exist: `run_curl` would also refuse the port
    before ever invoking curl, so a valid image can't tell this test
    apart from a build that calls `check_url` too late, right before
    `run_curl`, instead of before `_validate_image_path` reads the
    file -- a missing path can, since `_validate_image_path` raises
    `FileNotFoundError`, not the port's `ValueError`, if it ever runs
    first."""
    missing_image = tmp_path / "does-not-exist.png"

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        raise AssertionError("curl must never run for a refused port")

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:99999")
    with pytest.raises(ValueError, match="invalid port"):
        plugin._upload_image(image_path=str(missing_image), timeout_seconds=10)


def test_check_url_travels_through_config_not_argv(monkeypatch: pytest.MonkeyPatch) -> None:
    """Issue #818: `check()` goes through the same `--config` path as
    `run_curl` -- a `base_url` with userinfo must never reach argv."""
    captured: dict[str, Any] = {}
    password = "pw_value_pw_value"

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        captured["cmd"] = cmd
        captured["url"] = read_config_url(cmd)
        return _FakePopen(subprocess.CompletedProcess(cmd, 0, stdout="", stderr=""))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url=f"http://alice:{password}@localhost:8188")
    result = plugin.check()
    assert result.ok is True
    assert_not_in_argv(captured["cmd"], password, "alice")
    assert captured["url"] == f"http://alice:{password}@localhost:8188/system_stats"


def test_check_masks_userinfo_in_the_missing_host_text(monkeypatch: pytest.MonkeyPatch) -> None:
    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        return _FakePopen(subprocess.CompletedProcess(cmd, 7, stdout="", stderr=""))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://user:secret@localhost:8188")
    result = plugin.check()
    assert result.ok is False
    assert "host:http://localhost:8188" in result.missing
    assert not any("secret" in m for m in result.missing)


def test_upload_image_failure_does_not_echo_cmd(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    image = tmp_path / "ref.png"
    image.write_bytes(b"\x89PNG\r\n\x1a\n")

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        return _FakePopen(subprocess.CompletedProcess(cmd, 22, stdout="", stderr="HTTP 500"))

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    with pytest.raises(RuntimeError) as exc:
        plugin._upload_image(image_path=str(image), timeout_seconds=10)
    assert "cmd=" not in str(exc.value)


def test_upload_image_uses_q_first(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    image = tmp_path / "ref.png"
    image.write_bytes(b"\x89PNG\r\n\x1a\n")
    captured: dict[str, Any] = {}

    def fake_run(cmd: list[str], **kwargs: Any) -> Any:
        captured["cmd"] = cmd
        return _FakePopen(
            subprocess.CompletedProcess(
                cmd, 0, stdout=json.dumps({"name": "ref.png"}), stderr=""
            )
        )

    monkeypatch.setattr(subprocess, "Popen", fake_run)
    plugin = ComfyUIPlugin(base_url="http://localhost:8188")
    plugin._upload_image(image_path=str(image), timeout_seconds=10)
    assert_q_first(captured["cmd"])


# ---------------------------------------------------------------------------
# End to end: a local HTTP server standing in for ComfyUI itself.
# ---------------------------------------------------------------------------

_IMAGE_BYTES = b"FAKEPNGDATA" * 10
_PROMPT_ID = "pid-1"


class _FakeComfyUIHandler(http.server.BaseHTTPRequestHandler):
    captured_prompt_body: bytes = b""

    def _json(self, payload: dict[str, Any]) -> None:
        body = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", 0))
        type(self).captured_prompt_body = self.rfile.read(length)
        self._json({"prompt_id": _PROMPT_ID})

    def do_GET(self) -> None:
        if self.path.startswith(f"/history/{_PROMPT_ID}"):
            self._json(
                {
                    _PROMPT_ID: {
                        "outputs": {
                            "9": {
                                "images": [
                                    {
                                        "filename": "out.png",
                                        "subfolder": "",
                                        "type": "output",
                                    }
                                ]
                            }
                        }
                    }
                }
            )
        elif self.path.startswith("/view"):
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.end_headers()
            self.wfile.write(_IMAGE_BYTES)
        else:
            self.send_response(404)
            self.end_headers()

    def log_message(self, *args: Any) -> None:  # quiet test output
        pass


@contextmanager
def _fake_comfyui_server() -> Iterator[str]:
    server = http.server.HTTPServer(("127.0.0.1", 0), _FakeComfyUIHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        thread.join(timeout=5)


@pytest.mark.skipif(shutil.which("curl") is None, reason="curl not on PATH")
def test_execute_end_to_end_against_local_server_with_large_prompt(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Real curl, real local server, no mocking of subprocess.run: proves
    the whole queue -> poll -> view round trip works, that a prompt over
    200 KiB reaches the server intact, and that it never touches argv."""
    large_prompt = "canary prompt " * 20000  # well over 200 KiB
    assert len(large_prompt.encode()) > 200 * 1024

    calls: list[list[str]] = []
    real_popen = subprocess.Popen

    def spying_run(cmd: list[str], **kwargs: Any) -> Any:
        calls.append(cmd)
        return real_popen(cmd, **kwargs)

    monkeypatch.setattr(subprocess, "Popen", spying_run)
    monkeypatch.chdir(tmp_path)

    with _fake_comfyui_server() as base_url:
        plugin = ComfyUIPlugin(
            base_url=base_url,
            default_model="test-ckpt",
            image_dir="./images",
            poll_interval=0.01,
        )
        result = plugin.execute(
            params={"prompt": large_prompt, "model": "test-ckpt"},
            timeout_seconds=10,
        )

    saved_path = Path(str(result.value))
    assert saved_path.read_bytes() == _IMAGE_BYTES
    assert large_prompt.encode() in _FakeComfyUIHandler.captured_prompt_body

    for cmd in calls:
        assert_q_first(cmd)
        assert_not_in_argv(cmd, large_prompt[:200])


@pytest.mark.parametrize("image_dir", ["../out", "link", "circle/../link", "closed"])
def test_an_image_dir_stays_in_the_working_directory(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, image_dir: str
) -> None:
    work = tmp_path / "work"
    work.mkdir()
    for name in ("link", "closed"):
        (work / name).symlink_to(tmp_path)
    (work / "circle").symlink_to("circle")
    forbid_reading(work / "closed", monkeypatch)
    monkeypatch.chdir(work)
    with pytest.raises(ValueError, match=r"is outside the allowed base|can't be followed"):
        _validate_image_dir(image_dir)
    assert _validate_image_dir("images/new") == work.resolve() / "images" / "new"
