#!/usr/bin/env python3
"""Records the runs that studio-core's tests play.

    python studio/scripts/record-runs.py path/to/electricity [name]...

Runs the document of each folder in studio/crates/studio-core/tests/runs and more-runs that has a
replies.yaml, with the scripted adapter and a home folder of its own, and puts its events and its
result there. What the run asks a person is answered from answers.yaml.

A folder in studio/crates/studio-core/tests/from-a-step has a start.json instead: the recorded run
and the step that this one starts from, with a value, or as a try with another prompt and model, and
what the models say. A program and a server here stand in for `claude` and Ollama, and take the time
that it says.
"""

import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import yaml

TESTS = Path(__file__).parents[1] / "crates/studio-core/tests"
RUNS = TESTS / "runs"
MORE_RUNS = TESTS / "more-runs"
FROM_A_STEP = TESTS / "from-a-step"
# More than any system gives to a process: the recording must never seem to go on.
NO_PROCESS = 2_000_000_000


def write_down(here: Path, folder: Path) -> None:
    """Puts the events and the result in *here* into *folder*, without anything of this computer."""
    state = json.loads((here / "state.json").read_text())
    # Settings of this computer, with its paths.
    state["runtime"].pop("effective_settings", None)
    events = [
        json.loads(line) for line in (here / "events.jsonl").read_text().splitlines()
    ]
    events[0]["pid"] = NO_PROCESS
    texts = {
        "state.json": json.dumps(state, indent=1, ensure_ascii=False) + "\n",
        "events.jsonl": "".join(
            json.dumps(event, ensure_ascii=False) + "\n" for event in events
        ),
    }
    for name, written in texts.items():
        # Both ways that macOS names the same folder.
        text = written.replace(f"{here.resolve()}/", "").replace(f"{here}/", "")
        assert "/Users/" not in text and "/home/" not in text and "/tmp" not in text, (
            name
        )
        (folder / name).write_text(text)
    print(folder.name, events[-1])


def start(electricity: Path, here: Path, *arguments: str) -> subprocess.Popen:
    command = [electricity, "run", *arguments, "--config", "config.json"]
    command += ["--quiet", "--out", "state.json", "--events", "events.jsonl"]
    return subprocess.Popen(
        command,
        cwd=here,
        env={"HOME": str(here / "home"), "PATH": os.environ["PATH"]},
        stdin=subprocess.DEVNULL,
    )


def record(electricity: Path, folder: Path) -> None:
    [document] = folder.glob("*.yml")
    with tempfile.TemporaryDirectory() as scratch:
        here = Path(scratch)
        for file in (document, folder / "replies.yaml"):
            (here / file.name).write_bytes(file.read_bytes())
        config = {
            "runtime": {"adapters": {"scripted": {"replies_file": "replies.yaml"}}}
        }
        (here / "config.json").write_text(json.dumps(config))
        run = start(electricity, here, document.name)
        if folder.name in ("stopped", "stopped-branches"):
            time.sleep(1)
            run.send_signal(signal.SIGINT)
        answers = folder / "answers.yaml"
        if answers.exists():
            answer(here, yaml.safe_load(answers.read_text()))
        run.wait(timeout=60)
        write_down(here, folder)


def answer(here: Path, answers: list[dict]) -> None:
    """Answers the questions of the run, each so many seconds after it was asked."""
    deadline = time.monotonic() + 60
    for given in answers:
        questions = here / "home/.local/state/circuitry/questions"
        while not (found := list(questions.glob("*/[0-9]*/question.json"))):
            assert time.monotonic() < deadline, f"nobody asks for {given}"
            time.sleep(0.01)
        time.sleep(given["after"])
        [question] = (file.parent for file in found)
        sent = {"v": 1, "answer": given["answer"], "from": given["from"]}
        sent["at"] = datetime.now(timezone.utc).isoformat()
        (question / "new").write_text(json.dumps(sent))
        (question / "new").rename(question / "answer.json")
        while question.exists():
            assert time.monotonic() < deadline, f"the run doesn't take {given}"
            assert not (question / "refused.json").exists(), f"refused: {given}"
            time.sleep(0.01)


def said(replies: list[dict], prompt: str, tell) -> dict:
    """The reply to *prompt*, told piece by piece in the time that it takes."""
    nth = next(nth for nth, reply in enumerate(replies) if reply["to"] in prompt)
    reply = replies.pop(nth)
    began = time.monotonic()

    def wait_until(after: float) -> None:
        time.sleep(max(0.0, began + after - time.monotonic()))

    wait_until(reply["first"])
    words = re.findall(r"\S+\s*", reply["text"])
    step = (reply["seconds"] - reply["first"]) / len(words)
    for at, word in enumerate(words):
        wait_until(reply["first"] + at * step)
        tell(word)
    wait_until(reply["seconds"])
    return reply


