#!/usr/bin/env python3
"""Records golden-test fixtures for oscilloscope-core (issue #424).

Runs ``cof`` over small synthetic orchestrations with the ``scripted``
adapter (no network, no credentials, electricity/docs/spec/scripted-replies.md),
polling ``--live-state`` the same way osi itself does, and writes the
recorded run (every snapshot with its elapsed time, stdout/stderr, and the
exit code) under ``oscilloscope/tests/fixtures/<case>/``.

This is a **recording** tool, not a generator in the `electricity/scripts/
generate_*.py --check` sense: a run's exact timing is never reproducible,
so the committed fixtures are *inputs* to the golden tests, not derived
outputs CI re-checks against this script. Re-run it by hand (`python
oscilloscope/scripts/record_fixtures.py`) only when a fixture needs to
change or a new case is added; check the diff like any other commit.

Every run gets its own temporary HOME, a hard per-case timeout, and the
four credential variables this repository's CLAUDE.md names removed. Each
engine process starts its own session (``start_new_session=True``), so a
signal this script sends during a case reaches only that process's own
group — never the recorder's own session.

``--design-long`` instead re-records ``design/fixtures/long/`` (issue
#862's own long-run demo for the Signal's ``signal--long--*``/``signal--
ended--187x61`` design frames), against that directory's own already-
committed ``do.yml``/``config.json``/``replies.yaml`` rather than a
synthetic ``Case``, over several minutes rather than this module's own
short per-case timeout.

``--lanes-design-fixture`` re-records ``design/fixtures/lanes/`` (issue
#941), a run shaped like a long agent workflow, on both engines, plus the
ten history runs its usual times come from.
"""

from __future__ import annotations

import getpass
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES_DIR = Path(__file__).resolve().parent.parent / "tests" / "fixtures"
DESIGN_FIXTURES_DIR = Path(__file__).resolve().parent.parent / "design" / "fixtures" / "streaming"
POLL_INTERVAL_S = 0.05
HARD_TIMEOUT_S = 15.0


@dataclass
class SignalStep:
    after_s: float
    sig: signal.Signals


@dataclass
class Case:
    name: str
    doc: str
    replies: str | None = None
    signals: list[SignalStep] = field(default_factory=list)
    #: Merged into the recording config's own `runtime` key (issue
    #: #637's agent-live cases: `plugins.agent.pi.binary`/
    #: `claude_code.binary`, pointed at a fake CLI). `None` for every
    #: other case, which keeps the plain scripted-adapter config.
    extra_runtime: dict | None = None
    #: What `config.fixture.json` actually gets, as a pre-built dict,
    #: instead of a copy of the real config this case ran with --
    #: only the agent-live cases set this, so the fake CLI's own
    #: absolute path (real on the recording machine, meaningless and
    #: potentially private anywhere else) is never committed; every
    #: other case keeps copying its real config unchanged.
    config_for_commit: dict | None = None
    #: Overrides `HARD_TIMEOUT_S` for one case -- the agent-live cases
    #: run a real (fake) CLI with real `sleep`s in it, several seconds
    #: slower than every other case's scripted, instant replies.
    timeout_s: float | None = None
    #: Overrides `default_adapter`/`default_model` (issue #675's own
    #: streaming-prompt case, the only one whose own document names a
    #: real adapter -- `ollama`, against a raw mock standing in for a
    #: real server -- rather than `scripted`).
    default_adapter: str = "scripted"
    default_model: str = "scripted-model"
    #: The adapter check below, against `default_adapter` above rather
    #: than a hardcoded `"scripted"`, for the same case.
    expected_adapter: str = "scripted"
    #: Sibling files `doc` itself references with `path:` (a `use`
    #: child's own document, named relative to `doc`'s own directory,
    #: never `inline:`) -- keyed by filename, written alongside
    #: `do.yml` in the same scratch directory before the engine ever
    #: runs, so a real `path:` graft resolves exactly as it would for
    #: a document on disk anywhere else. `None` for every case with
    #: no such child.
    extra_files: dict[str, str] | None = None


CASES: list[Case] = [
    Case(
        name="simple_chain_ok",
        doc="""\
effects:
  - name: first
    type: tool
    provider: shell
    params:
      command: echo
      args: ["one"]
  - name: second
    type: tool
    provider: shell
    params:
      command: echo
      args: ["two"]
""",
    ),
    Case(
        name="on_error_continue",
        doc="""\
effects:
  - name: flaky
    type: tool
    provider: shell
    on_error: continue
    params:
      command: ls
      args: ["/nonexistent-osi-fixture-path"]
  - name: cleanup
    type: tool
    provider: shell
    params:
      command: echo
      args: ["cleaned"]
""",
    ),
    Case(
        name="sigint_once",
        doc="""\
effects:
  - name: slow
    type: tool
    provider: shell
    params:
      command: tail
      args: ["-f", "/dev/null"]
      allowed_commands: ["tail"]
""",
        signals=[SignalStep(after_s=0.5, sig=signal.SIGINT)],
    ),
    Case(
        name="sigint_twice",
        doc="""\
effects:
  - name: slow
    type: tool
    provider: shell
    params:
      command: tail
      args: ["-f", "/dev/null"]
      allowed_commands: ["tail"]
""",
        signals=[
            SignalStep(after_s=0.5, sig=signal.SIGINT),
            SignalStep(after_s=0.55, sig=signal.SIGINT),
        ],
    ),
    Case(
        name="sigterm",
        doc="""\
effects:
  - name: slow
    type: tool
    provider: shell
    params:
      command: tail
      args: ["-f", "/dev/null"]
      allowed_commands: ["tail"]
""",
        signals=[SignalStep(after_s=0.5, sig=signal.SIGTERM)],
    ),
    # A second SIGINT while `finally:`'s own cleanup (the sleep below) is
    # still running makes `cof` call `os._exit` at once
    # (`cli/interrupts.py`): no final `state.live.json` write and no
    # `--out` (DESIGN.md §1.1's "Second SIGINT during cleanup" row) —
    # the one case `sigint_once`/`sigint_twice` never exercise, since
    # neither has a `finally:` slow enough for a second signal to land
    # inside its cleanup window.
    Case(
        name="aborted_second_sigint",
        doc="""\
effects:
  - name: slow
    type: tool
    provider: shell
    params:
      command: tail
      args: ["-f", "/dev/null"]
      allowed_commands: ["tail"]
finally:
  - name: cleanup
    type: tool
    provider: shell
    params:
      command: sleep
      args: ["5"]
      allowed_commands: ["sleep"]
""",
        signals=[
            SignalStep(after_s=1.0, sig=signal.SIGINT),
            SignalStep(after_s=1.1, sig=signal.SIGINT),
        ],
    ),
    Case(
        name="named_if_taken",
        doc="""\
effects:
  - name: gate
    type: if
    if:
      mode: cel
      expr: "true"
    then:
      - name: chosen
        type: tool
        provider: shell
        params:
          command: echo
          args: ["then-branch"]
    else:
      - name: chosen
        type: tool
        provider: shell
        params:
          command: echo
          args: ["else-branch"]
""",
    ),
    Case(
        name="on_error_skip",
        doc="""\
effects:
  - name: flaky
    type: tool
    provider: shell
    on_error: skip
    params:
      command: ls
      args: ["/nonexistent-osi-fixture-path"]
  - name: cleanup
    type: tool
    provider: shell
    params:
      command: echo
      args: ["cleaned"]
""",
    ),
    Case(
        name="each_chain_loop",
        doc="""\
interface:
  inputs:
    items: {type: array, default: ["a", "b", "c"]}
effects:
  - type: loop
    name: each_chain
    each:
      in: input.items
      as: item
    body:
      - name: nap
        type: tool
        provider: shell
        params:
          command: echo
          args: ["{{item}}"]
""",
    ),
    Case(
        name="each_tree_loop_concurrency",
        doc="""\
interface:
  inputs:
    items: {type: array, default: ["a", "b", "c", "d"]}
effects:
  - type: loop
    name: each_tree
    flow: tree
    max_concurrency: 2
    each:
      in: input.items
      as: item
    body:
      - name: nap
        type: tool
        provider: shell
        params:
          command: echo
          args: ["{{item}}"]
""",
    ),
    Case(
        # Issue #737's own document: a loop inside a loop, each wide
        # enough to run more than one pass at once, plus a plain step
        # running alongside them -- the Tape's own Now area tree,
        # exercised against a real recorded run rather than a
        # hand-built one, five files wide so two passes finish
        # (`iter_0`/`iter_1`) while a third of five is still queued.
        name="nested_tree_loops",
        timeout_s=20.0,
        doc="""\
interface:
  inputs:
    groups: {type: array, default: ["a", "b"]}
    files: {type: array, default: [1, 2, 3, 4, 5]}
effects:
  - name: setup
    type: tool
    provider: shell
    params:
      command: sleep
      args: ["1"]
      allowed_commands: ["sleep"]
  - name: work
    type: dynamic
    flow: tree
    effects:
      - name: groups
        type: loop
        flow: tree
        max_concurrency: 2
        each:
          in: input.groups
          as: g
        body:
          - name: files
            type: loop
            flow: tree
            max_concurrency: 2
            each:
              in: input.files
              as: f
            body:
              - name: build
                type: dynamic
                effects:
                  - name: compile
                    type: tool
                    provider: shell
                    params:
                      command: sleep
                      args: ["4"]
                      allowed_commands: ["sleep"]
                  - name: check
                    type: tool
                    provider: shell
                    params:
                      command: sleep
                      args: ["2"]
                      allowed_commands: ["sleep"]
      - name: watcher
        type: tool
        provider: shell
        params:
          command: sleep
          args: ["40"]
          allowed_commands: ["sleep"]
  - name: done
    type: tool
    provider: shell
    params:
      command: echo
      args: ["done"]
      allowed_commands: ["echo"]
""",
    ),
    Case(
        name="prompt_chain",
        doc="""\
effects:
  - name: greet
    type: prompt
    template: "Say hello!"
  - name: thank
    type: prompt
    template: "Say thank you!"
""",
        replies="""\
prime.greet:
  - text: "hello there"
    tokens_sent: 5
    tokens_received: 3
prime.thank:
  - text: "you're welcome"
    tokens_sent: 4
    tokens_received: 3
""",
    ),
    Case(
        name="prompt_tree_loop_concurrency",
        doc="""\
interface:
  inputs:
    topics: {type: array, default: ["cats", "dogs", "birds"]}
effects:
  - type: loop
    name: drafts
    flow: tree
    max_concurrency: 2
    each:
      in: input.topics
      as: topic
    body:
      - name: draft
        type: prompt
        template: "Write one sentence about {{topic}}."
""",
        replies="""\
prime.drafts.iter_0.draft:
  - text: "cats are great"
    tokens_sent: 6
    tokens_received: 4
prime.drafts.iter_1.draft:
  - text: "dogs are great"
    tokens_sent: 6
    tokens_received: 4
prime.drafts.iter_2.draft:
  - text: "birds are great"
    tokens_sent: 6
    tokens_received: 4
""",
    ),
    Case(
        name="prompt_failing",
        doc="""\
effects:
  - name: ask
    type: prompt
    template: "Ask something risky."
""",
        replies="""\
prime.ask:
  - error:
      kind: server_error
      status: 500
      message: "scripted failure"
""",
    ),
]

