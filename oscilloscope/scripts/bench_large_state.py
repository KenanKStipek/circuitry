#!/usr/bin/env python3
"""Benchmarks osi watching a run with a large state (issue #865).

Three subcommands, none of which needs a model or the network:

``generate OUT``
    Writes a synthetic run directory with the shape of a real ``cof``
    run: a chain loop whose iterations ``use`` a child orchestration,
    a tree loop inside each child, shell tools with long ``stdout`` and
    ``stdin`` values, and prompts with their ``prompt_sent`` and
    replies. ``OUT`` gets ``state.json`` (the final state),
    ``events.jsonl`` and the two orchestration files. The default is a
    final state of about 30 MB, about 750 nodes and about 1,750 event
    lines.

``replay SRC DST``
    Replays a finished run directory into ``DST`` at its own recorded
    pace: event lines are appended as their timestamps come due, and
    ``state.live.json`` is rewritten (by rename, as ``cof`` does) once a
    second with the nodes that exist by then, in-flight nodes without
    their results. The final state lands before the ``run_end`` line.
    Every timestamp is moved to the replay's own clock, and
    ``run_start`` names this process's pid, so osi sees a live run.

``bench`` (the default)
    Generates a run in a temporary directory, replays it, and watches
    the replay with ``osi watch`` on a 187x61 pty with a temporary
    ``HOME``, ``OSI_HISTORY_DIR`` and ``OSI_RUNS_DIR`` and
    ``OSI_PROCESS_SCAN=0``. Samples osi's CPU share and resident memory
    with ``ps`` every few seconds while the run is live, for a while
    after it ended, and then for a fresh osi opened on the finished
    run. Prints a table and a summary line per phase.

Example::

    cargo build --release -p oscilloscope
    python3 scripts/bench_large_state.py bench --osi target/release/osi
"""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import os
import random
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_OSI = SCRIPT_DIR.parent / "target" / "release" / "osi"
BASE_TIME = datetime(2026, 1, 1, 12, 0, 0, tzinfo=timezone.utc)
COLS, ROWS = 187, 61
TREE_CONCURRENCY = 4

# ---------------------------------------------------------------- generate

WORDS = [
    *("alpha", "beta", "gamma", "delta", "record", "batch", "shard", "index", "cache", "token"),
    *("parse", "render", "fetch", "merge", "split", "retry", "commit", "checksum", "offset"),
    *("window", "buffer", "segment", "cursor", "schema", "column", "payload", "header"),
    *("footer", "manifest", "region", "replica", "lease", "quorum", "ledger", "digest"),
    *("summary", "verdict", "finding", "section"),
]


class TextPool:
    """Deterministic, varied text: log lines for tools, prose for prompts."""

    def __init__(self, rng: random.Random) -> None:
        self.rng = rng
        self.log_lines = [self._log_line(i) for i in range(4000)]
        self.prose_lines = [self._prose_line() for _ in range(4000)]

    def _log_line(self, i: int) -> str:
        r = self.rng
        words = " ".join(r.choice(WORDS) for _ in range(r.randint(3, 9)))
        return (
            f"2026-01-01T12:{i % 60:02d}:{r.randint(0, 59):02d}Z "
            f"{r.choice(['INFO', 'INFO', 'INFO', 'DEBUG', 'WARN'])} "
            f"{r.choice(WORDS)}.{r.choice(WORDS)}: {words} "
            f"id={r.randint(1000, 999999)} sha={r.getrandbits(64):016x}"
        )

    def _prose_line(self) -> str:
        r = self.rng
        sentence = " ".join(r.choice(WORDS) for _ in range(r.randint(8, 20)))
        return sentence[0].upper() + sentence[1:] + "."

    def text(self, nbytes: int, prose: bool = False) -> str:
        lines = self.prose_lines if prose else self.log_lines
        out: list[str] = []
        size = 0
        while size < nbytes:
            line = self.rng.choice(lines)
            out.append(line)
            size += len(line) + 1
        return "\n".join(out) + "\n"


@dataclass
class Node:
    path: str
    kind: str  # "prime", "tool", "prompt", "use", "loop"
    start: float
    end: float = 0.0
    payload: dict = field(default_factory=dict)


