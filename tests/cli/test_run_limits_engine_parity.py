"""A run that reaches one of its limits (#1170) stops in the same way, and says
and saves the same, on both engines.

Each test runs its document on `cof` and `electricity` at the same time, each in
a folder of its own. A step that hangs does so until it is ended, so a limit on
the time is reached in the middle of it. What the other limits count is in the
replies: 11 tokens or half a dollar for each.
"""

from __future__ import annotations

import contextlib
import http.server
import json
import os
import re
import subprocess
import sys
import threading
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import conformance.harness as harness
import pytest
import yaml
from _signal_test_support import _sandboxed_env
from agent_cli_test_support import wait_until_dead, write_fake_cli
from conformance.normalize import (
    assert_events_equal,
    assert_states_equal,
    normalize_for_comparison,
)

ENGINES = ("cof", "electricity")

#: As long as a test gives both engines to end. Each ends after two seconds.
_DEADLINE_SECONDS = 60.0

#: A program of a step. `hang` starts another one, and waits for it until both
#: are ended. Once there is a file `go`, it hangs no more, for the run that goes
#: on. `after` waits for a file.
_STEP = """\
case "$1" in
  hang) [ -e go ] || { sleep 120 & echo $! > "$2.pid"; wait; } ;;
  fail) [ -e go ] ;;
  after) n=0; while ! [ -e "$2" ]; do n=$((n+1)); [ $n -lt 1500 ] || exit 9; sleep 0.02; done ;;
  touch) touch "$2" ;;
  signal) kill -TERM $PPID; sleep 0.5 ;;
esac
"""

#: What stands in for Claude Code: `half` costs half a dollar, `free` doesn't say
#: what it costs, and `hang` hangs like a step's program.
_CLAUDE = """\
import subprocess
model = sys.argv[sys.argv.index("--model") + 1]
reply = {"result": "no" if "Go on?" in stdin else "hello", "is_error": False, "usage": {"input_tokens": 5, "output_tokens": 6}}
if model != "free":
    reply["total_cost_usd"] = 0.5
folder = os.environ["CASE"]
if model == "hang" and not os.path.exists(f"{folder}/go"):
    child = subprocess.Popen(["sleep", "120"])
    with open(f"{folder}/prompt-{os.getpid()}.pid", "w") as handle:
        handle.write(str(child.pid))
    child.wait()
print(json.dumps(reply))
"""

#: What stands in for `gpg`: it hangs like a step's program.
_GPG = """\
import subprocess
if not os.path.exists("go"):
    child = subprocess.Popen(["sleep", "120"])
    with open("hangs.pid", "w") as handle:
        handle.write(str(child.pid))
    child.wait()
"""


def _sh(name: str, *args: str, **fields: Any) -> dict[str, Any]:
    params = {"command": "sh", "args": ["step.sh", *args], "allowed_commands": ["sh"]}
    return {"type": "tool", "name": name, "provider": "shell", "params": params, **fields}


def _ask(name: str, **fields: Any) -> dict[str, Any]:
    return {"type": "prompt", "name": name, "template": "hi", **fields}


def _question(state: str) -> dict[str, Any]:
    """A question to a decision model, which says no if the state is "no"."""
    return {"mode": "decision", "model": "d", "question": "Go on?", "state": state}


def _document(*effects: dict[str, Any], **fields: Any) -> dict[str, Any]:
    return {
        "adapter": "scripted",
        "model": "m",
        **fields,
        "effects": list(effects),
        "finally": [_sh("clean_up", "touch", "cleaned_up")],
    }


@dataclass
class _Ended:
    code: int
    output: str
    state: dict[str, Any]
    events: str
    folder: Path

    @property
    def end(self) -> dict[str, Any]:
        """`run_end`."""
        return json.loads(self.events.splitlines()[-1])

    @property
    def error(self) -> str:
        return str(self.end.get("error"))

    def began(self) -> set[str]:
        events = [json.loads(line) for line in self.events.splitlines()]
        return {event["path"] for event in events if event["ev"] == "start"}