# Issue #431's parity milestone: documents built only from the M0-H VM's own
# scope (`tool`/`json`, `dynamic`, a CEL `if`, `finally:` -- the Goal
# section of #431), each recorded against *both* engines under the
# same config, so `engine_parity.rs` can assert the two produce the
# same osi `--log` lines (apart from timing). `shell`/`prompt`/`loop`
# never appear here: electricity refuses every one of them.
PARITY_CASES: list[Case] = [
    Case(
        name="parity_tool_ok",
        doc="""\
effects:
  - name: hello
    type: tool
    provider: json
    params:
      mode: parse
      input: "\\"hi\\""
""",
    ),
    Case(
        name="parity_tool_failed_continue",
        doc="""\
effects:
  - name: flaky
    type: tool
    provider: json
    on_error: continue
    params:
      mode: parse
      input: "not valid json"
  - name: cleanup
    type: tool
    provider: json
    params:
      mode: parse
      input: "\\"done\\""
""",
    ),
    Case(
        name="parity_if_taken",
        doc="""\
effects:
  - name: gate
    type: if
    if:
      mode: cel
      expr: "true"
    then:
      - name: chosen
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"then-branch\\""
    else:
      - name: chosen
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"else-branch\\""
""",
    ),
    # Issue #635's own Flow screen: an untaken branch (so the · else
    # summary line has something real to read from) and an unnamed
    # `if` (so its own decision is inferred, never written by either
    # engine as a node at all).
    Case(
        name="parity_if_untaken",
        doc="""\
effects:
  - name: gate
    type: if
    if:
      mode: cel
      expr: "false"
    then:
      - name: chosen
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"then-branch\\""
    else:
      - name: chosen
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"else-branch\\""
""",
    ),
    Case(
        name="parity_if_unnamed",
        doc="""\
effects:
  - type: if
    if:
      mode: cel
      expr: "true"
    then:
      - name: then_branch
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"then-branch\\""
    else:
      - name: else_branch
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"else-branch\\""
""",
    ),
    Case(
        name="parity_finally",
        doc="""\
effects:
  - name: step
    type: tool
    provider: json
    params:
      mode: parse
      input: "\\"ok\\""
finally:
  - name: cleanup
    type: tool
    provider: json
    params:
      mode: parse
      input: "\\"cleaned\\""
""",
    ),
    Case(
        name="parity_dynamic_chain",
        doc="""\
effects:
  - type: dynamic
    name: group
    effects:
      - name: a
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"a\\""
      - name: b
        type: tool
        provider: json
        params:
          mode: parse
          input: "\\"b\\""
""",
    ),
]

# The Store screen's own fixture pair (issue #632, now read by issue
# #695's Store too): a run with a retried prompt, recorded against
# both engines the same way PARITY_CASES is, so `store_fixtures.rs`
# can load each engine's real final state instead of a hand-written
# one. `backoff_ms: 1`, not `0`:
# both engines' own retries compiler treats a falsy `backoff_ms`
# (`0` included) as unset and substitutes the 1000ms default
# (`core/compiler.py::_compile_prompt`'s own `or 1000`, ported as-is
# by `electricity-compiler`), so `0` would make this recording spend
# a real second in that backoff sleep for no reason.
COST_FIXTURE_CASES: list[Case] = [
    Case(
        name="prompt_retried",
        doc="""\
effects:
  - name: ask
    type: prompt
    template: "Ask something."
    prompt_type: json
    schema: {type: object, required: ["ans"]}
    retries: {max_attempts: 2, backoff_ms: 1}
  - name: thank
    type: prompt
    template: "Say thank you!"
""",
        replies="""\
prime.ask:
  - text: "not valid json"
    tokens_sent: 5
    tokens_received: 7
  - text: '{"ans": "ok"}'
    tokens_sent: 11
    tokens_received: 22
prime.thank:
  - text: "you're welcome"
    tokens_sent: 4
    tokens_received: 3
""",
    ),
]