def _ts(offset: float) -> str:
    return (BASE_TIME + timedelta(seconds=offset)).isoformat()


def _event_ts(offset: float) -> str:
    t = BASE_TIME + timedelta(seconds=offset)
    return t.strftime("%Y-%m-%dT%H:%M:%S.") + f"{t.microsecond // 1000:03d}Z"


def _tool_state(node: Node) -> dict:
    p = node.payload
    args = [p["arg"]]
    return {
        "value": p["stdout"],
        "meta": {
            "created_at": _ts(node.start),
            "completed_at": _ts(node.end),
            "provider": "shell",
            "error": None,
            "stdout": p["stdout"],
            "stderr": "",
            "exit_code": 0,
            "waiting_for": None,
            "params_rendered": {
                "command": "cat",
                "args": args,
                "stdin": p["stdin"],
                "allowed_commands": ["cat"],
            },
            "binary": "/bin/cat",
            "raw": {"args": args, "cwd": None, "binary": "/bin/cat"},
        },
    }


def _prompt_state(node: Node) -> dict:
    p = node.payload
    sent, received = p["tokens_sent"], p["tokens_received"]
    return {
        "value": p["reply"],
        "meta": {
            "created_at": _ts(node.start),
            "completed_at": _ts(node.end),
            "adapter": "scripted",
            "model": "scripted-model",
            "model_reason": "default",
            "prompt_type": "text",
            "prompt_sent": p["prompt"],
            "prompt_sent_sha256": hashlib.sha256(p["prompt"].encode()).hexdigest(),
            "prompt_chars": len(p["prompt"]),
            "tokens_sent": sent,
            "tokens_received": received,
            "tokens_sent_total": sent,
            "tokens_received_total": received,
            "error": None,
            "dry_run": False,
            "fallback_attempts": [
                {
                    "adapter": "scripted",
                    "model": "scripted-model",
                    "status": "succeeded",
                    "error": None,
                    "tokens_sent": sent,
                    "tokens_received": received,
                }
            ],
            "fallback_recovered": False,
            "waiting_for": None,
        },
    }


def _loop_meta(node: Node, each_in: str, each_as: str, n: int) -> dict:
    return {
        "created_at": _ts(node.start),
        "completed_at": _ts(node.end),
        "error": None,
        "min_iterations": 0,
        "labels": None,
        "mode": "each",
        "each_in_path": each_in,
        "each_as": each_as,
        "progress": {"done": n, "total": n, "elapsed_s": node.end - node.start, "eta_s": 0.0},
        "completed_passes": list(range(n)),
    }


def _loop_value(n: int, effects: list[tuple[str, str]]) -> dict:
    executed = [{"type": t, "name": name} for t, name in effects]
    return {
        "iterations": n,
        "termination": {"reason": "collection_exhausted"},
        "effects_by_iteration": [{"executed_effects": executed, "count": len(executed)} for _ in range(n)],
    }


STAGE_DOC = """\
interface:
  inputs:
    stage: {type: string}
    checks: {type: array}
effects:
  - type: tool
    name: fetch
    provider: shell
    params: {command: cat, args: ["{{input.stage}}.log"], allowed_commands: [cat]}
  - type: prompt
    name: read
    template: "Read the log of {{input.stage}}."
  - type: loop
    name: checks
    flow: tree
    max_concurrency: 4
    each: {in: "input.checks", as: "check"}
    body:
      - type: tool
        name: probe
        provider: shell
        params: {command: cat, args: ["{{check}}"], allowed_commands: [cat]}
      - type: prompt
        name: judge
        template: "Judge {{check}}."
  - type: prompt
    name: report
    template: "Report on {{input.stage}}."
"""

MAIN_DOC = """\
interface:
  inputs:
    stages: {type: array}
    checks: {type: array}
effects:
  - type: tool
    name: prepare
    provider: shell
    params: {command: cat, args: ["inventory"], allowed_commands: [cat]}
  - type: loop
    name: stages
    each: {in: "input.stages", as: "stage"}
    body:
      - type: use
        name: stage
        path: stage.yml
        inputs: {stage: "{{stage}}", checks: "{{input.checks}}"}
  - type: prompt
    name: wrapup
    template: "Sum up every stage."
"""

