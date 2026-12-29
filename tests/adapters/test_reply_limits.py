"""How long a call to a model may take (#1164): a streamed reply goes on while
something comes, a limit that somebody set is for the whole call, and each
error says which limit it was. The server is on this computer and the limits
are small ones, from the setting that only tests have."""

from __future__ import annotations

import json
import shutil
import sys
import threading
import time
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from circuitry.adapters._retry import AdapterCallError
from circuitry.adapters.anthropic import AnthropicAdapter
from circuitry.adapters.claude_code import ClaudeCodeAdapter
from circuitry.adapters.factory import configured_timeout_seconds
from circuitry.adapters.ollama import OllamaAdapter
from circuitry.adapters.openai import OpenAIAdapter
from circuitry.adapters.perplexity import PerplexityAdapter
from circuitry.adapters.pi import PiAdapter
from circuitry.adapters.vllm import VllmAdapter
from circuitry.agent_cli import AgentCliError
from circuitry.core.prompt import PromptDefinition, PromptRuntime
from circuitry.reply_limit import SetTimeout, reply_limit

pytestmark = pytest.mark.skipif(shutil.which("curl") is None, reason="needs curl")

ANOTHER_LIMIT = (
    "To wait longer, set `runtime.adapters.{name}.timeout_seconds`: "
    "it limits the whole call instead."
)

#: What a server writes, and the pause before each part.
Script = list[tuple[float, str]]


@pytest.fixture
def serve() -> Iterator[Any]:
    servers: list[ThreadingHTTPServer] = []
    over = threading.Event()

    def start(script: Script) -> str:
        class Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(200)
                self.end_headers()
                try:
                    for pause, text in script:
                        if over.wait(pause):
                            return
                        self.wfile.write(text.encode())
                        self.wfile.flush()
                except OSError:
                    pass

            def log_message(self, *args: Any) -> None:
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        servers.append(server)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return f"http://127.0.0.1:{server.server_port}"

    yield start
    over.set()
    for server in servers:
        server.shutdown()
        server.server_close()