def play_claude(file: Path) -> None:
    """Is `claude -p --output-format stream-json`, for the engine that is recorded."""
    prompt = sys.stdin.read()
    replies = json.loads(file.read_text())

    def tell(word: str) -> None:
        delta = {"type": "text_delta", "text": word}
        event = {"type": "content_block_delta", "delta": delta}
        print(json.dumps({"type": "stream_event", "event": event}), flush=True)

    reply = said(replies, prompt, tell)
    file.write_text(json.dumps(replies))
    result = {
        "type": "result",
        "subtype": "success",
        "is_error": False,
        "result": reply["text"],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": reply["sent"], "output_tokens": reply["got"]},
        "total_cost_usd": reply["cost"],
    }
    print(json.dumps(result))


def ollama(replies: list[dict]) -> HTTPServer:
    """A server on this computer that answers as Ollama does."""

    class Answers(BaseHTTPRequestHandler):
        def log_message(self, *_: object) -> None:
            pass

        def line(self, line: dict) -> None:
            self.wfile.write(json.dumps(line).encode() + b"\n")

        def do_GET(self) -> None:
            self.send_response(200)
            self.end_headers()
            names = {reply["model"] for reply in replies}
            self.line({"models": [{"name": name} for name in names]})

        def do_POST(self) -> None:
            asked = self.rfile.read(int(self.headers["Content-Length"])).decode()
            self.send_response(200)
            self.end_headers()
            reply = said(
                replies,
                json.loads(asked)["prompt"],
                lambda word: self.line({"response": word, "done": False}),
            )
            counts = {"prompt_eval_count": reply["sent"], "eval_count": reply["got"]}
            self.line({"response": "", "done": True, "done_reason": "stop", **counts})

    server = HTTPServer(("127.0.0.1", 0), Answers)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def record_from_a_step(electricity: Path, folder: Path) -> None:
    about = json.loads((folder / "start.json").read_text())
    earlier = RUNS / about["run"]
    [document] = earlier.glob("*.yml")
    text = document.read_text()
    for old, new in about.get("changes", []):
        assert text.count(old) == 1, old
        text = text.replace(old, new)
    (folder / document.name).write_text(text)
    with tempfile.TemporaryDirectory() as scratch:
        here = Path(scratch)
        (here / document.name).write_text(text)
        (here / "earlier.json").write_bytes((earlier / "state.json").read_bytes())
        (here / "value.txt").write_text(about.get("value", "") + "\n")
        (here / "replies.json").write_text(json.dumps(about["replies"]))
        claude = here / "claude"
        claude.write_text(
            f"#!/bin/sh\nexec '{sys.executable}' '{Path(__file__).resolve()}' "
            f"--claude '{here / 'replies.json'}'\n"
        )
        claude.chmod(0o700)
        server = ollama(about["replies"])
        adapters = {
            "claude_code": {"binary": str(claude)},
            "ollama": {"base_url": f"http://127.0.0.1:{server.server_port}"},
        }
        config = {
            "default_adapter": "claude_code",
            "default_model": "sonnet",
            "runtime": {"adapters": adapters},
        }
        (here / "config.json").write_text(json.dumps(config))
        arguments = [document.name, "--state", "earlier.json"]
        if "value" in about:
            arguments += ["--set", f"{about['step']}.value=@value.txt"]
            arguments += ["--label", about["label"]]
        else:
            arguments += ["--from", about["step"], "--until", about["step"]]
            # Its text isn't the one that ran.
            arguments += ["--force"]
        code = start(electricity, here, *arguments).wait(timeout=300)
        server.shutdown()
        assert code == 0, f"electricity ended with {code}"
        write_down(here, folder)


def main() -> None:
    if sys.argv[1] == "--claude":
        play_claude(Path(sys.argv[2]))
        return
    electricity, *names = sys.argv[1:]
    program = Path(electricity).resolve()
    for folder in sorted([*RUNS.iterdir(), *MORE_RUNS.iterdir(), *FROM_A_STEP.iterdir()]):
        if names and folder.name not in names:
            continue
        if (folder / "start.json").exists():
            record_from_a_step(program, folder)
        elif (folder / "replies.yaml").exists():
            record(program, folder)


main()