# Base sizes in bytes, scaled together to reach the requested state size.
BASE_SIZES = {
    "prepare_stdout": 40_000,
    "fetch_stdout": 60_000,
    "probe_stdout": 14_000,
    "probe_stdin": 6_000,
    "read_prompt": 30_000,
    "read_reply": 4_000,
    "judge_prompt": 9_000,
    "judge_reply": 1_500,
    "report_prompt": 20_000,
    "report_reply": 6_000,
    "wrapup_prompt": 30_000,
    "wrapup_reply": 8_000,
}


class Generator:
    def __init__(self, stages: int, checks: int, scale: float, seed: int) -> None:
        self.rng = random.Random(seed)
        self.texts = TextPool(self.rng)
        self.stages = stages
        self.checks = checks
        self.scale = scale
        self.nodes: list[Node] = []
        self.events: list[tuple[float, dict]] = []

    def size(self, key: str) -> int:
        return max(16, int(BASE_SIZES[key] * self.scale))

    def dur(self, lo: float, hi: float) -> float:
        return self.rng.uniform(lo, hi)

    def tool(self, path: str, start: float, out_key: str, stdin_key: str | None, d: float) -> Node:
        node = Node(path, "tool", start, start + d)
        node.payload = {
            "arg": path.rsplit(".", 1)[-1],
            "stdout": self.texts.text(self.size(out_key)),
            "stdin": self.texts.text(self.size(stdin_key)) if stdin_key else "",
        }
        self.nodes.append(node)
        return node

    def prompt(self, path: str, start: float, key: str, d: float) -> Node:
        node = Node(path, "prompt", start, start + d)
        prompt = self.texts.text(self.size(f"{key}_prompt"), prose=True)
        reply = self.texts.text(self.size(f"{key}_reply"), prose=True)
        node.payload = {
            "prompt": prompt,
            "reply": reply,
            "tokens_sent": len(prompt) // 4,
            "tokens_received": len(reply) // 4,
        }
        self.nodes.append(node)
        return node

    def build(self) -> float:
        """Lays out every node's start and end, in abstract seconds."""
        prime = Node("prime", "prime", 0.0)
        self.nodes.append(prime)
        t = self.tool("prime.prepare", 0.01, "prepare_stdout", None, self.dur(1.0, 2.0)).end
        stages = Node("prime.stages", "loop", t)
        self.nodes.append(stages)
        for s in range(self.stages):
            base = f"prime.stages.iter_{s}.stage"
            use = Node(base, "use", t)
            self.nodes.append(use)
            t = self.tool(f"{base}.fetch", t + 0.01, "fetch_stdout", None, self.dur(0.5, 1.5)).end
            t = self.prompt(f"{base}.read", t + 0.01, "read", self.dur(1.5, 3.0)).end
            loop = Node(f"{base}.checks", "loop", t)
            self.nodes.append(loop)
            self.events.append((t, {"ev": "dispatch", "path": loop.path, "branches": self.checks, "concurrency": TREE_CONCURRENCY}))
            slots = [t] * TREE_CONCURRENCY
            for c in range(self.checks):
                slot = min(range(TREE_CONCURRENCY), key=lambda i: slots[i])
                at = slots[slot] + 0.01
                probe = self.tool(f"{base}.checks.iter_{c}.probe", at, "probe_stdout", "probe_stdin", self.dur(0.2, 1.0))
                judge = self.prompt(f"{base}.checks.iter_{c}.judge", probe.end + 0.01, "judge", self.dur(0.3, 1.2))
                slots[slot] = judge.end
            loop.end = max(slots) + 0.01
            t = self.prompt(f"{base}.report", loop.end + 0.01, "report", self.dur(1.0, 2.5)).end
            use.end = t + 0.01
            t = use.end
        stages.end = t + 0.01
        t = self.prompt("prime.wrapup", stages.end + 0.01, "wrapup", self.dur(2.0, 4.0)).end
        prime.end = t + 0.01
        return prime.end

    def rescale_times(self, factor: float) -> None:
        for node in self.nodes:
            node.start *= factor
            node.end *= factor
        self.events = [(t * factor, ev) for t, ev in self.events]

    def state(self) -> dict:
        by_path = {node.path: node for node in self.nodes}
        root: dict = {}

        def place(path: str, value: dict) -> None:
            parts = path.split(".")
            cur = root
            for part in parts[:-1]:
                cur = cur.setdefault(part, {})
            existing = cur.get(parts[-1])
            if existing:
                value.update(existing)
            cur[parts[-1]] = value

        for node in sorted(self.nodes, key=lambda n: -n.path.count(".")):
            if node.kind == "tool":
                place(node.path, _tool_state(node))
            elif node.kind == "prompt":
                place(node.path, _prompt_state(node))
        for node in self.nodes:
            if node.kind == "use":
                stage = node.path.split(".")[2]
                place(
                    node.path,
                    {
                        "value": None,
                        "meta": {
                            "created_at": _ts(node.start),
                            "completed_at": _ts(node.end),
                            "orchestration": "stage.yml",
                            "inline": False,
                            "resolved_path": "stage.yml",
                            "validation_errors": None,
                            "error": None,
                            "child_errors": None,
                            "inputs": {"stage": stage, "checks": list(range(self.checks))},
                            "orchestration_sha256": hashlib.sha256(STAGE_DOC.encode()).hexdigest(),
                        },
                    },
                )
            elif node.kind == "loop" and node.path == "prime.stages":
                place(
                    node.path,
                    {
                        "value": _loop_value(self.stages, [("UseDefinition", "stage")]),
                        "meta": _loop_meta(node, "input.stages", "stage", self.stages),
                        "last": {"$ref": f"iter_{self.stages - 1}"},
                    },
                )
            elif node.kind == "loop":
                place(
                    node.path,
                    {
                        "value": _loop_value(self.checks, [("ToolDefinition", "probe"), ("PromptDefinition", "judge")]),
                        "meta": _loop_meta(node, "input.checks", "check", self.checks),
                        "last": {"$ref": f"iter_{self.checks - 1}"},
                    },
                )
        prime = by_path["prime"]
        place(
            "prime",
            {
                "value": True,
                "meta": {
                    "created_at": _ts(prime.start),
                    "completed_at": _ts(prime.end),
                    "adapter": "scripted",
                    "model": "scripted-model",
                    "tokens_sent": None,
                    "tokens_received": None,
                    "error": None,
                    "flow": "chain",
                    "dry_run": False,
                    "labels": None,
                },
            },
        )
        sent = sum(n.payload.get("tokens_sent", 0) for n in self.nodes)
        received = sum(n.payload.get("tokens_received", 0) for n in self.nodes)
        return {
            "input": {"stages": [f"s{i}" for i in range(self.stages)], "checks": list(range(self.checks))},
            "runtime": {
                "last_run": {
                    "run_id": "bench-865",
                    "orchestration_path": "do.yml",
                    "document_hash": hashlib.sha256(MAIN_DOC.encode()).hexdigest(),
                    "dry_run": False,
                    "validate_only": False,
                    "verbose": False,
                    "started_at": _ts(0.0),
                    "completed_at": _ts(prime.end),
                    "totals": {
                        "wall_time_s": prime.end,
                        "effects_run": len(self.nodes),
                        "tokens_sent": sent,
                        "tokens_received": received,
                        "cost_usd": None,
                    },
                },
                "effective_settings": {"model": "scripted-model", "adapter": "scripted", "out": "state.json"},
            },
            "_run_id": "bench-865",
            "_timestamp": BASE_TIME.strftime("%Y%m%d_%H%M%S"),
            "prime": root["prime"],
        }

    def event_lines(self, end: float) -> list[dict]:
        timed: list[tuple[float, int, dict]] = []
        order = 0
        for ident, node in enumerate(self.nodes):
            timed.append((node.start, order, {"ev": "start", "id": ident, "path": node.path}))
            order += 1
            end_ev: dict = {"ev": "end", "id": ident, "path": node.path, "ok": True, "ms": int((node.end - node.start) * 1000)}
            if node.kind == "prompt":
                end_ev["tokens_sent"] = node.payload["tokens_sent"]
                end_ev["tokens_received"] = node.payload["tokens_received"]
                # A streamed reply reports its progress every 0.3 s.
                chars = len(node.payload["reply"])
                steps = int((node.end - node.start) / 0.3)
                for k in range(1, steps + 1):
                    ms = k * 300
                    got = chars * k // (steps + 1)
                    timed.append(
                        (
                            node.start + ms / 1000,
                            order,
                            {
                                "ev": "progress",
                                "id": ident,
                                "path": node.path,
                                "ms": ms,
                                "tokens_received_estimate": got // 4,
                                "chars_received": got,
                                "tokens_sent": None,
                                "tokens_sent_estimate": node.payload["tokens_sent"],
                                "first_token_ms": 300,
                            },
                        )
                    )
                    order += 1
            timed.append((node.end, order, end_ev))
            order += 1
        for t, ev in self.events:
            timed.append((t, order, ev))
            order += 1
        timed.sort(key=lambda x: (x[0], x[1]))
        lines = [
            {
                "ts": _event_ts(0.0),
                "ev": "run_start",
                "run_id": "bench-865",
                "orchestration": "do.yml",
                "config": None,
                "engine": "cof 0.1.0",
                "pid": 0,
            }
        ]
        for t, _, ev in timed:
            lines.append({"ts": _event_ts(t), **ev})
        lines.append({"ts": _event_ts(end + 0.01), "ev": "run_end", "ok": True})
        return [{"v": 1, "seq": i, **line} for i, line in enumerate(lines)]


