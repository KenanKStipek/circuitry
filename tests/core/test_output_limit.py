"""``max_output_mb``: what one tool step brings back has a limit (#1093)."""

from __future__ import annotations

import gc
import gzip
import io
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any

import pytest

from circuitry.core.cancellation import _communicate_promptly, run_tracked
from circuitry.core.output_limit import (
    OutputLimit,
    OutputLimitExceeded,
    output_limited_to,
    read_limited,
    resolve_output_limit,
    step_output_limit,
)
from circuitry.core.prompt import RetryPolicyDef
from circuitry.core.store import Store
from circuitry.core.tool import ToolDefinition, ToolRuntime
from circuitry.secrets import SecretValues

_HUNDRED_BYTES = 100 / (1024 * 1024)


def _run_step(
    provider: str, params: dict[str, Any], *, on_write: Any = None, **definition: Any
) -> dict[str, Any]:
    state: dict[str, Any] = {}
    store = Store(state)
    if on_write is not None:
        store.on_write = on_write
    ToolRuntime(
        ToolDefinition(
            name="step", provider=provider, params=params, on_error="continue", **definition
        )
    ).execute(store=store, ctx={})
    return dict(state["step"])


def _python(code: str, **params: Any) -> dict[str, Any]:
    return {
        "command": "python3",
        "allowed_commands": ["python3"],
        "args": ["-c", code],
        **params,
    }


@pytest.mark.parametrize(
    ("params", "plugins", "limited", "expected", "raised_with"),
    [
        ({}, {}, False, "10 MB", "params.max_output_mb"),
        ({}, {"max_output_mb": 3}, False, "3 MB", "params.max_output_mb"),
        ({}, {"max_output_mb": 3, "git": {"max_output_mb": 0.5}}, False, "0.5 MB", "params.max_output_mb"),
        ({}, {"max_output_mb": 3, "gh": {"max_output_mb": 0.5}}, False, "3 MB", "params.max_output_mb"),
        ({"max_output_mb": 40}, {"max_output_mb": 3}, False, "40 MB", "params.max_output_mb"),
        ({"max_output_mb": " 2.0 "}, {}, False, "2 MB", "params.max_output_mb"),
        ({"max_output_mb": None}, {}, False, "10 MB", "params.max_output_mb"),
        ({"max_output_mb": 40}, {}, True, "10 MB", "runtime.plugins.git.max_output_mb in the config"),
        ({"max_output_mb": 40}, {"max_output_mb": 50}, True, "40 MB", "params.max_output_mb"),
        ({"max_output_mb": 1}, {}, True, "1 MB", "params.max_output_mb"),
    ],
)
def test_where_a_steps_limit_comes_from(
    params: dict[str, Any], plugins: dict[str, Any], limited: bool, expected: str, raised_with: str
) -> None:
    limit = resolve_output_limit(
        params, provider="git", runtime_config={"plugins": plugins}, limited=limited
    )
    assert (str(limit), limit.raised_with) == (expected, raised_with)


@pytest.mark.parametrize("value", [0, -1, True, "", "ten", "1e3", "-1", [], float("nan"), float("inf")])
def test_a_limit_that_is_no_number_over_0_is_refused(value: Any) -> None:
    with pytest.raises(ValueError, match=r"^params\.max_output_mb must be a number of megabytes"):
        resolve_output_limit(
            {"max_output_mb": value}, provider="git", runtime_config={}, limited=False
        )
    with pytest.raises(ValueError, match=r"^runtime\.plugins\.git\.max_output_mb must be"):
        resolve_output_limit(
            {},
            provider="git",
            runtime_config={"plugins": {"git": {"max_output_mb": value}}},
            limited=False,
        )


def test_a_very_large_limit_does_not_overflow() -> None:
    for mb in (1e308, 10**400):
        assert OutputLimit(mb).max_bytes > 1 << 50


def test_a_program_over_the_limit_is_stopped_with_everything_it_started(tmp_path: Path) -> None:
    beat = tmp_path / "beat"
    child = f"import time\nwhile True: open({str(beat)!r}, 'a').write('x'); time.sleep(0.05)"
    code = (
        "import subprocess, sys, time\n"
        f"subprocess.Popen([sys.executable, '-c', {child!r}])\n"
        f"while not __import__('os').path.exists({str(beat)!r}): time.sleep(0.01)\n"
        "while True: print('line')"
    )
    with output_limited_to(OutputLimit(_HUNDRED_BYTES)), pytest.raises(OutputLimitExceeded):
        run_tracked([sys.executable, "-c", code], timeout=30, new_session=True)
    time.sleep(0.2)
    size = beat.stat().st_size
    time.sleep(0.3)
    assert beat.stat().st_size == size