# Issue #857's own reproduction document: a `while` loop
# (`max_iterations` well above the two passes it actually runs)
# whose body is a `use: path:` child -- a real, separate document,
# not an inline one -- declaring `outputs:`, so each pass's own
# prompt and tool drop out of state the moment that pass's `use`
# completes, exactly the shape the issue measured a real run's
# Totals/Store/effects counter getting wrong. Every sleep here is
# the document's own real duration (not shortened for the
# recording): `settle`'s own 4s, `nap`'s 1s and the tree `dynamic`'s
# own four 3s tools, long enough for a poll to catch a step already
# finished before its own `use` parent collapses it, the same way a
# real run's live-state writes do, and for `finally:`'s own two
# steps to start and end between two such polls (issue #857).
GAP_SHAPES_CASES: list[Case] = [
    Case(
        name="gap_shapes",
        doc="""\
adapter: scripted
model: test
interface:
  inputs:
    items: {type: array, default: [1, 2, 3]}
effects:
  - type: loop
    name: passes
    max_iterations: 6
    while:
      mode: cel
      expr: "state.iter.count < 2"
    body:
      - type: use
        name: pass
        path: gap-pass.yml
        outputs:
          said: {path: prime.ask.value}
  - type: loop
    name: items
    each: {in: "input.items", as: "item"}
    body:
      - type: tool
        name: nap
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: [sleep]}
  - type: dynamic
    name: fan
    flow: tree
    effects:
      - {type: tool, name: a, provider: shell, params: {command: sleep, args: ["3"], allowed_commands: [sleep]}}
      - {type: tool, name: b, provider: shell, params: {command: sleep, args: ["3"], allowed_commands: [sleep]}}
      - {type: tool, name: c, provider: shell, params: {command: sleep, args: ["3"], allowed_commands: [sleep]}}
      - {type: tool, name: d, provider: shell, params: {command: sleep, args: ["3"], allowed_commands: [sleep]}}
finally:
  - type: use
    name: wrapup
    path: gap-wrapup.yml
""",
        extra_files={
            "gap-pass.yml": """\
effects:
  - type: prompt
    name: ask
    template: "one question for this pass"
  - type: tool
    name: settle
    provider: shell
    params: {command: sleep, args: ["4"], allowed_commands: [sleep]}
""",
            "gap-wrapup.yml": """\
effects:
  - type: tool
    name: tidy
    provider: json
    params: {mode: stringify, input: {done: true}}
  - type: tool
    name: note
    provider: json
    params: {mode: stringify, input: {noted: true}}
""",
        },
        replies="""\
prime.passes.iter_0.pass.ask:
  - text: "first answer"
    tokens_sent: 3000
    tokens_received: 500
prime.passes.iter_1.pass.ask:
  - text: "second answer"
    tokens_sent: 3200
    tokens_received: 400
""",
        timeout_s=30.0,
    ),
]

# Issue #637's own fixtures: a real `cof` run against the reference
# fake CLIs under `tests/agent_live_fakes/` (streamed slowly with real
# `time.sleep`s, so a poll mid-run genuinely catches `meta.live` and
# the transcript partway through, DESIGN.md's "record ... from a cof
# run with the fake CLIs"). `electricity` refuses the `agent` provider
# outright, so these only ever record against `cof`.
FAKE_PI_BINARY = str(Path(__file__).resolve().parent.parent / "tests" / "agent_live_fakes" / "fake_pi.py")
FAKE_CLAUDE_BINARY = str(
    Path(__file__).resolve().parent.parent / "tests" / "agent_live_fakes" / "fake_claude.py"
)
# Committed in place of the real, machine-local path above, so a
# committed fixture never carries a local path, deliberately rather
# than relying on `scrub`'s safety net: a path under this
# repository's own worktree still starts with `/Users/<name>/...` on
# the recording machine, which `scrub`'s `/Users/` pattern only
# strips the username segment from, leaving the rest of the local
# checkout's own path -- not a secret,
# but not reproducible either, and this reads better as a committed
# fixture than a half-scrubbed one would).
AGENT_LIVE_CASES: list[Case] = [
    Case(
        name="agent_live_pi",
        timeout_s=20.0,
        doc="""\
interface:
  inputs:
    items: {type: array, default: ["only"]}
effects:
  - name: top_agent
    type: tool
    provider: agent
    params:
      engine: pi
      prompt: "Fix the bug."
      tools: [read, bash, edit]
      transcript: top_agent_transcript.jsonl
  - type: loop
    name: fan
    flow: tree
    each:
      in: input.items
      as: item
    body:
      - name: tree_agent
        type: tool
        provider: agent
        params:
          engine: pi
          prompt: "Pass {{item}}."
          tools: [read, bash, edit]
          transcript: tree_agent_transcript.jsonl
""",
        extra_runtime={"plugins": {"agent": {"pi": {"binary": FAKE_PI_BINARY}}}},
        config_for_commit={
            "default_adapter": "scripted",
            "default_model": "scripted-model",
            "runtime": {
                "adapters": {"scripted": {}},
                "plugins": {
                    "agent": {"pi": {"binary": "oscilloscope/tests/agent_live_fakes/fake_pi.py"}}
                },
            },
        },
    ),
    Case(
        name="agent_live_claude_code",
        timeout_s=15.0,
        doc="""\
effects:
  - name: top_agent
    type: tool
    provider: agent
    params:
      engine: claude_code
      prompt: "Fix the bug."
      transcript: top_agent_transcript.jsonl
""",
        extra_runtime={"plugins": {"agent": {"claude_code": {"binary": FAKE_CLAUDE_BINARY}}}},
        config_for_commit={
            "default_adapter": "scripted",
            "default_model": "scripted-model",
            "runtime": {
                "adapters": {"scripted": {}},
                "plugins": {
                    "agent": {
                        "claude_code": {
                            "binary": "oscilloscope/tests/agent_live_fakes/fake_claude.py"
                        }
                    }
                },
            },
        },
    ),
    # Issue #637's acceptance item 2: SIGINT lands mid tool call,
    # during `fake_pi.py`'s own first (2.5s) sleep, the same shape
    # `/tmp/orch-probes/agent-live/cancel_state.py` confirmed cof
    # itself leaves `meta.live` in place for, no `completed_at` --
    # the fixture a watcher reads an interrupted run's own agent from.
    Case(
        name="agent_live_pi_cancelled",
        timeout_s=10.0,
        doc="""\
effects:
  - name: top_agent
    type: tool
    provider: agent
    params:
      engine: pi
      prompt: "Fix the bug."
      tools: [read, bash, edit]
      transcript: top_agent_transcript.jsonl
""",
        extra_runtime={"plugins": {"agent": {"pi": {"binary": FAKE_PI_BINARY}}}},
        config_for_commit={
            "default_adapter": "scripted",
            "default_model": "scripted-model",
            "runtime": {
                "adapters": {"scripted": {}},
                "plugins": {
                    "agent": {"pi": {"binary": "oscilloscope/tests/agent_live_fakes/fake_pi.py"}}
                },
            },
        },
        signals=[SignalStep(after_s=1.0, sig=signal.SIGINT)],
    ),
]


# Issue #675's own fixture: a real, slow-streaming prompt, recorded
# against both engines (`PROMPT_LIVE_STREAM_CASES` below pairs them
# the same way `COST_FIXTURE_CASES` does). The `scripted` adapter's
# own `chunks` deliver every delta at once, with no delay between
# them for a `--live-state` poll to ever catch mid-stream -- a raw
# loopback server standing in for a real `ollama`, answering on its
# own real delay, is the only way either engine's `meta.live`/
# `progress` actually gets caught partway through (the same
# substitution `oscilloscope/crates/oscilloscope/tests/e2e_tui_pty.rs`'s
# own `spawn_slow_ollama_mock` already makes for the same reason).
def spawn_slow_ollama_mock() -> int:
    """Binds an ephemeral port, answers every connection, and returns
    the port. Both engines' own preflight `check()` (ahead of the real
    call) sends a plain `GET /api/tags`, answered instantly and empty;
    a `POST .../api/generate` gets two NDJSON deltas on a real delay,
    then a `done: true` carrying `prompt_eval_count`/`eval_count` --
    one listener, not one single-shot connection, since a run that
    probes before it calls needs both answered."""
    import socket

    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(4)
    port = listener.getsockname()[1]

    def handle(conn: socket.socket) -> None:
        with conn:
            try:
                request = conn.recv(8192)
            except OSError:
                return
            if b"/api/generate" not in request:
                conn.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                return
            # Nothing streamed yet -- `meta.live`/`progress` read
            # `waiting_for_first_token` for as long as this lasts.
            time.sleep(1.5)
            conn.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n"
                b"Connection: close\r\n\r\n"
            )
            conn.sendall(b'{"model":"demo","response":"Thanks ","done":false}\n')
            time.sleep(1.2)
            conn.sendall(
                b'{"model":"demo","response":"for the report.","done":false}\n'
            )
            time.sleep(0.3)
            conn.sendall(
                b'{"model":"demo","response":"","done":true,"done_reason":"stop",'
                b'"prompt_eval_count":8,"eval_count":4}\n'
            )

    def serve() -> None:
        while True:
            try:
                conn, _ = listener.accept()
            except OSError:
                return
            threading.Thread(target=handle, args=(conn,), daemon=True).start()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    return port