def generate(out: Path, state_mb: float, stages: int, checks: int, duration: float, seed: int) -> dict:
    """Writes the run directory; returns a summary of what it holds."""
    scale = 1.0
    for _ in range(3):
        gen = Generator(stages, checks, scale, seed)
        end = gen.build()
        state_text = json.dumps(gen.state())
        ratio = state_mb * 1_000_000 / len(state_text)
        if abs(ratio - 1.0) < 0.03:
            break
        scale *= ratio
    gen = Generator(stages, checks, scale, seed)
    end = gen.build()
    gen.rescale_times(duration / end)
    end = duration
    state_text = json.dumps(gen.state())
    events = gen.event_lines(end)
    out.mkdir(parents=True, exist_ok=True)
    (out / "do.yml").write_text(MAIN_DOC)
    (out / "stage.yml").write_text(STAGE_DOC)
    (out / "state.json").write_text(state_text)
    with open(out / "events.jsonl", "w") as f:
        f.writelines(json.dumps(line, separators=(",", ":")) + "\n" for line in events)
    return {"state_bytes": len(state_text), "nodes": len(gen.nodes), "event_lines": len(events), "duration_s": duration}


# ------------------------------------------------------------------ replay


def _parse_ts(s: str) -> datetime:
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


class LiveStateBuilder:
    """Builds the live state as of a moment from a finished run's final state."""

    STRIPPED_WHEN_RUNNING = (
        "stdout",
        "stderr",
        "exit_code",
        "tokens_sent",
        "tokens_received",
        "tokens_sent_total",
        "tokens_received_total",
        "fallback_attempts",
        "fallback_recovered",
        "progress",
        "completed_passes",
    )

    def __init__(self, final: dict, starts: dict[str, float], ends: dict[str, float], shift: timedelta) -> None:
        self.final = final
        self.starts = starts
        self.ends = ends
        self.shift = shift

    def _shift_meta(self, meta: dict, running: bool) -> dict:
        out = dict(meta)
        for key in ("created_at", "completed_at"):
            if isinstance(out.get(key), str):
                out[key] = (_parse_ts(out[key]) + self.shift).isoformat()
        if running:
            out["completed_at"] = None
            for key in self.STRIPPED_WHEN_RUNNING:
                if key in out:
                    out[key] = None
        return out

    def _node(self, d: dict, path: str, now: float) -> dict | None:
        is_node = path in self.starts
        if is_node and self.starts[path] > now:
            return None
        running = is_node and self.ends.get(path, float("inf")) > now
        out: dict = {}
        any_child = False
        for key, value in d.items():
            if key == "meta" and isinstance(value, dict):
                out["meta"] = self._shift_meta(value, running)
            elif key == "value":
                out["value"] = None if running else value
            elif key == "last":
                if not running:
                    out["last"] = value
            elif isinstance(value, dict):
                child = self._node(value, f"{path}.{key}", now)
                if child is not None:
                    out[key] = child
                    any_child = True
            else:
                out[key] = value
        if not is_node and not any_child:
            return None
        return out

    def at(self, now: float) -> tuple[dict, int]:
        state = {k: v for k, v in self.final.items() if k != "prime"}
        runtime = json.loads(json.dumps(state.get("runtime", {})))
        last_run = runtime.get("last_run", {})
        for key in ("started_at", "completed_at"):
            if isinstance(last_run.get(key), str):
                last_run[key] = (_parse_ts(last_run[key]) + self.shift).isoformat()
        if now < max(self.ends.values(), default=0.0):
            last_run["completed_at"] = None
            last_run.pop("totals", None)
        state["runtime"] = runtime
        prime = self._node(self.final["prime"], "prime", now)
        if prime is not None:
            state["prime"] = prime
        seen = sum(1 for t in self.starts.values() if t <= now)
        return state, seen


