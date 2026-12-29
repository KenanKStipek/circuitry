"""How long a call to a model may take (#1164), side by side on both engines:
the same document against a server that writes its reply piece by piece, with
small limits from the setting that only tests have. Not a
`tests/conformance/cases/` case: its mock server sends a reply in one piece."""

from __future__ import annotations

import http.server
import json
import os
import signal
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from circuitry.reply_limit import AGENT_CLI_SECONDS, FIRST_BYTE_SECONDS, SILENCE_SECONDS

from . import harness

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX signals and scripts")

ENGINES = ["cof", "electricity"]

#: What a server writes, and the pause before each part.
Script = list[tuple[float, str]]


def _chunk(delta: dict[str, str]) -> str:
    return f"data: {json.dumps({'choices': [{'delta': delta, 'finish_reason': None}]})}\n\n"


PING = ": ping\n"
#: A line that comes in pieces, which are something, too.
WORD = [(0.2, part) for part in ("data: ", _chunk({"content": "hi"})[6:])]
END = [(0.0, "data: [DONE]\n\n")]
PLAIN = json.dumps({"choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}]})


class _Server(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, script: Script) -> None:
        self.script = script
        self.asked = threading.Event()
        self.over = threading.Event()
        super().__init__(("127.0.0.1", 0), _Handler)


class _Handler(http.server.BaseHTTPRequestHandler):
    server: _Server

    def do_POST(self) -> None:
        self.rfile.read(int(self.headers["Content-Length"]))
        # Headers at once: they aren't a part of the reply.
        self.send_response(200)
        self.end_headers()
        self.server.asked.set()
        try:
            for pause, text in self.server.script:
                if self.server.over.wait(pause):
                    return
                self.wfile.write(text.encode())
                self.wfile.flush()
        except OSError:
            pass

    def log_message(self, *args: object) -> None:
        pass


@pytest.fixture
def serve() -> Iterator[Any]:
    servers: list[_Server] = []

    def start(script: Script) -> _Server:
        server = _Server(script)
        servers.append(server)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return server

    yield start
    for server in servers:
        server.over.set()
        server.shutdown()
        server.server_close()


@pytest.fixture(scope="module")
def electricity_binary() -> Path | None:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    return binary


@pytest.fixture(params=ENGINES)
def engine(request: pytest.FixtureRequest) -> list[str]:
    if request.param == "cof":
        return [sys.executable, "-m", "circuitry.cli.app", "run", "--quiet"]
    binary = request.getfixturevalue("electricity_binary")
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return [str(binary), "run", "--quiet"]


def _start(
    engine: list[str],
    folder: Path,
    *,
    adapter: str,
    settings: dict[str, Any],
    limits: str | None,
    effect: dict[str, Any],
    tools: dict[str, Any] | None = None,
    others: dict[str, Any] | None = None,
    arguments: tuple[str, ...] = (),
) -> subprocess.Popen[str]:
    config = {"runtime": {"adapters": {adapter: settings, **(others or {})}, "tools": tools or {}}}
    (folder / "config.json").write_text(json.dumps(config))
    document = {"model": "m", "adapter": adapter, "effects": [effect]}
    (folder / "document.yml").write_text(json.dumps(document))
    env = harness._sandboxed_env(folder, folder / "home")
    if limits is not None:
        env["CIRCUITRY_TEST_REPLY_LIMITS"] = limits
    return subprocess.Popen(
        [*engine, "document.yml", "--config", "config.json", "--out", "out.json", *arguments],
        cwd=folder,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def _ask(engine: list[str], folder: Path, **kwargs: Any) -> tuple[int, dict[str, Any]]:
    kwargs.setdefault("effect", {"type": "prompt", "name": "ask", "template": "?"})
    process = _start(engine, folder, **kwargs)
    stdout, stderr = process.communicate(timeout=harness.DEFAULT_TIMEOUT_SECONDS)
    assert (folder / "out.json").exists(), f"{stdout}\n{stderr}"
    whole = json.loads((folder / "out.json").read_text())
    assert "prime" in whole, f"{whole}\n{stdout}\n{stderr}"
    state = whole["prime"]["ask"]
    assert "live" not in state["meta"]
    return process.returncode, state


def test_a_stream_goes_on_past_every_limit_while_something_comes(
    engine: list[str], serve: Any, tmp_path: Path
) -> None:
    server = serve([(0.1, PING)] * 13 + WORD * 2 + END)
    settings = {"base_url": f"http://127.0.0.1:{server.server_port}/v1"}
    code, state = _ask(
        engine, tmp_path, adapter="lmstudio", settings=settings, limits="1.2,1.2,1.2"
    )
    assert (code, state["value"]) == (0, "hihi")


SET = "`runtime.adapters.lmstudio.timeout_seconds`"
ANOTHER = f" To wait longer, set {SET}: it limits the whole call instead."
TRICKLE = [(0.2, PING)] * 50


@pytest.mark.parametrize(
    ("script", "limits", "settings", "step", "words"),
    [
        ([(9, "")], "0.5,30,30", {}, {}, "nothing came for 0.5 seconds." + ANOTHER),
        (
            [(0, PING), (9, "")],
            "30,0.5,30",
            {},
            {},
            "nothing more came for 0.5 seconds." + ANOTHER,
        ),
        (
            TRICKLE,
            "30,30,0.6",
            {"stream": False},
            {},
            "the reply wasn't complete after 0.6 seconds, the limit for one that isn't streamed."
            + ANOTHER,
        ),
        (
            TRICKLE,
            "30,30,30",
            {"timeout_seconds": 1},
            {},
            f"the call took longer than the 1 second of {SET}. Raise it to wait longer.",
        ),
        (
            TRICKLE,
            "30,30,30",
            {"timeout_seconds": 60},
            {"timeout_ms": 700},
            (
                "the call took longer than the 1 second of the prompt's `timeout_ms`. "
                "Raise it to wait longer."
            ),
        ),
    ],
    ids=["first-byte", "middle", "not-streamed", "set-for-the-adapter", "set-for-the-prompt"],
)
def test_the_limit_that_ends_a_call_is_named(
    script: Script,
    limits: str,
    settings: dict[str, Any],
    step: dict[str, Any],
    words: str,
    engine: list[str],
    serve: Any,
    tmp_path: Path,
) -> None:
    url = f"http://127.0.0.1:{serve(script).server_port}/v1"
    code, state = _ask(
        engine,
        tmp_path,
        adapter="lmstudio",
        settings={"base_url": url, **settings},
        limits=limits,
        effect={"type": "prompt", "name": "ask", "template": "?", **step},
    )
    assert code == 1
    error = (
        f"OpenAI-compatible request failed (curl exit 28) model='m' url={url}/chat/completions: "
        f"curl: (28) {words}"
    )
    assert f"'error': {error!r}," in state["meta"]["error"]


def test_a_question_in_a_condition_has_the_same_limits(
    engine: list[str], serve: Any, tmp_path: Path
) -> None:
    url = f"http://127.0.0.1:{serve([(9, '')]).server_port}/v1"
    question = {
        "type": "if",
        "name": "ask",
        "if": {"mode": "model", "template": "?"},
        "then": [{"type": "yield", "name": "y", "template": "1"}],
    }
    code, state = _ask(
        engine,
        tmp_path,
        adapter="lmstudio",
        settings={"base_url": url},
        limits="0.5,30,30",
        effect=question,
    )
    assert code == 1
    assert ("nothing came for 0.5 seconds." + ANOTHER) in state["meta"]["error"]


@pytest.mark.parametrize(
    ("step", "tools", "words"),
    [
        ({"timeout_ms": 700}, {}, "the 1 second of the tool's `timeout_ms`"),
        ({}, {"timeout_seconds": 1}, "the 1 second of `runtime.tools.timeout_seconds`"),
    ],
    ids=["of-the-step", "of-the-config"],
)
def test_the_expect_of_a_tool_names_the_tools_limit(
    step: dict[str, Any],
    tools: dict[str, Any],
    words: str,
    engine: list[str],
    serve: Any,
    tmp_path: Path,
) -> None:
    url = f"http://127.0.0.1:{serve(TRICKLE).server_port}/v1"
    tool = {
        "type": "tool",
        "name": "ask",
        "provider": "json",
        "params": {"mode": "parse", "input": "1"},
        "expect": {"mode": "model", "template": "?"},
        **step,
    }
    code, state = _ask(
        engine,
        tmp_path,
        adapter="lmstudio",
        settings={"base_url": url, "timeout_seconds": 60},
        limits="30,30,30",
        effect=tool,
        tools=tools,
    )
    assert code == 1
    assert (
        f"curl: (28) the call took longer than {words}. Raise it to wait longer."
        in state["meta"]["error"]
    )


@pytest.mark.parametrize(
    ("body", "limits", "settings", "words"),
    [
        ("exec sleep 9", "0.5,30,30", {}, "nothing came for 0.5 seconds."),
        ("echo '{}'; exec sleep 9", "30,0.5,30", {}, "nothing more came for 0.5 seconds."),
        (
            "while sleep 0.2; do echo '{}'; done",
            "30,30,0.6",
            {"stream": False},
            "the reply wasn't complete after 0.6 seconds, the limit for one that isn't streamed.",
        ),
    ],
    ids=["first-byte", "middle", "not-streamed"],
)
def test_a_silent_coding_agent_is_stopped(
    body: str,
    limits: str,
    settings: dict[str, Any],
    words: str,
    engine: list[str],
    tmp_path: Path,
) -> None:
    fake = tmp_path / "pi"
    fake.write_text(f"#!/bin/sh\n{body}\n")
    fake.chmod(0o755)
    code, state = _ask(
        engine, tmp_path, adapter="pi", settings={"binary": str(fake), **settings}, limits=limits
    )
    assert code == 1
    error = (
        f"pi was stopped with everything it started: {words} To wait longer, set "
        "`runtime.adapters.pi.timeout_seconds`: it limits the whole call instead."
    )
    assert f"'error': {error!r}," in state["meta"]["error"]


def test_a_coding_agent_goes_on_for_as_long_as_it_writes(
    engine: list[str], tmp_path: Path
) -> None:
    fake = tmp_path / "pi"
    fake.write_text("#!/bin/sh\nfor i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14; do sleep 0.1; echo '{}'; done\nexit 3\n")
    fake.chmod(0o755)
    code, state = _ask(
        engine, tmp_path, adapter="pi", settings={"binary": str(fake)}, limits="1.2,1.2,1.2"
    )
    assert code == 1
    assert "'error': 'pi exited with code 3" in state["meta"]["error"]


@pytest.mark.parametrize(("sent", "code"), [(signal.SIGINT, 130), (signal.SIGTERM, 143)])
def test_a_signal_ends_the_wait_for_the_first_byte_at_once(
    sent: signal.Signals, code: int, engine: list[str], serve: Any, tmp_path: Path
) -> None:
    server = serve([(60, "")])
    process = _start(
        engine,
        tmp_path,
        adapter="lmstudio",
        settings={"base_url": f"http://127.0.0.1:{server.server_port}/v1"},
        limits=None,
        effect={"type": "prompt", "name": "ask", "template": "?"},
    )
    try:
        assert server.asked.wait(20)
        os.kill(process.pid, sent)
        process.communicate(timeout=30)
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
    assert process.returncode == code


def _limits_while_running(engine: list[str], folder: Path, **kwargs: Any) -> list[Any]:
    """`meta.live.limit` of each attempt, in the order they ran, `None` for
    one that has none. Ends the run once *wanted* attempts have been seen."""
    wanted: int = kwargs.pop("wanted")
    process = _start(engine, folder, arguments=("--live-state", "live.json"), limits=None, **kwargs)
    seen: dict[int, Any] = {}
    deadline = time.monotonic() + 40
    try:
        while len(seen) < wanted:
            assert time.monotonic() < deadline, f"only these attempts were ever seen: {seen}"
            assert process.poll() is None, process.communicate()
            time.sleep(0.05)
            try:
                state = json.loads((folder / "live.json").read_text())
                live = state["prime"]["ask"]["meta"]["live"]
            except (OSError, json.JSONDecodeError, KeyError):
                continue
            assert live["v"] == 1
            assert "limit" not in live or list(live).index("limit") == list(live).index("streaming") + 1
            seen[live["attempt"]] = live.get("limit")
        process.send_signal(signal.SIGTERM)
        process.communicate(timeout=30)
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
    assert '"limit"' not in (folder / "live.json").read_text()
    assert '"limit"' not in (folder / "out.json").read_text()
    return [seen[attempt] for attempt in sorted(seen)]


NOBODY_SET_ONE = {"first_byte_s": FIRST_BYTE_SECONDS, "silence_s": SILENCE_SECONDS}


@pytest.mark.parametrize(
    ("settings", "step", "limit"),
    [
        ({}, {}, NOBODY_SET_ONE),
        ({"stream": False}, {}, {"whole_s": 600}),
        ({"timeout_seconds": 90}, {}, {"whole_s": 90, "set_by": SET}),
        (
            {"timeout_seconds": 90},
            {"timeout_ms": 59_001},
            {"whole_s": 60, "set_by": "the prompt's `timeout_ms`"},
        ),
    ],
    ids=["streamed", "not-streamed", "set-for-the-adapter", "set-for-the-prompt"],
)
def test_a_running_attempt_says_what_ends_it(
    settings: dict[str, Any],
    step: dict[str, Any],
    limit: dict[str, Any],
    engine: list[str],
    serve: Any,
    tmp_path: Path,
) -> None:
    url = f"http://127.0.0.1:{serve([(60, '')]).server_port}/v1"
    assert _limits_while_running(
        engine,
        tmp_path,
        adapter="lmstudio",
        settings={"base_url": url, **settings},
        effect={"type": "prompt", "name": "ask", "template": "?", **step},
        wanted=1,
    ) == [limit]


def test_a_running_coding_agent_says_what_ends_it_and_so_does_its_fallback(
    engine: list[str], serve: Any, tmp_path: Path
) -> None:
    fake = tmp_path / "pi"
    # Fails once it has been seen, and then the other adapter has its turn.
    fake.write_text("#!/bin/sh\nsleep 1\nexit 3\n")
    fake.chmod(0o755)
    url = f"http://127.0.0.1:{serve([(60, '')]).server_port}/v1"
    assert _limits_while_running(
        engine,
        tmp_path,
        adapter="pi",
        settings={"binary": str(fake)},
        others={"lmstudio": {"base_url": url, "timeout_seconds": 90}},
        effect={
            "type": "prompt",
            "name": "ask",
            "template": "?",
            "provider_fallbacks": ["lmstudio:m"],
        },
        wanted=2,
    ) == [
        {"first_byte_s": FIRST_BYTE_SECONDS, "silence_s": AGENT_CLI_SECONDS},
        {"whole_s": 90, "set_by": SET},
    ]