PROMPT_LIVE_STREAM_CASES: list[Case] = [
    Case(
        name="prompt_live_stream",
        timeout_s=10.0,
        doc="""\
adapter: ollama
model: demo
effects:
  - name: ask
    type: prompt
    template: "Say hi."
""",
        default_adapter="ollama",
        default_model="demo",
        expected_adapter="ollama",
        # `extra_runtime`'s own `base_url` is filled in per engine run
        # (a fresh mock, a fresh port, right before each `record_one`
        # call below) -- this placeholder is only ever read after
        # `main()` overwrites it.
        extra_runtime={"adapters": {"ollama": {"base_url": ""}}},
    ),
]


def record_one(
    case: Case,
    engine_bin: str,
    engine: str = "cof",
    out_name: str | None = None,
) -> None:
    """Records one case against *engine* (``"cof"`` or
    ``"electricity"``, issue #431's parity milestone), under *out_name*
    (defaulting to ``case.name``, so two engines never clobber each
    other's fixture when a caller passes a distinct name per engine).
    """
    print(f"recording {case.name} ({engine}) ...", file=sys.stderr)
    with tempfile.TemporaryDirectory(prefix="osi-record-") as scratch:
        scratch_path = Path(scratch)
        home = scratch_path / "home"
        home.mkdir()
        work = scratch_path / "work"
        work.mkdir()
        run_dir = scratch_path / "run"
        run_dir.mkdir()

        doc_path = work / "do.yml"
        doc_path.write_text(case.doc, encoding="utf-8")
        if case.extra_files is not None:
            for filename, contents in case.extra_files.items():
                (work / filename).write_text(contents, encoding="utf-8")

        # `default_adapter`/`default_model` are Circuitry's own config
        # keys (`cli/config.py`) — a bare `"adapter": "scripted"` is an
        # unknown key the config loader silently ignores, so every run
        # fell back to the built-in `ollama` default instead of the
        # scripted adapter. `runtime.adapters.scripted.replies_file`
        # is always set, even with no replies, so `resolve_effective_
        # settings` has a concrete adapter config to report regardless.
        config: dict = {
            "default_adapter": case.default_adapter,
            "default_model": case.default_model,
            "runtime": {"adapters": {"scripted": {}}},
        }
        if case.replies is not None:
            replies_path = work / "replies.yaml"
            replies_path.write_text(case.replies, encoding="utf-8")
            config["runtime"]["adapters"]["scripted"]["replies_file"] = "replies.yaml"
        if case.extra_runtime is not None:
            config["runtime"].update(case.extra_runtime)
        config_path = work / "config.json"
        config_path.write_text(json.dumps(config), encoding="utf-8")

        live_state = run_dir / "state.live.json"
        out_state = run_dir / "state.json"
        events_path = run_dir / "events.jsonl"

        env = dict(os.environ)
        for key in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL"):
            env.pop(key, None)
        env["HOME"] = str(home)

        if engine == "electricity":
            # DESIGN.md §4.2's own argv shape: `<config> <doc> -e
            # k=v... --out <dir>/state.json [--events ...]
            # [--live-state ...]`.
            cmd = [
                engine_bin,
                str(config_path),
                str(doc_path),
                "--out",
                str(out_state),
                "--events",
                str(events_path),
                "--live-state",
                str(live_state),
            ]
        else:
            cmd = [
                engine_bin,
                "run",
                str(doc_path),
                "--config",
                str(config_path),
                "--quiet",
                "--live-state",
                str(live_state),
                "--out",
                str(out_state),
                "--events",
                str(events_path),
            ]

        proc = subprocess.Popen(
            cmd,
            cwd=work,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )

        start = time.monotonic()
        snapshots: list[dict] = []
        last_fingerprint: tuple[float, int] | None = None
        pending_signals = sorted(case.signals, key=lambda s: s.after_s)
        deadline = start + (case.timeout_s if case.timeout_s is not None else HARD_TIMEOUT_S)

        while True:
            elapsed = time.monotonic() - start
            while pending_signals and elapsed >= pending_signals[0].after_s:
                step = pending_signals.pop(0)
                try:
                    os.killpg(proc.pid, step.sig)
                except (ProcessLookupError, PermissionError):
                    # The group already exited between this poll and the
                    # scheduled signal (a fast-dying process, or a second
                    # signal queued after a prior one already ended it) --
                    # not an error worth failing the recording over.
                    pass

            if live_state.exists():
                st = live_state.stat()
                fingerprint = (st.st_mtime, st.st_size)
                if fingerprint != last_fingerprint:
                    try:
                        data = json.loads(live_state.read_text(encoding="utf-8"))
                    except (OSError, json.JSONDecodeError):
                        data = None
                    if data is not None:
                        snapshots.append({"t": round(elapsed, 3), "state": data})
                        last_fingerprint = fingerprint

            if proc.poll() is not None:
                break
            if time.monotonic() > deadline:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=5)
                break
            time.sleep(POLL_INTERVAL_S)

        stdout, stderr = proc.communicate(timeout=5)
        exit_code = proc.returncode

        # One more poll in case the final write landed between the last
        # loop iteration and exit.
        if live_state.exists():
            st = live_state.stat()
            fingerprint = (st.st_mtime, st.st_size)
            if fingerprint != last_fingerprint:
                try:
                    data = json.loads(live_state.read_text(encoding="utf-8"))
                except (OSError, json.JSONDecodeError):
                    data = None
                if data is not None:
                    snapshots.append({"t": round(time.monotonic() - start, 3), "state": data})

        # Fail loudly (not just a silently-wrong fixture) if a run's
        # own effective settings didn't actually select the scripted
        # adapter — checked against the final `--out` write when there is
        # one, else the last live-state snapshot (an aborted case has
        # neither; the `runtime` key has never been observed there
        # either, so there is nothing to assert).
        final_state: dict | None = None
        if out_state.exists():
            try:
                final_state = json.loads(out_state.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError):
                final_state = None
        elif snapshots:
            final_state = snapshots[-1]["state"]
        if final_state is not None:
            observed_adapter = final_state.get("runtime", {}).get("effective_settings", {}).get("adapter")
            # Issue #433: a missing key failed open here (silently
            # skipping the check instead of catching a fixture whose
            # final state doesn't even carry `effective_settings` at
            # all) -- always assert, so a missing adapter fails loudly
            # with its own message instead of either passing silently
            # or being folded into the generic "not 'scripted'" one.
            assert observed_adapter is not None, (
                f"{case.name}: runtime.effective_settings.adapter is missing "
                "from the final state entirely — the scripted adapter's own "
                "selection can't be checked at all (K1)"
            )
            assert observed_adapter == case.expected_adapter, (
                f"{case.name}: runtime.effective_settings.adapter was "
                f"{observed_adapter!r}, not {case.expected_adapter!r} (K1)"
            )

        events_text = events_path.read_text(encoding="utf-8") if events_path.exists() else ""

        write_fixture(
            case,
            doc_path,
            config_path,
            work,
            scratch_path,
            home,
            snapshots,
            stdout,
            stderr,
            exit_code,
            events_text,
            out_name=out_name,
        )


def scrub(text: str, *scrub_paths: Path) -> str:
    # Longest path first, and each path's **resolved** (symlink-free)
    # form scrubbed ahead of its as-given form: macOS's `tempfile`
    # returns a path under `/var/folders/...`, a symlink to the real
    # `/private/var/folders/...` — `cof` itself resolves paths before
    # writing them into state (`_orchestration_dir`, `orchestration_
    # path`), so the as-given replace alone left `/private<SCRUBBED>`
    # behind every time. A shorter path replaced first could also
    # leave a dangling `<SCRUBBED>/...` inside a longer one still
    # waiting its turn, hence the length sort.
    resolved = [p.resolve() for p in scrub_paths]
    all_paths = sorted({*scrub_paths, *resolved}, key=lambda p: len(str(p)), reverse=True)
    for p in all_paths:
        text = text.replace(str(p), "<SCRUBBED>")
    # A safety net beyond the paths this script itself created: any
    # other absolute/temp path or the real username that leaked in some
    # other way (CLAUDE.md's own rule for committed fixtures).
    text = re.sub(r"/Users/[^/\s\"']+", "<SCRUBBED>", text)
    text = re.sub(r"/home/[^/\s\"']+", "<SCRUBBED>", text)
    text = re.sub(r"/private/var/folders/[^\s\"']+", "<SCRUBBED>", text)
    text = re.sub(r"/var/folders/[^\s\"']+", "<SCRUBBED>", text)
    text = re.sub(r"/private/[^\s\"']+", "<SCRUBBED>", text)
    return re.sub(r"/tmp/[^\s\"']+", "<SCRUBBED>", text)