def _write_atomic(path: Path, text: str) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(text)
    os.replace(tmp, path)


@dataclass
class ReplayProgress:
    nodes_seen: int = 0
    nodes_total: int = 0
    ended: bool = False


def replay(src: Path, dst: Path, speed: float = 1.0, progress: ReplayProgress | None = None) -> None:
    progress = progress or ReplayProgress()
    final = json.loads((src / "state.json").read_text())
    events = [json.loads(line) for line in (src / "events.jsonl").read_text().splitlines() if line.strip()]
    t0 = _parse_ts(events[0]["ts"])
    starts: dict[str, float] = {}
    ends: dict[str, float] = {}
    for ev in events:
        at = (_parse_ts(ev["ts"]) - t0).total_seconds()
        if ev.get("ev") == "start":
            starts[ev["path"]] = at
        elif ev.get("ev") == "end":
            ends[ev["path"]] = at
    progress.nodes_total = len(starts)
    dst.mkdir(parents=True, exist_ok=True)
    for name in ("do.yml", "stage.yml"):
        if (src / name).exists():
            shutil.copy(src / name, dst / name)
    wall0 = time.monotonic()
    now0 = datetime.now(timezone.utc)
    shift = now0 - t0
    builder = LiveStateBuilder(final, starts, ends, shift)
    next_state_write = 0.0
    with open(dst / "events.jsonl", "a") as events_out:
        for ev in events:
            at = (_parse_ts(ev["ts"]) - t0).total_seconds() / speed
            is_end = ev.get("ev") == "run_end"
            while True:
                elapsed = time.monotonic() - wall0
                if elapsed >= next_state_write and not is_end:
                    state, seen = builder.at(elapsed * speed)
                    _write_atomic(dst / "state.live.json", json.dumps(state))
                    progress.nodes_seen = seen
                    next_state_write += 1.0
                    continue
                if elapsed >= at:
                    break
                time.sleep(min(at - elapsed, max(0.0, next_state_write - elapsed), 0.25))
            line = dict(ev)
            line["ts"] = (_parse_ts(ev["ts"]) + shift).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"
            if line.get("ev") == "run_start":
                line["pid"] = os.getpid()
            if is_end:
                state, seen = builder.at(float("inf"))
                _write_atomic(dst / "state.live.json", json.dumps(state))
                progress.nodes_seen = seen
            events_out.write(json.dumps(line, separators=(",", ":")) + "\n")
            events_out.flush()
    progress.ended = True