@dataclass
class _Engines:
    binary: Path
    tmp_path: Path

    def folder(self, engine: str) -> Path:
        return self.tmp_path / engine

    def write(self, name: str, text: str) -> None:
        for engine in ENGINES:
            (self.folder(engine) / name).write_text(text, encoding="utf-8")

    def setup(
        self,
        document: dict[str, Any],
        *,
        replies: dict[str, Any],
        runtime: dict[str, Any] | None = None,
        ollama: str = "http://127.0.0.1:1",
    ) -> None:
        runtime = dict(runtime or {})
        runtime["adapters"] = {
            "scripted": {"replies_file": "replies.json"}, "ollama": {"base_url": ollama}
        }
        runtime["plugins"] = {"systemone": {"base_url": ollama}}
        for engine in ENGINES:
            self.folder(engine).mkdir()
            fakes = self.tmp_path / "bin"
            fakes.mkdir(exist_ok=True)
            write_fake_cli(fakes, "claude", body=_CLAUDE)
            write_fake_cli(fakes, "gpg", body=_GPG)
        self.write("doc.yml", yaml.safe_dump(document, sort_keys=False))
        self.write("replies.json", json.dumps(replies))
        self.write("config.json", json.dumps({"runtime": runtime}))
        self.write("step.sh", _STEP)

    def run(self, *args: str, stdin: int = subprocess.DEVNULL) -> dict[str, _Ended]:
        env = _sandboxed_env(self.tmp_path)
        env["PATH"] = f"{self.tmp_path / 'bin'}:{env['PATH']}"
        commands = {
            "cof": [sys.executable, "-m", "circuitry.cli.app"],
            "electricity": [str(self.binary)],
        }
        running = {
            engine: subprocess.Popen(
                [
                    *commands[engine], "run", "doc.yml", "-c", "config.json",
                    "--out", "out.json", "--events", "events.jsonl", *args,
                ],
                cwd=self.folder(engine),
                env={**env, "HOME": str(self.folder(engine) / "home"), "CASE": str(self.folder(engine))},
                stdin=stdin, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            )
            for engine in ENGINES
        }
        try:
            outputs = {
                engine: process.communicate(timeout=_DEADLINE_SECONDS)[0]
                for engine, process in running.items()
            }
        finally:
            for process in running.values():
                process.kill()
        ended = {}
        for engine, output in outputs.items():
            folder = self.folder(engine)
            state = folder / "out.json"
            events = folder / "events.jsonl"
            ended[engine] = _Ended(
                code=running[engine].returncode,
                output=re.sub(r"\x1b\[[0-9;]*m", "", output),
                state=json.loads(state.read_text(encoding="utf-8")) if state.exists() else {},
                events=events.read_text(encoding="utf-8") if events.exists() else "",
                folder=folder,
            )
        return ended

    def run_alike(self, *args: str) -> _Ended:
        """Run on both, and give one: they are the same."""
        return self.alike(self.run(*args))

    def run_alike_until(self, begun: Iterable[str], *args: str) -> _Ended:
        """`run_alike`, for a limit on the time that falls into the steps *begun*.
        On a busy computer it can be over before they begin: then once more."""
        for _ in range(4):
            ended = self.run(*args)
            if all(set(begun) <= each.began() for each in ended.values()):
                break
            for engine in ENGINES:
                for child in self.folder(engine).glob("*.pid"):
                    child.unlink()
        return self.alike(ended)

    def alike(self, ended: dict[str, _Ended]) -> _Ended:
        cof, electricity = ended["cof"], ended["electricity"]
        assert cof.code == electricity.code, (cof.output, electricity.output)
        states = [
            normalize_for_comparison(
                each.state,
                [(str(each.folder.resolve()), "<case>"), (str(each.folder), "<case>")],
            )
            for each in (electricity, cof)
        ]
        assert_states_equal(*states)
        assert_events_equal(electricity.events, cof.events)
        return cof


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


@pytest.fixture
def engines(electricity_binary: Path, tmp_path: Path) -> Iterator[_Engines]:
    yield _Engines(electricity_binary, tmp_path)


#: A reply of 11 tokens, as often as anybody asks.
_REPLIES = [{"text": "hello", "tokens_sent": 5, "tokens_received": 6}] * 9


@dataclass(frozen=True)
class _Shape:
    document: dict[str, Any]
    #: The steps that must have begun, and those that must not.
    begun: tuple[str, ...]
    not_begun: tuple[str, ...]
    #: Whether a program hangs when the limit is reached.
    hangs: bool = True
    replies: tuple[tuple[str, Any], ...] = ()
    child: dict[str, Any] | None = None
    runtime: dict[str, Any] | None = None


_HANG = _sh("hangs", "hang", "hangs")
_LATER = _sh("later", "touch", "later_ran")