def write_fixture(
    case: Case,
    doc_path: Path,
    config_path: Path,
    work: Path,
    scratch_path: Path,
    home: Path,
    snapshots: list[dict],
    stdout: bytes,
    stderr: bytes,
    exit_code: int,
    events_text: str = "",
    out_name: str | None = None,
) -> None:
    out_dir = FIXTURES_DIR / (out_name or case.name)
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True)

    shutil.copy(doc_path, out_dir / "do.yml")
    if case.extra_files is not None:
        for filename in case.extra_files:
            shutil.copy(work / filename, out_dir / filename)
    # Named `config.fixture.json`, not `config.json`: the repository's
    # own `.gitignore` blanket-ignores `config.json` everywhere, to
    # keep a real local config from ever being committed by accident.
    # An agent-live case substitutes `case.config_for_commit` instead
    # of copying the real config it ran with: that config's own
    # `pi.binary`/`claude_code.binary` is this recording machine's
    # real, absolute path to the fake CLI, meaningless (and
    # potentially a real username) anywhere else.
    if case.config_for_commit is not None:
        (out_dir / "config.fixture.json").write_text(
            json.dumps(case.config_for_commit, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
    else:
        shutil.copy(config_path, out_dir / "config.fixture.json")
    if case.replies is not None:
        (out_dir / "replies.yaml").write_text(case.replies, encoding="utf-8")
    # An agent-live case's own `transcript` param names a file
    # relative to `work` (the run's own cwd) -- copy it alongside the
    # rest of the fixture when the run actually wrote one.
    for transcript_path in sorted(work.glob("*.jsonl")):
        shutil.copy(transcript_path, out_dir / transcript_path.name)

    snapshots_text = "\n".join(json.dumps(s, sort_keys=True) for s in snapshots) + ("\n" if snapshots else "")
    # The agent-live cases' own fake CLI lives at a stable, real path
    # under this checkout (never under `work`/`scratch_path`/`home`),
    # so it needs its own scrub entry -- `meta.live`/`meta.raw` never
    # carry it, but `runtime.effective_settings` does, as the
    # resolved `pi.binary`/`claude_code.binary` config value.
    fakes_dir = Path(FAKE_PI_BINARY).parent
    snapshots_text = scrub(snapshots_text, work, scratch_path, home, fakes_dir)
    (out_dir / "snapshots.jsonl").write_text(snapshots_text, encoding="utf-8")

    if events_text:
        (out_dir / "events.jsonl").write_text(
            scrub(events_text, work, scratch_path, home, fakes_dir), encoding="utf-8"
        )

    stdout_text = scrub(stdout.decode("utf-8", errors="replace"), work, scratch_path, home, fakes_dir)
    stderr_text = scrub(stderr.decode("utf-8", errors="replace"), work, scratch_path, home, fakes_dir)
    (out_dir / "stdout.txt").write_text(stdout_text, encoding="utf-8")
    (out_dir / "stderr.txt").write_text(stderr_text, encoding="utf-8")

    # Python's own `Popen.returncode` reports a signal-terminated
    # process as a negative number (`-signum`); osi, reading the real
    # OS wait status directly, applies the POSIX `128 + signum`
    # convention instead (`supervise::exit_code`) -- normalize here so
    # the fixture's own exit code is the one osi will actually report.
    normalized_exit_code = 128 + (-exit_code) if exit_code < 0 else exit_code
    (out_dir / "exit_code.txt").write_text(f"{normalized_exit_code}\n", encoding="utf-8")

    meta = {
        "signals": [[s.after_s, s.sig.name] for s in case.signals],
    }
    (out_dir / "meta.json").write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8")


LANES_FIXTURE_DIR = DESIGN_FIXTURES_DIR.parent / "lanes"
#: One run takes a little over two minutes; a slow machine gets twice that.
LANES_TIMEOUT_S = 300.0
#: One history run per entry: its own pace (`STAGED_PACE`), and whether its checks found something,
#: so `fix` had work to do.
LANES_HISTORY = [
    (0.92, True),
    (1.0, False),
    (1.08, False),
    (0.88, True),
    (1.15, False),
    (0.97, False),
    (1.04, True),
    (0.94, False),
    (1.21, True),
    (1.01, False),
]
#: What a committed fixture must never carry: a path of the machine that recorded it. No slash is
#: required after `/private`: an incomplete scrub once left exactly `/private<SCRUBBED>` behind.
LEAKED_PATH = re.compile(r"/Users/|/home/[^\s\"']+|/var/folders|/private|(?<!<)/tmp/")

DESIGN_LONG_FIXTURE_DIR = Path(__file__).resolve().parent.parent / "design" / "fixtures" / "long"
#: issue #862's own long-run design fixture takes about four minutes
#: end to end -- several times every other case's own `HARD_TIMEOUT_S`.
DESIGN_LONG_TIMEOUT_S = 360.0


def record_design_long_fixture(engine_bin: str) -> None:
    """Re-records `design/fixtures/long/` (issue #862's
    `signal--long--*`/`signal--ended--187x61` frames): `cof` with the
    scripted adapter against that directory's own already-committed
    `do.yml`/`config.json`/`replies.yaml`, started and left to finish
    on its own, the same way `record_one` runs every other fixture --
    just against this one directory's own inputs in place, rather
    than a `Case`'s own synthetic document, and over several minutes
    instead of `HARD_TIMEOUT_S`. Overwrites that directory's own
    `events.jsonl`/`state.live.json`/`stdout.txt`/`stderr.txt`; a
    real run's own timing is never reproducible, so check the diff
    like any other commit, the same caution this module's own
    docstring already gives every other case.
    """
    work = DESIGN_LONG_FIXTURE_DIR
    doc_path = work / "do.yml"
    config_path = work / "config.json"
    if not doc_path.exists() or not config_path.exists():
        print(f"record_fixtures.py: {work} has no do.yml/config.json to record", file=sys.stderr)
        return
    print("recording design/fixtures/long (cof) ...", file=sys.stderr)
    with tempfile.TemporaryDirectory(prefix="osi-record-long-") as scratch:
        home = Path(scratch) / "home"
        home.mkdir()
        # Live state and events go to the scratch directory, never
        # straight into the committed fixture: `cof` writes
        # `--live-state` throughout the run, several minutes long,
        # so writing it there directly would leave the committed
        # fixture mid-run if this script is ever killed or crashes
        # partway -- only a run that actually finished replaces it,
        # copied over whole, below.
        scratch_live_state = Path(scratch) / "state.live.json"
        out_state = Path(scratch) / "state.json"
        scratch_events = Path(scratch) / "events.jsonl"
        env = dict(os.environ)
        for key in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL"):
            env.pop(key, None)
        env["HOME"] = str(home)
        cmd = [
            engine_bin,
            "run",
            str(doc_path),
            "--config",
            str(config_path),
            "--quiet",
            "--live-state",
            str(scratch_live_state),
            "--out",
            str(out_state),
            "--events",
            str(scratch_events),
        ]
        proc = subprocess.run(
            cmd,
            cwd=work,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            start_new_session=True,
            timeout=DESIGN_LONG_TIMEOUT_S,
            check=False,
        )
        if proc.returncode != 0 or not scratch_events.exists() or not scratch_live_state.exists():
            print(
                f"record_fixtures.py: design/fixtures/long run failed (exit {proc.returncode}), "
                "leaving the committed fixture untouched",
                file=sys.stderr,
            )
            sys.stderr.buffer.write(proc.stderr)
            return
        for path in (scratch_events, scratch_live_state):
            text = path.read_text(encoding="utf-8")
            path.write_text(scrub(text, work, home), encoding="utf-8")
        # Only now, with a finished run's own output in hand, does
        # the committed fixture change at all.
        shutil.copyfile(scratch_events, work / "events.jsonl")
        shutil.copyfile(scratch_live_state, work / "state.live.json")
        (work / "stdout.txt").write_bytes(proc.stdout)
        (work / "stderr.txt").write_bytes(proc.stderr)


def _report_leaked_paths(*directories: Path, names: tuple[str, ...] = ()) -> int:
    """1, naming each file, when one under `directories` carries a path of the machine that recorded
    it, or one of `names`; else 0."""
    failures = []
    for path in sorted(p for directory in directories for p in directory.rglob("*")):
        if not path.is_file():
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        if LEAKED_PATH.search(text) or any(name in text for name in names):
            failures.append(path)
    if failures:
        print("fixtures with a leaked path or name:", file=sys.stderr)
        for f in failures:
            print(f"  {f}", file=sys.stderr)
        return 1
    return 0


def check_no_leaked_paths() -> int:
    """A standing test, not just a recording-time scrub: fails if any committed fixture under
    `tests/fixtures/` or `design/fixtures/lanes/` still names the machine it was recorded on."""
    return _report_leaked_paths(FIXTURES_DIR, LANES_FIXTURE_DIR)


def record_streaming_design_fixture(cof_bin: str) -> int:
    """Records `design/fixtures/streaming/` (issue #864): a labelled
    `each` loop whose body reports, asks a prompt that streams over
    several seconds through the `pi` adapter (the staged `fakes/pi`
    kept beside this fixture, a real subprocess with real `time.
    sleep`s), and runs a tool. `streaming.yml`/`config.json`/
    `fakes/pi` are themselves committed inputs, read from
    `DESIGN_FIXTURES_DIR` unchanged -- only `events.jsonl`,
    `state.live.json`, `stdout.txt` and `stderr.txt` are written.

    Polls `--live-state` for the instant the first pass's prompt is a
    few seconds into writing its reply (`phase` already `"writing"`,
    `text_tail` neither empty nor the whole reply) into a scratch
    directory, waits for the real run to actually finish, and only
    then replaces the committed files: a crashed or killed-early
    recording never corrupts the last good fixture. The run's own
    final state never carries `meta.live` at all once a prompt
    finishes (the adapter clears it), so unlike `record_one`'s own
    fixtures this one cannot be reconstructed after the fact from a
    completed run with `oscilloscope_core::model::truncate_state_to`
    -- it has to be caught while genuinely still streaming.
    """
    fakes_dir = DESIGN_FIXTURES_DIR / "fakes"

    with tempfile.TemporaryDirectory(prefix="osi-record-streaming-") as scratch:
        scratch_path = Path(scratch)
        home = scratch_path / "home"
        home.mkdir()
        work = scratch_path / "work"
        work.mkdir()
        # Run against copies in `work/`, never the committed files'
        # own real repository path directly -- `cof` writes the
        # document's own absolute path into state
        # (`_orchestration_dir`/`orchestration_path`), and only a
        # scratch path is one `scrub()` already knows to erase
        # wholesale; a committed fixture carries no local path at all.
        doc_path = work / "streaming.yml"
        doc_path.write_text(
            (DESIGN_FIXTURES_DIR / "streaming.yml").read_text(encoding="utf-8"), encoding="utf-8"
        )
        config_path = work / "config.json"
        config_path.write_text(
            (DESIGN_FIXTURES_DIR / "config.json").read_text(encoding="utf-8"), encoding="utf-8"
        )
        live_state = scratch_path / "state.live.json"
        out_state = scratch_path / "state.json"
        events_path = scratch_path / "events.jsonl"
        stdout_path = scratch_path / "stdout.txt"
        stderr_path = scratch_path / "stderr.txt"

        env = dict(os.environ)
        for key in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL"):
            env.pop(key, None)
        env["HOME"] = str(home)
        env["PATH"] = f"{fakes_dir}{os.pathsep}{env.get('PATH', '')}"

        cmd = [
            cof_bin,
            "run",
            str(doc_path),
            "--config",
            str(config_path),
            "--quiet",
            "--live-state",
            str(live_state),
            "--out",
            str(out_state),
            "--events",
            str(events_path),
        ]

        frozen: dict | None = None
        with open(stdout_path, "wb") as out_f, open(stderr_path, "wb") as err_f:
            proc = subprocess.Popen(
                cmd,
                cwd=work,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=out_f,
                stderr=err_f,
                start_new_session=True,
            )

            deadline = time.monotonic() + 45.0
            while True:
                if proc.poll() is not None:
                    break
                if time.monotonic() > deadline:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait(timeout=5)
                    break
                if frozen is None and live_state.exists():
                    try:
                        data = json.loads(live_state.read_text(encoding="utf-8"))
                    except (OSError, json.JSONDecodeError):
                        data = None
                    if data is not None:
                        live = (
                            data.get("prime", {})
                            .get("parts", {})
                            .get("iter_0", {})
                            .get("draw", {})
                            .get("meta", {})
                            .get("live")
                        )
                        if isinstance(live, dict) and live.get("phase") == "writing":
                            tail_len = len(live.get("text_tail") or "")
                            if 60 <= tail_len <= 150:
                                frozen = data
                time.sleep(POLL_INTERVAL_S)

        assert frozen is not None, (
            "record_streaming_design_fixture: never caught the model a few "
            "seconds into writing its reply -- the fake pi's own pacing or "
            "the poll window needs a look"
        )
        assert proc.returncode == 0, (
            f"record_streaming_design_fixture: the run itself failed (exit {proc.returncode})"
        )

        cutoff = frozen["prime"]["parts"]["iter_0"]["draw"]["meta"]["live"]["updated_at"]
        # `fromisoformat` only accepts a trailing "Z" from Python 3.11;
        # this script's own venv runs that, but a plain "Z" parses
        # nowhere near as a timezone offset on 3.10, so it is replaced
        # the same way `event_at_or_before_cutoff` already replaces it
        # in every events-file timestamp it reads below.
        cutoff_dt = datetime.fromisoformat(cutoff.replace("Z", "+00:00"))

        def event_at_or_before_cutoff(line: str) -> bool:
            try:
                ts = json.loads(line).get("ts")
            except json.JSONDecodeError:
                return True
            if not isinstance(ts, str):
                return True
            return datetime.fromisoformat(ts.replace("Z", "+00:00")) <= cutoff_dt

        events_text = events_path.read_text(encoding="utf-8") if events_path.exists() else ""
        kept_lines = [
            line for line in events_text.splitlines() if line.strip() and event_at_or_before_cutoff(line)
        ]

        def finalize(text: str) -> str:
            return scrub(text, scratch_path, home, work)

        frozen_text = finalize(json.dumps(frozen, indent=2, sort_keys=True) + "\n")
        events_out = finalize("\n".join(kept_lines) + ("\n" if kept_lines else ""))
        stdout_text = finalize(stdout_path.read_text(encoding="utf-8", errors="replace"))
        stderr_text = finalize(stderr_path.read_text(encoding="utf-8", errors="replace"))

        (DESIGN_FIXTURES_DIR / "state.live.json").write_text(frozen_text, encoding="utf-8")
        (DESIGN_FIXTURES_DIR / "events.jsonl").write_text(events_out, encoding="utf-8")
        (DESIGN_FIXTURES_DIR / "stdout.txt").write_text(stdout_text, encoding="utf-8")
        (DESIGN_FIXTURES_DIR / "stderr.txt").write_text(stderr_text, encoding="utf-8")

    print(f"recorded design/fixtures/streaming (frozen at {cutoff})", file=sys.stderr)
    return 0


def _lanes_nodes(node: object, path: str = "prime") -> dict[str, dict]:
    """Every node below `node` that carries a `meta`, by its path."""
    found: dict[str, dict] = {}
    if isinstance(node, dict):
        if isinstance(node.get("meta"), dict):
            found[path] = node
        for key, child in node.items():
            if key not in ("meta", "value", "last"):
                found.update(_lanes_nodes(child, f"{path}.{key}"))
    return found


def _lanes_calls(state: dict, pattern: str) -> tuple[list[dict], list[dict]]:
    """The running and the finished calls whose path matches `pattern`, each as its `meta`."""
    running, finished = [], []
    for path, node in _lanes_nodes(state.get("prime")).items():
        if re.fullmatch(pattern, path):
            (finished if node["meta"].get("completed_at") else running).append(node["meta"])
    return running, finished


def _lanes_writing(calls: list[dict]) -> int:
    """How many running prompts are some way into writing their reply."""
    lives = [call.get("live") or {} for call in calls]
    return sum(live.get("phase") == "writing" and len(live.get("text_tail") or "") >= 60 for live in lives)


def _lanes_build_moment(state: dict) -> bool:
    edits = r"prime\.build\.repos\.iter_%s\.edit_files\.iter_\d+\.edit"
    each_repo = [_lanes_calls(state, edits % n)[0] for n in (0, 1)]
    running, finished = _lanes_calls(state, edits % r"\d+")
    planned = sum(len(repo["files"]) for repo in state["input"]["repos"])
    return (
        all(each_repo)
        and len(running) >= 6
        and 1 <= _lanes_writing(running) < len(running)
        and len(finished) >= 4
        and planned - len(running) - len(finished) >= 4
    )


def _lanes_check_moment(state: dict) -> bool:
    sweep = r"prime\.check\.sweep\."
    reads, _ = _lanes_calls(state, sweep + r"inspect\.iter_\d+\.files\.iter_\d+\.read")
    checks, checked = _lanes_calls(state, sweep + r"checks\.iter_\d+\.each_check\.iter_\d+\.run_check")
    typed, _ = _lanes_calls(state, sweep + "typed")
    return bool(typed and checked) and len(reads) >= 4 and _lanes_writing(reads) >= 1 and len(checks) >= 2


def _lanes_verify_moment(state: dict) -> bool:
    running, _ = _lanes_calls(state, r"prime\.verify\.walk_through")
    live = (running[0].get("live") or {}) if running else {}
    return (live.get("turns") or 0) >= 4 and bool(live.get("current_tool"))


LANES_MOMENTS = {
    "build": _lanes_build_moment,
    "check": _lanes_check_moment,
    "verify": _lanes_verify_moment,
}


def _lines_up_to(text: str, key: str, taken_at: float) -> list[str]:
    """The complete JSON lines of `text` whose own time, under `key`, is not after `taken_at`."""
    kept = []
    for line in text.splitlines(keepends=True):
        if line.endswith("\n"):
            ts = datetime.fromisoformat(json.loads(line)[key].replace("Z", "+00:00")).timestamp()
            if ts <= taken_at:
                kept.append(line)
    return kept


def _events_agree(state: dict, event_lines: list[str]) -> bool:
    """Whether the state and the events name the same calls as running. The engine writes the two
    separately, so a moment caught between the two writes is skipped, and the next poll tried."""
    open_paths: dict[int, str] = {}
    for line in event_lines:
        event = json.loads(line)
        if event["ev"] == "start":
            open_paths[event["id"]] = event["path"]
        elif event["ev"] == "end":
            open_paths.pop(event["id"], None)
    nodes = _lanes_nodes(state.get("prime"))
    running = {p for p, n in nodes.items() if "live" in n["meta"] and not n["meta"].get("completed_at")}
    with_live = {p for p in open_paths.values() if "live" in nodes.get(p, {"meta": {}})["meta"]}
    finished = {p for p, n in nodes.items() if n["meta"].get("completed_at")}
    return running == with_live and not finished & set(open_paths.values())


def _record_lanes_run(
    engine_bin: str, scratch: Path, out_dir: Path, *, pace: float, checks_found: bool, moments: bool
) -> None:
    """One run of `lanes/change.yml`, in its own copy of the inputs under `scratch`, written scrubbed
    to `out_dir`: with `moments`, a directory per frozen moment and one for the ended run; without,
    the ended run's own `state.live.json`, which is all a history run needs."""
    home = scratch / "home"
    home.mkdir(parents=True)
    work = scratch / "work"
    shutil.copytree(LANES_FIXTURE_DIR / "parts", work / "parts")
    shutil.copytree(LANES_FIXTURE_DIR / "fakes", work / "fakes", ignore=shutil.ignore_patterns("__pycache__"))
    for name in ("change.yml", "config.json", "replies.yaml"):
        shutil.copy(LANES_FIXTURE_DIR / name, work / name)
    live_state, state_path = scratch / "state.live.json", scratch / "state.json"
    events_path = scratch / "events.jsonl"

    def write_moment(name: str, state_name: str, state_text: str, event_lines: list[str], taken_at: float) -> None:
        directory = out_dir / name
        (directory / "transcripts").mkdir(parents=True)
        (directory / state_name).write_text(scrub(state_text, scratch, home, work), encoding="utf-8")
        (directory / "events.jsonl").write_text(scrub("".join(event_lines), scratch, home, work), encoding="utf-8")
        (directory / "taken-at").write_text(f"{taken_at:.3f}\n", encoding="utf-8")
        for transcript in sorted((work / "transcripts").glob("*.jsonl")):
            lines = _lines_up_to(transcript.read_text(encoding="utf-8"), "t", taken_at)
            if lines:
                text = scrub("".join(lines), scratch, home, work)
                (directory / "transcripts" / transcript.name).write_text(text, encoding="utf-8")

    env = dict(os.environ)
    for key in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL"):
        env.pop(key, None)
    env["HOME"] = str(home)
    env["PATH"] = f"{work / 'fakes'}{os.pathsep}{env.get('PATH', '')}"
    env["STAGED_PACE"] = str(pace)
    env["STAGED_FAILURE"] = "coverage repo-b" if checks_found else ""
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    cmd = [engine_bin, "run", "change.yml", "--config", "config.json", "--quiet"]
    cmd += ["-e", f"checks_found={str(checks_found).lower()}"]
    cmd += ["--live-state", str(live_state), "--out", str(state_path), "--events", str(events_path)]

    waiting = dict(LANES_MOMENTS) if moments else {}
    with open(scratch / "output.txt", "wb") as output:
        proc = subprocess.Popen(
            cmd,
            cwd=work,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=output,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + LANES_TIMEOUT_S
            while proc.poll() is None:
                if time.monotonic() > deadline:
                    raise RuntimeError("the run did not end in time")
                time.sleep(POLL_INTERVAL_S)
                if not waiting or not live_state.exists():
                    continue
                with open(live_state, encoding="utf-8") as snapshot:
                    taken_at = os.fstat(snapshot.fileno()).st_mtime
                    text = snapshot.read()
                state = json.loads(text)
                name = next(iter(waiting))
                if not waiting[name](state):
                    continue
                event_lines = _lines_up_to(events_path.read_text(encoding="utf-8"), "ts", taken_at)
                if _events_agree(state, event_lines):
                    del waiting[name]
                    write_moment(name, "state.live.json", text, event_lines, taken_at)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
                proc.wait(timeout=10)
    if proc.returncode != 0:
        said = (scratch / "output.txt").read_text(encoding="utf-8", errors="replace")
        raise RuntimeError(f"the run failed (exit {proc.returncode}): {said[-2000:]}")
    if waiting:
        raise RuntimeError(f"never caught: {', '.join(waiting)}")
    text = state_path.read_text(encoding="utf-8")
    if moments:
        events = events_path.read_text(encoding="utf-8").splitlines(keepends=True)
        write_moment("ended", "state.json", text, events, state_path.stat().st_mtime)
    else:
        out_dir.mkdir(parents=True)
        (out_dir / "state.live.json").write_text(scrub(text, scratch, home, work), encoding="utf-8")


def record_lanes_design_fixture(cof_bin: str, electricity_bin: str | None) -> int:
    """Records `design/fixtures/lanes/`: ten history runs, then one run on each engine with its
    frozen moments. The document, its parts, `config.json`, `replies.yaml` and `fakes/` are
    committed inputs this only reads. Everything is recorded into a scratch directory, and the
    committed runs are replaced only once every run has finished and passed the leak check."""
    if electricity_bin is None:
        print("record_fixtures.py: 'electricity' not found on PATH", file=sys.stderr)
        return 1
    with tempfile.TemporaryDirectory(prefix="osi-record-lanes-") as scratch:
        runs, out = Path(scratch) / "runs", Path(scratch) / "out"
        print("recording design/fixtures/lanes: ten history runs ...", file=sys.stderr)
        # The history runs are only pauses, so they go side by side.
        with ThreadPoolExecutor(max_workers=len(LANES_HISTORY)) as pool:
            history = [
                pool.submit(
                    _record_lanes_run,
                    cof_bin,
                    runs / f"h{n}",
                    out / "hist" / f"run-h{n}",
                    pace=pace,
                    checks_found=checks_found,
                    moments=False,
                )
                for n, (pace, checks_found) in enumerate(LANES_HISTORY, start=1)
            ]
            for run in history:
                run.result()
        for engine, engine_bin in (("cof", cof_bin), ("electricity", electricity_bin)):
            print(f"recording design/fixtures/lanes: {engine} ...", file=sys.stderr)
            _record_lanes_run(engine_bin, runs / engine, out / engine, pace=1.0, checks_found=True, moments=True)
        own_names = (getpass.getuser(), socket.gethostname().split(".")[0])
        if _report_leaked_paths(out, names=own_names):
            return 1
        for name in ("hist", "cof", "electricity"):
            shutil.rmtree(LANES_FIXTURE_DIR / name, ignore_errors=True)
            shutil.copytree(out / name, LANES_FIXTURE_DIR / name)
    return check_no_leaked_paths()


def main() -> int:
    if "--check-no-leaked-paths" in sys.argv:
        return check_no_leaked_paths()

    cof_bin = shutil.which("cof")
    if cof_bin is None:
        print("record_fixtures.py: 'cof' not found on PATH", file=sys.stderr)
        return 1

    # `--design-long`: re-record `design/fixtures/long/` only (issue
    # #862's own long-run demo for `signal--long--*`/`signal--ended--
    # 187x61`), leaving every `tests/fixtures/` case this script
    # otherwise records untouched.
    if "--design-long" in sys.argv:
        record_design_long_fixture(cof_bin)
        return 0

    # `--streaming-design-fixture`: re-records only `design/fixtures/
    # streaming/` (issue #864) -- a design artifact, never part of the
    # default `tests/fixtures/` sweep below, since its own timing is
    # real wall-clock (the staged `fakes/pi`'s own `time.sleep`s) and
    # re-recording it changes what the committed `tape--streaming--*`
    # frames were drawn from.
    if "--streaming-design-fixture" in sys.argv:
        return record_streaming_design_fixture(cof_bin)

    # `--lanes-design-fixture`: re-records only `design/fixtures/lanes/`
    # (issue #941), about seven and a half minutes for its twelve runs.
    if "--lanes-design-fixture" in sys.argv:
        return record_lanes_design_fixture(cof_bin, shutil.which("electricity"))

    # `--agent-live-only`: re-record just AGENT_LIVE_CASES (issue
    # #637), leaving every other committed fixture untouched -- the
    # fake CLIs' own real `sleep`s make these cases the slowest ones
    # to re-record by a wide margin.
    if "--agent-live-only" in sys.argv:
        for case in AGENT_LIVE_CASES:
            record_one(case, cof_bin, engine="cof")
        return check_no_leaked_paths()

    # `--case NAME`: re-record one named `CASES` entry only, leaving
    # every other committed fixture untouched -- the same reasoning
    # as `--parity-only`'s own, for a single case rather than a whole
    # list.
    for i, arg in enumerate(sys.argv):
        if arg == "--case" and i + 1 < len(sys.argv):
            wanted = sys.argv[i + 1]
            matches = [c for c in CASES if c.name == wanted]
            if not matches:
                print(f"record_fixtures.py: no case named {wanted!r}", file=sys.stderr)
                return 1
            for case in matches:
                record_one(case, cof_bin, engine="cof")
            return check_no_leaked_paths()

    # `--parity-only`: re-record just PARITY_CASES (issue #431's
    # parity milestone), leaving every other committed fixture
    # untouched -- each snapshot's own `t` is real elapsed time, never
    # reproducible, so re-running the full CASES list rewrites every
    # fixture's content with new timing noise even when nothing about
    # the case itself changed.
    if "--parity-only" not in sys.argv:
        for case in CASES:
            record_one(case, cof_bin, engine="cof")

    # PARITY_CASES always record against `cof`; the `electricity` half
    # (issue #431's parity milestone) only runs when a build is actually on
    # PATH -- `electricity-cli --features test-tools` isn't part of
    # an ordinary PATH, and this script's own recordings are a by-hand
    # tool (its own module docstring), not something CI re-runs.
    electricity_bin = shutil.which("electricity")
    for case in PARITY_CASES:
        record_one(case, cof_bin, engine="cof", out_name=f"{case.name}_cof")
        if electricity_bin is not None:
            record_one(case, electricity_bin, engine="electricity", out_name=f"{case.name}_electricity")
        else:
            print(
                f"record_fixtures.py: 'electricity' not found on PATH; "
                f"skipping the electricity half of {case.name}",
                file=sys.stderr,
            )

    # COST_FIXTURE_CASES (issue #632, now read by issue #695's Store
    # too): same both-engines pairing as PARITY_CASES, for
    # `store_fixtures.rs` rather than `engine_parity.rs` -- skipped
    # under `--parity-only` too, same as `CASES` above: that flag's
    # own promise is every other committed fixture untouched.
    if "--parity-only" not in sys.argv:
        for case in COST_FIXTURE_CASES:
            record_one(case, cof_bin, engine="cof", out_name=f"{case.name}_cof")
            if electricity_bin is not None:
                record_one(case, electricity_bin, engine="electricity", out_name=f"{case.name}_electricity")
            else:
                print(
                    f"record_fixtures.py: 'electricity' not found on PATH; "
                    f"skipping the electricity half of {case.name}",
                    file=sys.stderr,
                )

    # GAP_SHAPES_CASES (issue #857): same both-engines pairing as
    # COST_FIXTURE_CASES, for a dedicated fixture test rather than
    # `store_fixtures.rs`/`engine_parity.rs`.
    if "--parity-only" not in sys.argv:
        for case in GAP_SHAPES_CASES:
            record_one(case, cof_bin, engine="cof", out_name=f"{case.name}_cof")
            if electricity_bin is not None:
                record_one(case, electricity_bin, engine="electricity", out_name=f"{case.name}_electricity")
            else:
                print(
                    f"record_fixtures.py: 'electricity' not found on PATH; "
                    f"skipping the electricity half of {case.name}",
                    file=sys.stderr,
                )

    # AGENT_LIVE_CASES (issue #637): `cof` only, same reasoning as
    # `PARITY_CASES`' own electricity half -- electricity refuses the
    # `agent` provider outright, so there is no electricity half to
    # attempt at all.
    if "--parity-only" not in sys.argv:
        for case in AGENT_LIVE_CASES:
            record_one(case, cof_bin, engine="cof")

    # PROMPT_LIVE_STREAM_CASES (issue #675): same both-engines pairing
    # as COST_FIXTURE_CASES, each run against its own fresh mock (a
    # single-connection server, never reused across the two engines).
    if "--parity-only" not in sys.argv:
        for case in PROMPT_LIVE_STREAM_CASES:
            cof_port = spawn_slow_ollama_mock()
            case.extra_runtime = {"adapters": {"ollama": {"base_url": f"http://127.0.0.1:{cof_port}"}}}
            record_one(case, cof_bin, engine="cof", out_name=f"{case.name}_cof")
            if electricity_bin is not None:
                electricity_port = spawn_slow_ollama_mock()
                case.extra_runtime = {
                    "adapters": {"ollama": {"base_url": f"http://127.0.0.1:{electricity_port}"}}
                }
                record_one(
                    case, electricity_bin, engine="electricity", out_name=f"{case.name}_electricity"
                )
            else:
                print(
                    f"record_fixtures.py: 'electricity' not found on PATH; "
                    f"skipping the electricity half of {case.name}",
                    file=sys.stderr,
                )

    return check_no_leaked_paths()


if __name__ == "__main__":
    raise SystemExit(main())