# ------------------------------------------------------------------- bench


def _sample(pid: int) -> tuple[float, int] | None:
    """Returns (cumulative CPU seconds, RSS in KiB) for *pid*."""
    out = subprocess.run(["ps", "-o", "time=,rss=", "-p", str(pid)], capture_output=True, text=True, check=False)
    fields = out.stdout.split()
    if out.returncode != 0 or len(fields) != 2:
        return None
    cpu = 0.0
    for part in fields[0].split(":"):
        cpu = cpu * 60 + float(part)
    return cpu, int(fields[1])


class OsiOnPty:
    def __init__(self, osi: Path, target: Path, home: Path, extra_env: dict[str, str] | None = None) -> None:
        self.master, self.slave = os.openpty()
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(home),
            "TERM": "xterm-256color",
            "OSI_HISTORY_DIR": str(home / "history"),
            "OSI_RUNS_DIR": str(home / "runs"),
            "OSI_PROCESS_SCAN": "0",
            **(extra_env or {}),
        }
        self.proc = subprocess.Popen(
            [str(osi), "watch", str(target)],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            env=env,
            start_new_session=True,
        )
        self.bytes_drawn = 0
        self._reader = threading.Thread(target=self._drain, daemon=True)
        self._reader.start()

    def _drain(self) -> None:
        while True:
            try:
                chunk = os.read(self.master, 65536)
            except OSError:
                return
            if not chunk:
                return
            self.bytes_drawn += len(chunk)

    def stop(self) -> None:
        try:
            os.write(self.master, b"q")
            self.proc.wait(timeout=3)
        except (OSError, subprocess.TimeoutExpired):
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        os.close(self.slave)
        os.close(self.master)