@pytest.fixture(autouse=True)
def _keys(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in ("ANTHROPIC_API_KEY", "OPENAI_API_KEY", "PERPLEXITY_API_KEY"):
        monkeypatch.setenv(name, "test-key-000")


def limits(monkeypatch: pytest.MonkeyPatch, *, first: float, silence: float, whole: float) -> None:
    monkeypatch.setenv("CIRCUITRY_TEST_REPLY_LIMITS", f"{first},{silence},{whole}")


def line(event: dict[str, Any]) -> str:
    return json.dumps(event) + "\n"


OLLAMA_WORD = line({"response": "a", "done": False})
OLLAMA_END = line({"response": "", "done": True, "done_reason": "stop"})


def test_a_stream_goes_on_past_every_limit_while_something_comes(
    serve: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    limits(monkeypatch, first=1.2, silence=1.2, whole=1.2)
    url = serve([(0.1, OLLAMA_WORD)] * 15 + [(0.1, OLLAMA_END)])
    started = time.monotonic()
    assert OllamaAdapter(base_url=url).generate(model="m", prompt="p").text == "a" * 15
    assert time.monotonic() - started > 1.5


def test_a_comment_and_a_part_of_a_line_count_as_something(
    serve: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    # The comments alone take longer than the limit, and so do the parts.
    limits(monkeypatch, first=0.9, silence=0.9, whole=0.9)
    answer = 'data: {"choices": [{"delta": {"content": "hi"}, "finish_reason": "stop"}]}\n\n'
    parts = [(0.1, answer[i : i + 8]) for i in range(0, len(answer), 8)]
    script = [(0.1, ": ping\n")] * 10 + parts + [(0.0, "data: [DONE]\n\n")]
    result = VllmAdapter(base_url=serve(script)).generate(model="m", prompt="p")
    assert result.text == "hi"


STREAMING = [
    ("anthropic", AnthropicAdapter),
    ("openai", OpenAIAdapter),
    ("perplexity", PerplexityAdapter),
    ("vllm", VllmAdapter),
    ("ollama", OllamaAdapter),
]


@pytest.mark.parametrize(("name", "adapter"), STREAMING)
def test_silence_before_the_first_byte_ends_a_stream(
    name: str, adapter: Any, serve: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    limits(monkeypatch, first=0.5, silence=30, whole=30)
    with pytest.raises(AdapterCallError) as exc:
        adapter(base_url=serve([(5, "")])).generate(model="m", prompt="p")
    assert str(exc.value).endswith(
        "curl: (28) nothing came for 0.5 seconds. " + ANOTHER_LIMIT.format(name=name)
    )
    assert exc.value.retry_info.retryable


@pytest.mark.parametrize(("name", "adapter"), STREAMING)
def test_silence_in_the_middle_ends_a_stream(
    name: str, adapter: Any, serve: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    limits(monkeypatch, first=30, silence=0.5, whole=30)
    with pytest.raises(AdapterCallError) as exc:
        adapter(base_url=serve([(0, ": \n"), (5, "")])).generate(model="m", prompt="p")
    assert str(exc.value).endswith(
        "curl: (28) nothing more came for 0.5 seconds. " + ANOTHER_LIMIT.format(name=name)
    )
    assert exc.value.retry_info.retryable


@pytest.mark.parametrize(("name", "adapter"), STREAMING)
def test_a_reply_that_is_not_streamed_has_a_limit_in_all(
    name: str, adapter: Any, serve: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    limits(monkeypatch, first=30, silence=30, whole=0.7)
    url = serve([(0.2, '{"a')] * 20)
    with pytest.raises(AdapterCallError) as exc:
        adapter(base_url=url, streams=False).generate(model="m", prompt="p")
    assert str(exc.value).endswith(
        "curl: (28) the reply wasn't complete after 0.7 seconds, the limit for one that "
        "isn't streamed. " + ANOTHER_LIMIT.format(name=name)
    )


@pytest.mark.parametrize("streams", [True, False])
def test_a_set_limit_ends_the_whole_call_also_while_something_comes(
    streams: bool, serve: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    limits(monkeypatch, first=30, silence=30, whole=30)
    limit = configured_timeout_seconds("ollama", {"adapters": {"ollama": {"timeout_seconds": 1}}})
    with pytest.raises(AdapterCallError) as exc:
        OllamaAdapter(base_url=serve([(0.2, OLLAMA_WORD)] * 20), streams=streams).generate(
            model="m", prompt="p", timeout_seconds=limit
        )
    assert str(exc.value).endswith(
        "curl: (28) the call took longer than the 1 second of "
        "`runtime.adapters.ollama.timeout_seconds`. Raise it to wait longer."
    )


def test_a_set_limit_is_the_only_one(serve: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    limits(monkeypatch, first=0.1, silence=0.1, whole=0.1)
    url = serve([(0.5, OLLAMA_WORD), (0.5, OLLAMA_END)])
    assert OllamaAdapter(base_url=url).generate(model="m", prompt="p", timeout_seconds=20).text


@pytest.mark.skipif(sys.platform == "win32", reason="a shell script stands in for pi")
@pytest.mark.parametrize(
    ("body", "first", "words"),
    [
        ("sleep 5", 0.5, "nothing came for 0.5 seconds."),
        ("echo '{}'; sleep 5", 30, "nothing more came for 0.6 seconds."),
    ],
)
def test_a_silent_coding_agent_is_stopped(
    body: str, first: float, words: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    limits(monkeypatch, first=first, silence=0.6, whole=30)
    fake = tmp_path / "pi"
    fake.write_text(f"#!/bin/sh\n{body}\n")
    fake.chmod(0o755)
    with pytest.raises(AdapterCallError) as exc:
        PiAdapter(binary=str(fake)).generate(model="", prompt="p")
    assert str(exc.value) == (
        f"pi was stopped with everything it started: {words} " + ANOTHER_LIMIT.format(name="pi")
    )
    assert exc.value.retry_info.retryable


def test_the_limits_that_nobody_set(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("CIRCUITRY_TEST_REPLY_LIMITS", raising=False)
    streamed = reply_limit("x", None, streamed=True)
    assert (streamed.whole, streamed.first_byte, streamed.silence) == (None, 600, 300)
    assert streamed.silence_words(before_first_byte=True).startswith("nothing came for 10 minutes.")
    assert reply_limit("x", None, streamed=False).whole == 600


@pytest.mark.parametrize("adapter", [PiAdapter, ClaudeCodeAdapter])
def test_a_coding_agent_may_think_for_half_an_hour_without_a_line(
    adapter: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    """They print a line when they start, and nothing while a model thinks without showing it."""
    monkeypatch.delenv("CIRCUITRY_TEST_REPLY_LIMITS", raising=False)
    given: list[Any] = []

    def run(cmd: Any, **others: Any) -> Any:
        given.append(others["timeout_seconds"])
        raise AgentCliError("not started")

    monkeypatch.setattr(sys.modules[adapter.__module__], "run_agent_cli", run)
    for streams, seconds in ((True, None), (False, None), (True, 90)):
        with pytest.raises(AdapterCallError):
            adapter(streams=streams).generate(model="m", prompt="p", timeout_seconds=seconds)
    streamed, whole, limited = given
    assert (streamed.whole, streamed.first_byte, streamed.silence) == (None, 600, 1800)
    assert streamed.silence_words(before_first_byte=False).startswith(
        "nothing more came for 30 minutes. "
    )
    assert whole.whole == 1800
    assert limited.whole == 90


@pytest.mark.parametrize(
    ("timeout_ms", "own", "of_the_run", "expected"),
    [
        (None, None, None, None),
        (300_000, None, None, (300, "the prompt's `timeout_ms`")),
        (300_000, 60, None, (60, "`runtime.adapters.a.timeout_seconds`")),
        (1_500, 60, None, (2, "the prompt's `timeout_ms`")),
        (None, None, 90, (90, "`runtime.adapters.b.timeout_seconds`")),
    ],
)
def test_a_prompts_limit_and_the_setting_it_came_from(
    timeout_ms: int | None, own: int | None, of_the_run: int | None, expected: Any
) -> None:
    runtime = {"adapters": {"a": {"timeout_seconds": own}, "b": {"timeout_seconds": of_the_run}}}
    prompt = PromptRuntime(
        PromptDefinition(name="p", template="x"),
        adapter=OllamaAdapter(),
        model="m",
        runtime_config=runtime,
        timeout_seconds=configured_timeout_seconds("b", runtime),
    )
    limit = prompt._attempt_timeout_seconds("a", timeout_ms)
    if expected is None:
        assert limit is None
    else:
        assert isinstance(limit, SetTimeout)
        assert (limit, limit.setting) == expected
