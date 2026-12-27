#!/usr/bin/env python3
"""Records the runs that studio-core's tests play.

    python studio/scripts/record-runs.py path/to/electricity [name]...

Runs the document of each folder in studio/crates/studio-core/tests/runs that has a replies.yaml,
with the scripted adapter and a home folder of its own, and puts its events and its result there.
"""

import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

RUNS = Path(__file__).parents[1] / "crates/studio-core/tests/runs"
# More than any system gives to a process: the recording must never seem to go on.
NO_PROCESS = 2_000_000_000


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
        command = [electricity, "run", document.name, "--config", "config.json"]
        command += ["--quiet", "--out", "state.json", "--events", "events.jsonl"]
        run = subprocess.Popen(
            command,
            cwd=here,
            env={"HOME": str(here / "home"), "PATH": os.environ["PATH"]},
            stdin=subprocess.DEVNULL,
        )
        if folder.name == "stopped":
            time.sleep(1)
            run.send_signal(signal.SIGINT)
        run.wait(timeout=60)
        state = json.loads((here / "state.json").read_text())
        # Settings of this computer, with its paths.
        state["runtime"].pop("effective_settings", None)
        events = [
            json.loads(line)
            for line in (here / "events.jsonl").read_text().splitlines()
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
            assert (
                "/Users/" not in text and "/home/" not in text and "/tmp" not in text
            ), name
            (folder / name).write_text(text)
    print(folder.name, events[-1])


def main() -> None:
    electricity, *names = sys.argv[1:]
    for folder in sorted(RUNS.iterdir()):
        if (folder / "replies.yaml").exists() and (not names or folder.name in names):
            record(Path(electricity).resolve(), folder)


main()