@dataclass
class Row:
    t: float
    phase: str
    nodes: str
    cpu_pct: float
    rss_mb: float
    multiple: float
    drawn_kb: float


def _watch(osi: OsiOnPty, phase: str, until, every: float, state_bytes: int, nodes, rows: list[Row], t0: float) -> None:
    last = _sample(osi.proc.pid)
    last_t = time.monotonic()
    last_drawn = osi.bytes_drawn
    while not until():
        time.sleep(every)
        cur = _sample(osi.proc.pid)
        now = time.monotonic()
        if cur is None or last is None:
            print(f"osi exited during the {phase} phase", file=sys.stderr)
            return
        cpu_pct = 100.0 * (cur[0] - last[0]) / (now - last_t)
        rss_mb = cur[1] / 1024
        drawn = osi.bytes_drawn
        rows.append(Row(now - t0, phase, nodes(), cpu_pct, rss_mb, cur[1] * 1024 / state_bytes, (drawn - last_drawn) / 1024))
        print(f"{rows[-1].t:7.1f}  {phase:<8} {rows[-1].nodes:>9}  {cpu_pct:6.1f}%  {rss_mb:8.1f} MB  {rows[-1].multiple:5.2f}x  {rows[-1].drawn_kb:8.1f} KB", flush=True)
        last, last_t, last_drawn = cur, now, drawn


def _summary(phase: str, rows: list[Row], state_bytes: int) -> str:
    sel = [r for r in rows if r.phase == phase]
    if not sel:
        return f"{phase}: no samples"
    avg = sum(r.cpu_pct for r in sel) / len(sel)
    peak_cpu = max(r.cpu_pct for r in sel)
    peak_rss = max(r.rss_mb for r in sel)
    return (
        f"{phase}: CPU avg {avg:.1f}% peak {peak_cpu:.1f}%, RSS peak {peak_rss:.0f} MB "
        f"({peak_rss * 1024 * 1024 / state_bytes:.1f}x the {state_bytes / 1e6:.1f} MB state), "
        f"last {sel[-1].rss_mb:.0f} MB"
    )