_TIME_SHAPES = {
    "chain": _Shape(
        _document(_HANG, _LATER), ("prime.hangs",), ("prime.later",)
    ),
    "taken by nothing": _Shape(
        _document(
            _sh(
                "hangs", "hang", "hangs", on_error="continue",
                retries={"max_attempts": 3, "backoff_ms": 0},
            ),
            _LATER,
        ),
        ("prime.hangs",), ("prime.later",),
    ),
    "tree of four": _Shape(
        _document(
            {
                "type": "dynamic", "name": "all", "flow": "tree", "max_concurrency": 2,
                "on_error": "continue",
                "effects": [_sh(name, "hang", name) for name in ("a", "b", "c", "d")],
            },
            _LATER,
        ),
        ("prime.all.a", "prime.all.b"),
        ("prime.all.c", "prime.all.d", "prime.later"),
    ),
    "loop": _Shape(
        _document(
            {
                "type": "loop", "name": "each", "each": {"in": "input.what", "as": "one"},
                "on_error": "continue",
                "body": [_sh("step", "{{one}}", "step")],
            },
            _LATER,
            interface={"inputs": {"what": {"default": ["touch", "hang", "touch"]}}},
        ),
        ("prime.each.iter_0.step", "prime.each.iter_1.step"),
        ("prime.each.iter_2.step", "prime.later"),
    ),
    "tree loop": _Shape(
        _document(
            {
                "type": "loop", "name": "each", "flow": "tree", "max_concurrency": 1,
                "each": {"in": "input.what", "as": "one"},
                "body": [_sh("step", "{{one}}", "step")],
            },
            _LATER,
            interface={"inputs": {"what": {"default": ["touch", "hang", "touch"]}}},
        ),
        ("prime.each.iter_0.step", "prime.each.iter_1.step"),
        ("prime.each.iter_2.step", "prime.later"),
    ),
    "reflector": _Shape(
        _document(
            {
                "type": "reflector", "name": "think", "prime_template": "Plan it.",
                "allow_tools": ["json"], "max_iterations": 3,
                "effects": [_HANG, _ask("propose_steps")],
            },
            _LATER,
        ),
        ("prime.think.inner.hangs",), ("prime.think.inner.propose_steps", "prime.later"),
        replies=(("prime.think.inner.propose_steps", [{"text": "done: true\neffects: []\n"}]),),
    ),
    "document in a document": _Shape(
        _document({"type": "use", "name": "child", "path": "child.yml", "on_error": "skip"}, _LATER),
        ("prime.child.hangs",), ("prime.child.later", "prime.later"),
        child={"effects": [_HANG, _LATER]},
    ),
    "pause between two tries": _Shape(
        _document(
            {
                "type": "tool", "name": "fails", "provider": "http",
                "params": {"url": "{{{input.busy}}}"}, "retries": {"max_attempts": 2},
            },
            _LATER,
            interface={"inputs": {"busy": {"default": "http://127.0.0.1:1"}}},
        ),
        ("prime.fails",), ("prime.later",), hangs=False,
    ),
    "in the middle of a reply": _Shape(
        _document(
            _ask("asks", provider="claude_code", model="hang", on_error="continue"), _LATER
        ),
        ("prime.asks",), ("prime.later",),
    ),
    "in the middle of a streamed reply": _Shape(
        _document(_ask("asks", provider="ollama", on_error="continue"), _LATER),
        ("prime.asks",), ("prime.later",), hangs=False,
    ),
    # In `cof`, on the main thread, and no program that could be ended.
    "in the middle of a request": _Shape(
        _document(
            {
                "type": "tool", "name": "fetches", "provider": "http", "on_error": "continue",
                "params": {"url": "{{{input.busy}}}/slow"},
            },
            _LATER,
            interface={"inputs": {"busy": {"default": "http://127.0.0.1:1"}}},
        ),
        ("prime.fetches",), ("prime.later",), hangs=False,
    ),
    "replies in a tree": _Shape(
        _document(
            {
                "type": "dynamic", "name": "all", "flow": "tree", "on_error": "continue",
                "effects": [
                    _ask("a", provider="claude_code", model="hang", on_error="continue"),
                    _ask("b", provider="ollama", on_error="continue"),
                    _ask(
                        "c", provider="ollama", provider_fallbacks=["scripted:m"],
                        retries={"max_attempts": 3, "backoff_ms": 0},
                    ),
                ],
            },
            _LATER,
        ),
        ("prime.all.a", "prime.all.b", "prime.all.c"), ("prime.later",),
    ),
    "question of a loop": _Shape(
        _document(
            {
                "type": "loop", "name": "again", "max_iterations": 2, "on_error": "continue",
                "while": {"mode": "model", "template": "Go on?"}, "body": [_sh("step", "none")],
            },
            _LATER,
            adapter="claude_code",
            model="hang",
        ),
        ("prime.again",), ("prime.again.iter_0.step", "prime.later"),
    ),
    "decision of an if": _Shape(
        _document(
            {
                "type": "if", "name": "gate", "on_error": "continue",
                "if": _question("yes"), "then": [_sh("step", "none")],
            },
            _LATER,
        ),
        ("prime.gate",), ("prime.gate.step", "prime.later"), hangs=False,
    ),
    "decision of a loop": _Shape(
        _document(
            {
                "type": "loop", "name": "again", "max_iterations": 2, "on_error": "continue",
                "while": _question("yes"), "body": [_sh("step", "none")],
            },
            _LATER,
        ),
        ("prime.again",), ("prime.again.iter_0.step", "prime.later"), hangs=False,
    ),
    "split prompt": _Shape(
        _document(
            _ask("asks", provider="claude_code", model="hang", template="{{input.words}}"),
            _LATER,
            interface={"inputs": {"words": {"default": "word " * 90}}},
        ),
        ("prime.asks",), ("prime.later",),
        runtime={
            "complexity": {"splitting": {"enabled": True, "max_input_tokens": 50}},
        },
    ),
}