def test_a_step_over_the_limit_is_not_tried_again() -> None:
    node = _run_step(
        "shell",
        _python("while True: print('line')", max_output_mb=_HUNDRED_BYTES),
        retries=RetryPolicyDef(max_attempts=3, backoff_ms=1),
    )
    assert "the limit for one step, and it was stopped" in node["meta"]["error"]
    assert "retries_used" not in node["meta"]
    assert node["value"] is None
    assert node["meta"]["exit_code"] is None


def test_the_limit_holds_while_the_step_is_watched() -> None:
    node = _run_step(
        "shell",
        _python("while True: print('line')", max_output_mb=_HUNDRED_BYTES),
        on_write=lambda *_: None,
    )
    assert "the limit for one step" in node["meta"]["error"]
    assert "live" not in node["meta"]


def test_what_came_before_the_cut_ends_with_a_whole_character() -> None:
    code = "import sys; sys.stdout.buffer.write('é'.encode() * 100 + b'\\r\\n')"
    with output_limited_to(OutputLimit(101 / (1024 * 1024))), pytest.raises(
        OutputLimitExceeded
    ) as raised:
        run_tracked([sys.executable, "-c", code], timeout=30)
    assert raised.value.printed["stdout"] == "é" * 50


def test_output_up_to_the_limit_is_what_it_was_without_one() -> None:
    cmd = [sys.executable, "-c", r"import sys; sys.stdout.buffer.write(b'a\r\nb'); sys.stderr.write('e')"]
    plain = run_tracked(cmd, timeout=30)
    with output_limited_to(OutputLimit()):
        limited = run_tracked(cmd, timeout=30)
        assert run_tracked(cmd, timeout=30, text=False).stdout == b"a\r\nb"
    assert (limited.stdout, limited.stderr, limited.returncode) == ("a\nb", "e", 0)
    assert (plain.stdout, plain.stderr) == (limited.stdout, limited.stderr)


def test_a_program_that_ends_is_not_waited_for() -> None:
    with output_limited_to(OutputLimit()):
        run_tracked([sys.executable, "-c", ""], timeout=30, input="unread" * 100_000)
        with pytest.raises(subprocess.TimeoutExpired):
            run_tracked([sys.executable, "-c", "import time; time.sleep(30)"], timeout=0.3)


def test_the_limit_is_the_steps_alone() -> None:
    assert step_output_limit() is None
    with output_limited_to(OutputLimit(1)):
        with output_limited_to(None):
            assert step_output_limit() is None
        assert step_output_limit() == OutputLimit(1)
    assert step_output_limit() is None


def test_a_secret_the_cut_went_through_leaves_no_part_of_it() -> None:
    secrets = SecretValues()
    secrets.values["key"] = "abcdef"
    secrets.add("abcdef", "[secret:key]")
    assert secrets.scrub_cut("one abcdef two abcd") == "one [secret:key] two "
    assert secrets.scrub_cut("nothing here") == "nothing here"


def test_a_packed_input_is_counted_unpacked() -> None:
    import base64

    packed = base64.b64encode(gzip.compress(b"x" * 1_000_000)).decode()
    node = _run_step(
        "gzip", {"mode": "decompress", "input": packed, "max_output_mb": _HUNDRED_BYTES}
    )
    assert node["meta"]["error"].startswith("gzip: the unpacked input has more than")


def test_a_csv_file_over_the_limit_is_refused_by_its_size(tmp_path: Path) -> None:
    path = tmp_path / "rows.csv"
    path.write_text("a,b\n" * 100)
    params = {"mode": "parse", "input": str(path), "from_path": True}
    node = _run_step("csv", {**params, "max_output_mb": _HUNDRED_BYTES})
    assert "rows.csv has 400 bytes, more than" in node["meta"]["error"]
    assert len(_run_step("csv", params)["value"]) == 99


def test_a_read_never_asks_for_much_more_than_the_limit() -> None:
    asked: list[int] = []

    class Endless(io.RawIOBase):
        def read(self, size: int = -1) -> bytes:
            asked.append(size)
            return b"x" * size

    with output_limited_to(OutputLimit(1)), pytest.raises(OutputLimitExceeded):
        read_limited(Endless(), "it")
    assert sum(asked) == 1024 * 1024 + 1


class _Packed(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = gzip.compress(b"x" * 1_000_000)
        self.send_response(200)
        self.send_header("Content-Encoding", "gzip")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET

    def log_message(self, format: str, *args: Any) -> None:
        pass


@pytest.fixture
def packed_url() -> Iterator[str]:
    server = HTTPServer(("127.0.0.1", 0), _Packed)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_port}/"
    server.shutdown()
    server.server_close()
    thread.join()


@pytest.mark.parametrize(("provider", "params"), [("web_fetch", {"mode": "html"}), ("webhook", {})])
def test_a_packed_body_is_counted_unpacked(
    provider: str, params: dict[str, Any], packed_url: str
) -> None:
    pytest.importorskip("requests")
    over = _run_step(provider, {"url": packed_url, **params, "max_output_mb": 0.5})
    assert over["meta"]["error"].startswith("the response body has more than 0.5 MB")
    assert _run_step(provider, {"url": packed_url, **params})["value"] == "x" * 1_000_000