def bench(args: argparse.Namespace) -> int:
    osi = Path(args.osi).resolve()
    if not osi.exists():
        print(f"no osi at {osi}; build it with `cargo build --release -p oscilloscope`", file=sys.stderr)
        return 2
    work = Path(tempfile.mkdtemp(prefix="osi-bench-", dir=args.tmp))
    try:
        src = work / "generated"
        info = generate(src, args.state_mb, args.stages, args.checks, args.duration, args.seed)
        state_bytes = info["state_bytes"]
        print(
            f"generated: state {state_bytes / 1e6:.1f} MB, {info['nodes']} nodes, "
            f"{info['event_lines']} event lines, {info['duration_s']:.0f} s",
            flush=True,
        )
        print(f"{'t (s)':>7}  {'phase':<8} {'nodes':>9}  {'CPU':>7}  {'RSS':>11}  {'xstate':>6}  {'drawn':>11}")
        rows: list[Row] = []
        home = work / "home"
        home.mkdir()
        dst = work / "replay"
        dst.mkdir()
        progress = ReplayProgress()
        replayer = threading.Thread(target=replay, args=(src, dst, args.speed, progress), daemon=True)
        replayer.start()
        while not (dst / "state.live.json").exists():
            time.sleep(0.05)
        t0 = time.monotonic()
        watcher = OsiOnPty(osi, dst, home)
        try:
            nodes = lambda: f"{progress.nodes_seen}/{progress.nodes_total}"  # noqa: E731
            _watch(watcher, "live", lambda: progress.ended or not replayer.is_alive(), args.every, state_bytes, nodes, rows, t0)
            ended_at = time.monotonic()
            _watch(watcher, "ended", lambda: time.monotonic() - ended_at >= args.after_end, args.every, state_bytes, nodes, rows, t0)
        finally:
            watcher.stop()
        replayer.join()
        if args.finished_for > 0:
            home2 = work / "home2"
            home2.mkdir()
            started = time.monotonic()
            fresh = OsiOnPty(osi, dst, home2)
            try:
                _watch(fresh, "finished", lambda: time.monotonic() - started >= args.finished_for, args.every, state_bytes, lambda: "all", rows, t0)
            finally:
                fresh.stop()
        print()
        for phase in ("live", "ended", "finished"):
            print(_summary(phase, rows, state_bytes))
        live = [r for r in rows if r.phase in ("live", "ended")]
        if live:
            all_seen = [r for r in live if r.phase == "ended"]
            if all_seen:
                print(f"after every node was seen: RSS {min(r.rss_mb for r in all_seen):.0f}..{max(r.rss_mb for r in all_seen):.0f} MB")
        return 0
    finally:
        if args.keep:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="cmd")

    def size_args(p: argparse.ArgumentParser) -> None:
        p.add_argument("--state-mb", type=float, default=30.0, help="final state size in MB (default 30)")
        p.add_argument("--stages", type=int, default=25, help="chain-loop iterations, each a `use` child (default 25)")
        p.add_argument("--checks", type=int, default=12, help="tree-loop iterations per child (default 12)")
        p.add_argument("--duration", type=float, default=90.0, help="the run's length in seconds (default 90)")
        p.add_argument("--seed", type=int, default=865)

    g = sub.add_parser("generate", help="write a synthetic finished run directory")
    g.add_argument("out", type=Path)
    size_args(g)
    r = sub.add_parser("replay", help="replay a finished run directory into another one")
    r.add_argument("src", type=Path)
    r.add_argument("dst", type=Path)
    r.add_argument("--speed", type=float, default=1.0)
    b = sub.add_parser("bench", help="generate, replay and measure osi watching it (the default)")
    size_args(b)
    b.add_argument("--osi", default=str(DEFAULT_OSI), help="the osi binary (default: target/release/osi)")
    b.add_argument("--speed", type=float, default=1.0)
    b.add_argument("--every", type=float, default=3.0, help="seconds between samples (default 3)")
    b.add_argument("--after-end", type=float, default=15.0, help="seconds to keep watching once the run ended (default 15)")
    b.add_argument("--finished-for", type=float, default=15.0, help="seconds a fresh osi watches the finished run (default 15; 0 skips it)")
    b.add_argument("--tmp", default=None, help="where the temporary run directories go")
    b.add_argument("--keep", action="store_true", help="keep the temporary directory")

    args = parser.parse_args(argv or ["bench"])
    if args.cmd == "generate":
        info = generate(args.out, args.state_mb, args.stages, args.checks, args.duration, args.seed)
        print(json.dumps(info))
        return 0
    if args.cmd == "replay":
        replay(args.src, args.dst, args.speed)
        return 0
    return bench(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