@pytest.fixture
def busy_server() -> Iterator[tuple[str, Callable[[], None]]]:
    """Says "in a minute" to a request for `/busy`, stops in the middle of a
    model's reply, and doesn't answer a decision model's question, until it is
    told to answer."""
    ready = threading.Event()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            # Not `send_response`, which adds the time.
            if self.path == "/busy/slow":
                ready.wait(_DEADLINE_SECONDS)
            busy = self.path == "/busy" and not ready.is_set()
            self.send_response_only(503 if busy else 200)
            self.send_header("Retry-After", "60")
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"{}")

        def do_POST(self) -> None:
            body = self.rfile.read(int(self.headers["Content-Length"]))
            if self.path == "/v1/systemone":
                ready.wait(_DEADLINE_SECONDS)
                says = 0.0 if json.loads(body)["state"] == "no" else 1.0
                answer = {
                    "model": "d",
                    "answers": {"condition": {"type": "noul", "noul": says}},
                    "usage": {"input_tokens": 5, "output_tokens": 6},
                }
                self.send_response_only(200)
                self.end_headers()
                with contextlib.suppress(OSError):  # The first run has gone.
                    self.wfile.write(json.dumps(answer).encode())
                return
            self.send_response_only(200)
            self.end_headers()
            self.wfile.write(b'{"response": "hel", "done": false}\n')
            self.wfile.flush()
            if ready.wait(_DEADLINE_SECONDS):
                with contextlib.suppress(OSError):  # The first run has gone.
                    self.wfile.write(b'{"response": "lo", "done": true}\n')

        def log_message(self, format: str, *args: Any) -> None:
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        yield f"http://127.0.0.1:{server.server_port}", ready.set
        ready.set()
        server.shutdown()


@pytest.mark.parametrize("shape", _TIME_SHAPES.values(), ids=_TIME_SHAPES)
def test_time_stops_a_step_in_the_middle(
    engines: _Engines, shape: _Shape, busy_server: tuple[str, Callable[[], None]]
) -> None:
    url, answer = busy_server
    engines.setup(
        shape.document, replies=dict(shape.replies), runtime=shape.runtime, ollama=url
    )
    if shape.child is not None:
        engines.write("child.yml", yaml.safe_dump(shape.child))

    inputs = ("-e", f"busy={url}/busy") if "http" in str(shape.document) else ()
    ended = engines.run_alike_until(shape.begun, "--max-time", "2s", *inputs)

    assert ended.code == 124, ended.output
    assert re.fullmatch(
        r"The run reached its limit: 2s of time \(--max-time\)\. (No step|\d steps?) had run\. "
        r"Go on with --resume and a higher limit\.",
        ended.error,
    )
    assert ended.end["limit"] == "time" and "signal" not in ended.end
    assert set(shape.begun) <= ended.began()
    assert not set(shape.not_begun) & ended.began()
    for engine in ENGINES:
        folder = engines.folder(engine)
        assert (folder / "cleaned_up").exists()
        assert not (folder / "later_ran").exists()
        children = list(folder.glob("*.pid"))
        assert bool(children) == shape.hangs
        for child in children:
            assert wait_until_dead(int(child.read_text(encoding="utf-8"))), (engine, child)

    engines.write("go", "")
    answer()
    resumed = engines.run_alike("--resume", "last", "--max-time", "1h")
    assert resumed.code == 0, resumed.output
    assert "prime.later" in resumed.began()


def test_time_ends_the_wait_for_an_answer(engines: _Engines) -> None:
    """Nobody writes the line that would answer. In the `finally:`, nobody is asked."""
    question = {"type": "tool", "provider": "ask", "params": {"question": "Go on?", "default": "x"}}
    document = _document({**question, "name": "asks", "on_error": "continue"}, _LATER)
    document["finally"].append({**question, "name": "asks_again"})
    engines.setup(document, replies={})
    reads, writes = os.pipe()
    try:
        ended = engines.alike(engines.run("--max-time", "2s", stdin=reads))
    finally:
        os.close(reads)
        os.close(writes)
    assert ended.code == 124, ended.output
    assert ended.end["limit"] == "time"
    assert "prime.later" not in ended.began()
    assert ended.state["prime"]["asks_again"]["value"] == "x"


_ANY_EXIT_CODE = {
    "allow_nonzero": {"provider": "shell", "params": {
        "command": "sh", "args": ["step.sh", "hang", "hangs"], "allowed_commands": ["sh"],
        "allow_nonzero": True,
    }},
    "gpg verify": {"provider": "gpg", "params": {
        "mode": "verify", "from_path": True, "input": "doc.yml", "signature": "step.sh",
    }},
}