def test_a_body_curl_fetched_is_named_as_one(packed_url: str) -> None:
    from circuitry.curl_support import run_curl

    with output_limited_to(OutputLimit(_HUNDRED_BYTES)), pytest.raises(
        OutputLimitExceeded, match=r"^the response body has more than"
    ):
        run_curl(url=packed_url, timeout_seconds=10, text=False)


def test_a_reader_left_behind_by_a_timeout_takes_nothing_from_a_later_step(tmp_path: Path) -> None:
    """A program's own child that survives the timeout goes on printing into the
    pipe the step left. It has to stay open for its reader: closed, its number
    is free for the next step's pipe while that reader still uses it."""
    go, broken = tmp_path / "go", tmp_path / "broken"
    survivor = (
        "import os, time\n"
        "def wait_until(done, seconds):\n"
        "    end = time.monotonic() + seconds\n"
        "    while not done() and time.monotonic() < end: time.sleep(0.01)\n"
        f"wait_until(lambda: os.path.exists({str(go)!r}), 20)\n"
        "def stray():\n"
        "    try: os.write(1, b'stray')\n"
        f"    except OSError: open({str(broken)!r}, 'w').close(); return True\n"
        "wait_until(stray, 3)\n"
    )
    parent = (
        "import subprocess, sys, time\n"
        f"subprocess.Popen([sys.executable, '-c', {survivor!r}])\n"
        "time.sleep(30)\n"
    )
    numbers = (
        "import os, time\n"
        f"open({str(go)!r}, 'w').close()\n"
        "for number in range(100): os.write(1, b'%d\\n' % number); time.sleep(0.01)\n"
    )
    with output_limited_to(OutputLimit()):
        with pytest.raises(subprocess.TimeoutExpired):
            run_tracked([sys.executable, "-c", parent], timeout=2)
        gc.collect()
        after = run_tracked([sys.executable, "-c", numbers], timeout=30)
    assert after.stdout.split() == [str(number) for number in range(100)]
    assert not broken.exists()


def test_a_reader_that_goes_over_just_as_it_ends_is_noticed() -> None:
    """Between two looks of the loop in `_communicate_promptly`: the reader isn't
    over the limit yet when it is asked, and is done right after."""
    done = threading.Event()
    exceeded = OutputLimitExceeded("it has", OutputLimit())

    def over_limit() -> OutputLimitExceeded | None:
        if done.is_set():
            return exceeded
        done.set()
        return None

    with subprocess.Popen([sys.executable, "-c", ""]) as proc:
        with pytest.raises(OutputLimitExceeded):
            _communicate_promptly(
                proc, input=None, timeout=30, reader_done_events=[done], over_limit=over_limit
            )


class _Redirecting(BaseHTTPRequestHandler):
    """`/endless` and `/broken` lead to `/`, with a body that never ends and one
    that isn't what its header says."""

    sent = 0

    def do_GET(self) -> None:
        if self.path == "/":
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")
            return
        self.send_response(302)
        self.send_header("Location", "/")
        if self.path == "/broken":
            self.send_header("Content-Encoding", "gzip")
            self.send_header("Content-Length", "6")
            self.end_headers()
            self.wfile.write(b"broken")
            return
        self.end_headers()
        self.close_connection = True
        try:
            # An end after all, for a client that reads it whole.
            for _ in range(256):
                self.wfile.write(b"x" * 65536)
                type(self).sent += 65536
        except OSError:
            pass

    do_POST = do_GET

    def log_message(self, format: str, *args: Any) -> None:
        pass


@pytest.fixture
def redirecting_url() -> Iterator[str]:
    _Redirecting.sent = 0
    server = HTTPServer(("127.0.0.1", 0), _Redirecting)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_port}"
    server.shutdown()
    server.server_close()
    thread.join()


@pytest.mark.parametrize("provider", ["web_fetch", "webhook", "linear"])
def test_a_redirects_own_body_has_the_limit_too(
    provider: str, redirecting_url: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    pytest.importorskip("requests")
    params: dict[str, Any] = {"url": f"{redirecting_url}/endless"}
    if provider == "linear":
        monkeypatch.setattr("circuitry.plugins.linear._LINEAR_ENDPOINT", params.pop("url"))
        monkeypatch.setenv("LINEAR_API_KEY", "key")
        params = {"mode": "query", "query": "{ viewer { id } }"}
    node = _run_step(provider, {**params, "max_output_mb": 0.5})
    assert node["meta"]["error"].startswith("the response body has more than 0.5 MB")
    assert _Redirecting.sent < 16 * 1024 * 1024


def test_a_redirect_with_a_broken_body_is_followed(redirecting_url: str) -> None:
    pytest.importorskip("requests")
    node = _run_step("web_fetch", {"url": f"{redirecting_url}/broken", "mode": "html"})
    assert node["value"] == "ok"
