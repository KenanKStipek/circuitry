"""Tests for backend detection module."""

from __future__ import annotations

import socket
from typing import Any
from unittest.mock import patch

from circuitry.cli.detect import (
    BackendStatus,
    DetectionResult,
    detect_all,
    detect_anthropic,
    detect_ffmpeg,
    detect_ollama,
    detect_openai,
)

# --- DetectionResult ---


def test_detection_result_available_names() -> None:
    result = DetectionResult(
        backends=[
            BackendStatus(name="ollama", available=True),
            BackendStatus(name="openai", available=False),
            BackendStatus(name="ffmpeg", available=True),
        ]
    )
    assert result.available_names == {"ollama", "ffmpeg"}


def test_detection_result_get() -> None:
    result = DetectionResult(
        backends=[
            BackendStatus(name="ollama", available=True, detail="ok"),
        ]
    )
    assert result.get("ollama") is not None
    assert result.get("ollama").available is True
    assert result.get("nonexistent") is None


# --- Ollama ---


def test_detect_ollama_success() -> None:
    mock_data = {"models": [{"name": "llama3:latest"}, {"name": "phi3:mini"}]}

    with patch("circuitry.cli.detect._curl_json_get", return_value=mock_data):
        status = detect_ollama("http://localhost:11434")

    assert status.available is True
    assert status.name == "ollama"
    assert len(status.models) == 2
    assert "llama3:latest" in status.models


def test_detect_ollama_failure() -> None:
    with patch("circuitry.cli.detect._curl_json_get", side_effect=ConnectionError("refused")):
        status = detect_ollama()

    assert status.available is False
    assert "refused" in status.detail


def test_detect_ollama_keeps_the_raw_url_separate_from_the_redacted_detail() -> None:
    """#819: `cof setup` reads the raw URL back from `.url`, never from
    `.detail`, which is redacted for display."""
    password = "pw_value_pw_value"
    base_url = f"http://alice:{password}@localhost:11434"
    mock_data = {"models": []}

    with patch("circuitry.cli.detect._curl_json_get", return_value=mock_data):
        status = detect_ollama(base_url)

    assert status.available is True
    assert status.url == base_url
    assert password not in status.detail
    assert "alice" not in status.detail


def test_detect_ollama_scrubs_a_url_from_urllibs_own_exception_text() -> None:
    """#819: urllib's own exception text (e.g. InvalidURL) may echo the
    configured URL back, userinfo included."""
    password = "pw_value_pw_value"
    base_url = f"http://alice:{password}@localhost:11434"

    def _raise(url: str, timeout: int = 5) -> Any:
        raise ValueError(f"nonnumeric port: '{url}'")

    with patch("circuitry.cli.detect._curl_json_get", side_effect=_raise):
        status = detect_ollama(base_url)

    assert status.available is False
    assert password not in status.detail
    assert "alice" not in status.detail


def _closed_port() -> int:
    """A port known to be closed on 127.0.0.1 -- never the scheme's own
    default (``:80``/``:443``), which another process on the machine
    running this test could really be listening on."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def test_detect_ollama_scrubs_the_real_invalidurl_text_with_no_mocking() -> None:
    """#819: a userinfo with no port reaches `http.client`'s own
    host/port split unstripped and raises its own credential-bearing
    `InvalidURL("nonnumeric port: ...")` -- unlike the mocked test
    above, this drives the real `urllib.request` code path against a
    closed port on 127.0.0.1, with no `_curl_json_get` mock at all, so
    it would catch a regression the mock can't.
    """
    password = "pw_value_pw_value"
    base_url = f"http://alice:{password}@127.0.0.1:{_closed_port()}"

    status = detect_ollama(base_url)

    assert status.available is False
    assert password not in status.detail
    assert "alice" not in status.detail


# --- OpenAI ---


def test_detect_ollama_against_a_real_closed_port_with_a_hidden_slash_credential() -> None:
    """#818/#819: `check_url` runs before the `Request` is ever built, so
    `http://alice:longsecret/x@127.0.0.1:<port>` -- a password hidden
    behind a `/` -- is refused with Circuitry's own redacted text, never
    urllib's own credential-bearing exception.
    """
    password = "longsecret"
    base_url = f"http://alice:{password}/x@127.0.0.1:{_closed_port()}"

    status = detect_ollama(base_url)

    assert status.available is False
    assert password not in status.detail
    assert "alice" not in status.detail


def test_detect_openai_with_key() -> None:
    with patch.dict("os.environ", {"OPENAI_API_KEY": "sk-test1234567890"}):
        status = detect_openai()

    assert status.available is True
    assert len(status.models) > 0


def test_detect_openai_detail_never_contains_key_characters() -> None:
    """#350: the detail string names the variable, never any part of the value."""
    canary = "sk-CANARYvalueNeverShown1234567890"
    with patch.dict("os.environ", {"OPENAI_API_KEY": canary}):
        status = detect_openai()

    assert canary not in status.detail
    for i in range(len(canary) - 5):
        assert canary[i : i + 6] not in status.detail
    assert status.detail == "API key set (OPENAI_API_KEY)"


def test_detect_openai_without_key() -> None:
    with patch.dict("os.environ", {}, clear=True):
        status = detect_openai()

    assert status.available is False


# --- Anthropic ---


def test_detect_anthropic_with_key() -> None:
    with patch.dict("os.environ", {"ANTHROPIC_API_KEY": "sk-ant-test1234"}):
        status = detect_anthropic()

    assert status.available is True
    assert len(status.models) > 0


def test_detect_anthropic_detail_never_contains_key_characters() -> None:
    """#350: the detail string names the variable, never any part of the value."""
    canary = "sk-ant-CANARYvalueNeverShown1234567890"
    with patch.dict("os.environ", {"ANTHROPIC_API_KEY": canary}):
        status = detect_anthropic()

    assert canary not in status.detail
    for i in range(len(canary) - 5):
        assert canary[i : i + 6] not in status.detail
    assert status.detail == "API key set (ANTHROPIC_API_KEY)"


def test_detect_anthropic_without_key() -> None:
    with patch.dict("os.environ", {}, clear=True):
        status = detect_anthropic()

    assert status.available is False


# --- ffmpeg ---


def test_detect_ffmpeg_available() -> None:
    with patch("shutil.which", return_value="/usr/bin/ffmpeg"):
        with patch("subprocess.run") as mock_run:
            mock_run.return_value.stdout = "ffmpeg version 7.1"
            status = detect_ffmpeg()

    assert status.available is True


def test_detect_ffmpeg_not_found() -> None:
    with patch("shutil.which", return_value=None):
        status = detect_ffmpeg()

    assert status.available is False


# --- detect_all ---


def test_detect_all_returns_all_backends() -> None:
    mock_data = {"models": []}
    with patch("circuitry.cli.detect._curl_json_get", side_effect=[mock_data, ConnectionError(), ConnectionError()]):
        with patch("shutil.which", return_value=None):
            with patch.dict("os.environ", {}, clear=True):
                result = detect_all()

    assert len(result.backends) == 6
    names = {b.name for b in result.backends}
    assert names == {"ollama", "llamacpp", "openai", "anthropic", "comfyui", "ffmpeg"}