@pytest.mark.parametrize("ended_by", ["limit", "signal"])
@pytest.mark.parametrize("step", _ANY_EXIT_CODE.values(), ids=_ANY_EXIT_CODE)
def test_a_last_program_that_was_ended_is_not_done(
    engines: _Engines, step: dict[str, Any], ended_by: str
) -> None:
    """Also where the step takes every exit code. In a tree, where nothing
    interrupts the thread that waits for the program."""
    other = {
        "limit": [_sh("quick", "none")],
        "signal": [_sh("waits", "after", "hangs.pid"), _sh("sends", "signal")],
    }[ended_by]
    engines.setup(
        _document(
            {
                "type": "dynamic", "name": "all", "flow": "tree",
                "effects": [
                    {"type": "tool", "name": "hangs", **step},
                    {"type": "dynamic", "name": "other", "effects": other},
                ],
            },
        ),
        replies={},
    )

    if ended_by == "limit":
        ended = engines.run_alike_until(["prime.all.hangs"], "--max-time", "2s")
        assert ended.code == 124, ended.output
        assert ended.end["limit"] == "time"
    else:
        ended = engines.run_alike()
        assert ended.code == 143, ended.output
    left = ended.state["prime"]["all"]["hangs"]["meta"]
    assert left["created_at"] and not left["completed_at"]
    for engine in ENGINES:
        child = engines.folder(engine) / "hangs.pid"
        assert wait_until_dead(int(child.read_text(encoding="utf-8"))), engine

    engines.write("go", "")
    # Its own signal would end this run too.
    engines.write("step.sh", _STEP.replace("kill -TERM $PPID", ":"))
    resumed = engines.run_alike("--resume", "last", "--max-time", "1h")
    assert resumed.code == 0, resumed.output
    assert "prime.all.hangs" in resumed.began()


@dataclass(frozen=True)
class _TokenShape:
    """The third reply takes the run to 30 tokens."""

    document: dict[str, Any]
    #: The steps with a reply.
    asks: tuple[str, ...]
    steps: int = 3
    child: dict[str, Any] | None = None
    runtime: dict[str, Any] | None = None
    reply: str = "hello"


_PLAN = "done: false\neffects:\n  - {type: prompt, name: more, template: hi}\n"

_TOKEN_SHAPES = {
    "chain": _TokenShape(
        _document(*(_ask(name) for name in "abcd"), _LATER),
        ("prime.a", "prime.b", "prime.c", "prime.d"),
    ),
    # `c` comes to its question once the two others hang.
    "tree of four": _TokenShape(
        _document(
            _ask("a"),
            _ask("b"),
            {
                "type": "dynamic", "name": "all", "flow": "tree", "max_concurrency": 3,
                "on_error": "continue",
                "effects": [
                    _sh("x", "hang", "x"),
                    _sh("y", "hang", "y", retries={"max_attempts": 3, "backoff_ms": 0}),
                    {
                        "type": "dynamic", "name": "z",
                        "effects": [_sh("waits", "after", "x.pid"), _sh("too", "after", "y.pid"), _ask("c")],
                    },
                    _sh("later", "touch", "later_ran"),
                ],
            },
        ),
        ("prime.a", "prime.b", "prime.all.z.c"),
        steps=5,
    ),
    "loop": _TokenShape(
        _document(
            {
                "type": "loop", "name": "each", "each": {"in": "input.what", "as": "one"},
                "on_error": "continue", "body": [_ask("step")],
            },
            _LATER,
            interface={"inputs": {"what": {"default": [1, 2, 3, 4]}}},
        ),
        tuple(f"prime.each.iter_{index}.step" for index in range(4)),
    ),
    "document in a document": _TokenShape(
        _document(
            _ask("a"),
            {
                "type": "use", "name": "child", "path": "child.yml",
                "retries": {"max_attempts": 3, "backoff_ms": 0},
            },
            _LATER,
        ),
        ("prime.a", "prime.child.b", "prime.child.c", "prime.child.d"),
        child={"adapter": "scripted", "model": "m", "effects": [_ask(name) for name in "bcd"]},
    ),
    "reflector": _TokenShape(
        _document(
            {
                "type": "reflector", "name": "think", "prime_template": "Plan it.",
                "max_iterations": 4, "effects": [_ask("propose_steps")],
            },
            _LATER,
        ),
        (
            "prime.think.inner.propose_steps",
            *(f"prime.think.generated.iter_{index}.more" for index in range(4)),
        ),
        reply=_PLAN,
        steps=5,
    ),
    "decision of an if": _TokenShape(
        _document(
            _ask("a"),
            _ask("b"),
            {"type": "if", "name": "gate", "if": _question("yes"), "then": []},
            _LATER,
        ),
        ("prime.a", "prime.b"),
    ),
    # The tokens of a step are known, and count, at its end: those of all its tries.
    "tries of one step": _TokenShape(
        _document(
            _ask(
                "a", prompt_type="object", schema={"type": "object"}, on_error="continue",
                retries={"max_attempts": 3, "backoff_ms": 0},
            ),
            _LATER,
        ),
        ("prime.a",),
        steps=1,
    ),
    "split prompt": _TokenShape(
        _document(
            _ask("asks", template="{{input.words}}"),
            _LATER,
            interface={"inputs": {"words": {"default": "word " * 250}}},
        ),
        tuple(f"prime.asks.parts.iter_{index}.map" for index in range(9)),
        runtime={
            "complexity": {
                "splitting": {"enabled": True, "max_input_tokens": 50, "max_concurrency": 1}
            },
        },
    ),
}


@pytest.mark.parametrize("shape", _TOKEN_SHAPES.values(), ids=_TOKEN_SHAPES)
def test_tokens_stop_what_has_not_begun(
    engines: _Engines, shape: _TokenShape, busy_server: tuple[str, Callable[[], None]]
) -> None:
    url, answer = busy_server
    answer()
    reply = {"text": shape.reply, "tokens_sent": 5, "tokens_received": 6}
    engines.setup(
        shape.document,
        replies=dict.fromkeys(shape.asks, [reply] * 9),
        runtime=shape.runtime,
        ollama=url,
    )
    if shape.child is not None:
        engines.write("child.yml", yaml.safe_dump(shape.child))

    ended = engines.run_alike("--max-tokens", "30")

    assert ended.code == 124, ended.output
    assert ended.error == (
        "The run reached its limit: 30 tokens (--max-tokens); it had used 33. "
        f"{shape.steps} step{'s' * (shape.steps > 1)} had run. Go on with --resume and a higher limit."
    )
    assert ended.end["limit"] == "tokens"
    for engine in ENGINES:
        assert (engines.folder(engine) / "cleaned_up").exists()
        assert not (engines.folder(engine) / "later_ran").exists()

    engines.write("go", "")
    resumed = engines.run_alike("--resume", "last", "--max-tokens", "1000000")
    assert resumed.code == 0, resumed.output
    assert (engines.folder("electricity") / "later_ran").exists()


@pytest.mark.parametrize("repairs", [3, 1])
@pytest.mark.parametrize(
    ("plan", "reason"),
    [
        # Each engine's YAML library has words of its own for a broken syntax.
        ("effects: 2026-02-30", "parse_failed: "),
        (json.dumps({"effects": [_ask(name) for name in "abc"]}), "invalid_plan: "),
    ],
    ids=["a day that is none", "too many steps"],
)
def test_a_refused_plan_that_reached_the_limit_is_on_the_record(
    engines: _Engines, plan: str, reason: str, repairs: int
) -> None:
    """With its reason, whether or not its planner had another question left."""
    reflector = {
        "type": "reflector", "name": "think", "prime_template": "Plan it.",
        "max_effects": 2, "max_repairs": repairs, "effects": [_ask("propose_steps")],
    }
    engines.setup(
        _document(reflector, _LATER),
        replies={
            "prime.think.inner.propose_steps": [
                {"text": plan, "tokens_sent": 5, "tokens_received": 6}
            ] * 4
        },
    )

    ended = engines.run_alike("--max-tokens", "20")

    (record,) = ended.state["prime"]["think"]["meta"]["iterations"]
    refused = record.get("repairs", [])
    if repairs == 3:
        assert ended.code == 124, ended.output
        assert ended.end["limit"] == "tokens"
        assert len(refused) == 2 and record["error"] is None
    else:
        assert ended.code == 1, ended.output
        assert "2 plans were refused. The last one: " in ended.error
        assert len(refused) == 1 and record["error"].startswith(reason)
    for each in refused:
        assert each["plan_text"] == plan and each["error"].startswith(reason)


def test_a_loop_whose_pass_reached_the_limit_asks_nothing_more(
    engines: _Engines, busy_server: tuple[str, Callable[[], None]]
) -> None:
    """The answer would be no, and the end of the work."""
    url, answer = busy_server
    answer()
    engines.setup(
        _document(
            {
                "type": "loop", "name": "again", "min_iterations": 1, "max_iterations": 3,
                "while": _question("no"), "body": [_ask("step")],
            },
        ),
        replies={"prime.again.iter_0.step": _REPLIES},
        ollama=url,
    )

    ended = engines.run_alike("--max-tokens", "11")

    assert ended.code == 124, ended.output
    assert ended.end["limit"] == "tokens"
    assert '"decision"' not in ended.events

    resumed = engines.run_alike("--resume", "last", "--max-tokens", "1000")
    assert resumed.code == 0, resumed.output
    assert '"decision"' in resumed.events


_AMOUNTS = {"time": "2s", "tokens": 11, "cost_usd": 0.5}
_WHAT = {
    "time": "2s of time ({}). No step",
    "tokens": "11 tokens ({}); it had used 11. 1 step",
    "cost_usd": "$0.50 of cost ({}); it had cost $0.50. 1 step",
}
_OPTIONS = {"time": "--max-time", "tokens": "--max-tokens", "cost_usd": "--max-cost"}


@pytest.mark.parametrize("place", ["option", "document", "config"])
@pytest.mark.parametrize("kind", _AMOUNTS)
def test_each_limit_counts_from_each_place(engines: _Engines, kind: str, place: str) -> None:
    """The other two places allow more."""
    model = "hang" if kind == "time" else "half"
    document = _document(_ask("asks", provider="claude_code", model=model), _LATER)
    low = {kind: _AMOUNTS[kind]}
    high: dict[str, Any] = {kind: {"time": "1h", "tokens": 5000, "cost_usd": 70}[kind]}
    document["runtime"] = {"limits": low if place == "document" else high}
    engines.setup(
        document, replies={}, runtime={"limits": low if place == "config" else high}
    )

    option = (low if place == "option" else high)[kind]
    ended = engines.run_alike_until(["prime.asks"], _OPTIONS[kind], str(option))

    said = {
        "option": _OPTIONS[kind], "document": "the document", "config": "runtime.limits of the config"
    }[place]
    assert ended.code == 124, ended.output
    assert ended.error == (
        f"The run reached its limit: {_WHAT[kind].format(said)} had run. "
        "Go on with --resume and a higher limit."
    )
    assert ended.end["limit"] == kind
    settings = ended.state["runtime"]["effective_settings"]
    assert settings["runtime"]["limits"] == low
    assert settings["sources"][f"limits.{kind}"] == {
        "option": "cli", "document": "orchestration", "config": "config"
    }[place]


def test_a_run_that_has_done_its_work_is_a_success(engines: _Engines) -> None:
    engines.setup(_document(_ask("a")), replies={"prime.a": _REPLIES})
    ended = engines.run_alike("--max-tokens", "1")
    assert ended.code == 0, ended.output
    assert ended.end["ok"] is True and "limit" not in ended.end


_NO_OBJECT = _ask(
    "a", prompt_type="object", schema={"type": "object"},
    retries={"max_attempts": 2, "backoff_ms": 0},
)


@pytest.mark.parametrize(
    "last",
    [
        _NO_OBJECT,
        {"type": "dynamic", "effects": [_NO_OBJECT]},
        {"type": "dynamic", "flow": "tree", "effects": [_NO_OBJECT]},
        {"type": "use", "path": "child.yml"},
        {"type": "loop", "each": {"in": "input.one", "as": "x"}, "body": [_NO_OBJECT]},
        {
            "type": "loop", "flow": "tree", "each": {"in": "input.one", "as": "x"},
            "body": [_NO_OBJECT],
        },
        {
            "type": "loop", "while": {"mode": "cel", "expr": "true"}, "max_iterations": 1,
            "body": [_NO_OBJECT],
        },
    ],
    ids=["prompt", "chain", "tree", "use", "loop", "tree loop", "while"],
)
def test_a_last_step_that_may_fail_is_the_end_of_the_work(
    engines: _Engines, last: dict[str, Any]
) -> None:
    """Its last reply takes the run to the limit, and it fails."""
    engines.setup(
        _document(
            {**last, "name": "last", "on_error": "continue"},
            interface={"inputs": {"one": {"default": [1]}}},
        ),
        replies=dict.fromkeys(
            ("prime.last", "prime.last.a", "prime.last.iter_0.a"), _REPLIES
        ),
    )
    engines.write("child.yml", yaml.safe_dump({"effects": [_NO_OBJECT]}))
    ended = engines.run_alike("--max-tokens", "20")
    assert ended.code == 0, ended.output
    totals = ended.state["runtime"]["last_run"]["totals"]
    assert totals["tokens_sent"] + totals["tokens_received"] == 22


def test_until_a_step_that_reaches_the_limit_is_a_success(engines: _Engines) -> None:
    engines.setup(
        _document({"type": "dynamic", "name": "all", "effects": [_ask("a"), _ask("b")]}, _LATER),
        replies={"prime.all.a": _REPLIES},
    )
    ended = engines.run_alike("--max-tokens", "1", "--until", "prime.all.a")
    assert ended.code == 0, ended.output
    assert "limit" not in ended.end
    assert ended.state["runtime"]["last_run"]["stopped_after"] == "prime.all.a"


def test_finally_is_not_limited(engines: _Engines) -> None:
    document = _document(_ask("a"), _LATER)
    document["finally"] = [_ask("b"), _ask("c")]
    engines.setup(document, replies={f"prime.{name}": _REPLIES for name in "abc"})
    ended = engines.run_alike("--max-tokens", "1")
    assert ended.code == 124, ended.output
    assert "it had used 11. 1 step had run." in ended.error
    assert ended.state["runtime"]["last_run"]["totals"]["effects_run"] == 4
    assert {"prime.b", "prime.c"} <= ended.began()


def test_an_error_before_the_limit_stays_the_runs_own(engines: _Engines) -> None:
    engines.setup(
        _document(_sh("fails", "fail", "x")) | {"finally": [_ask("a")]},
        replies={"prime.a": _REPLIES},
    )
    ended = engines.run_alike("--max-tokens", "1")
    assert ended.code == 1, ended.output
    assert "limit" not in ended.end and "limit" not in ended.error


@pytest.mark.parametrize("nested", [False, True], ids=["", "in a branch"])
def test_the_limit_is_the_error_of_a_tree_in_which_a_branch_had_failed(
    engines: _Engines, nested: bool
) -> None:
    """The tree waits for the step that hangs, and takes no other branch by then."""
    fails = _sh("fails", "after", "hangs.pid")
    fails["params"]["args"] = ["-c", "sh step.sh after hangs.pid; exit 3"]
    tree = {
        "type": "dynamic", "name": "all", "flow": "tree", "stop_on_error": True,
        "effects": [_HANG, fails],
    }
    around = {"type": "dynamic", "name": "around", "flow": "tree", "effects": [tree]}
    engines.setup(_document(around if nested else tree, _LATER), replies={})
    path = "prime.around.all" if nested else "prime.all"
    ended = engines.run_alike_until([f"{path}.hangs", f"{path}.fails"], "--max-time", "2s")
    assert ended.code == 124, ended.output
    prime = ended.state["prime"]
    left = prime["around"]["all"] if nested else prime["all"]
    assert left["meta"]["error"].startswith("The run reached its limit: 2s of time")
    assert left["fails"]["meta"]["error"] and not left["hangs"]["meta"]["completed_at"]


def test_a_signal_after_the_limit_counts(engines: _Engines) -> None:
    document = _document(_ask("a"), _LATER)
    document["finally"] = [_sh("sends", "signal"), _sh("clean_up", "touch", "cleaned_up")]
    engines.setup(document, replies={"prime.a": _REPLIES})
    ended = engines.run_alike("--max-tokens", "1")
    assert ended.code == 143, ended.output
    assert ended.end["signal"] == "SIGTERM" and "limit" not in ended.end
    assert ended.error == "Interrupted (SIGTERM)"
    assert (ended.folder / "cleaned_up").exists()


def test_a_second_signal_after_the_limit_ends_everything(engines: _Engines) -> None:
    document = _document(_ask("a"), _LATER)
    document["finally"] = [
        _sh("first", "signal"), _sh("second", "signal"), _sh("clean_up", "touch", "cleaned_up")
    ]
    engines.setup(document, replies={"prime.a": _REPLIES})
    for engine, ended in engines.run("--max-tokens", "1").items():
        assert ended.code == 143, (engine, ended.output)
        assert not (ended.folder / "cleaned_up").exists()


def _result(ended: _Ended) -> dict[str, Any]:
    """What the run printed on stdout, after its warnings."""
    return json.JSONDecoder().raw_decode(ended.output[ended.output.index("{\n") :])[0]


def test_a_cost_that_is_not_known_is_said_once(engines: _Engines) -> None:
    engines.setup(
        _document(
            _ask("half", provider="claude_code", model="half"),
            _ask("free", provider="claude_code", model="free"),
            _ask("scripted"),
        ),
        replies={"prime.scripted": _REPLIES},
    )
    for engine, ended in engines.run("--max-cost", "5").items():
        assert ended.code == 0, ended.output
        (warning,) = _result(ended)["warnings"]
        assert warning == (
            "The limit on the cost can't see prime.free: it used a model whose cost isn't "
            "known. Nor can it see any other step like that."
        ), engine


def test_the_last_run_goes_on_with_a_higher_limit(engines: _Engines) -> None:
    engines.setup(
        _document(_ask("a"), _ask("b"), _LATER), replies={"prime.a": _REPLIES, "prime.b": _REPLIES}
    )
    assert engines.run_alike("--max-tokens", "1", "--max-time", "1h").code == 124
    ended = engines.run_alike("--resume", "last", "--max-tokens", "1_000")
    assert ended.code == 0, ended.output
    assert ended.state["runtime"]["effective_settings"]["runtime"]["limits"]["tokens"] == 1000


@pytest.mark.parametrize(
    ("options", "says"),
    [
        (("--max-time", "30"), "--max-time must be a duration with its unit, as 90s, 30m, 2h or 1h30m, got '30'."),
        (("--max-time", "0s"), "--max-time must be a duration with its unit, as 90s, 30m, 2h or 1h30m, got '0s'."),
        (("--max-tokens", "0"), "--max-tokens must be a whole number above 0, got 0."),
        (("--max-cost", "0"), "--max-cost must be a number above 0, got 0.0."),
    ],
)
def test_a_wrong_value_starts_nothing(
    engines: _Engines, options: tuple[str, ...], says: str
) -> None:
    engines.setup(_document(_LATER), replies={})
    for engine, ended in engines.run(*options).items():
        assert ended.code == 1, engine
        assert says in " ".join(ended.output.split()), (engine, ended.output)
        assert not (ended.folder / "later_ran").exists()
