"""``--from``, ``--set`` and ``--until``, the same on both engines (#1106).

A small Ollama answers by the text of the prompt alone. Each document of
``tests/core/run_from_cases.py`` runs once; then both engines start from every
step in its state, go on after a value that was set there, and end after it, and
resume what they left then. Compared are the steps of the state at the end, what
``runtime.last_run`` says about it, the warnings, and the events.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.config import resolve_config
from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.saved_state import dumps_saved_state

from . import harness
from .normalize import normalize

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "core"))
from run_from_cases import DOCUMENTS, STOPS, Replies, steps

RUNS = {**DOCUMENTS, **{name: document for name, (document, _, _) in STOPS.items()}}


class _Ollama(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        self._answer(200, {"models": [{"name": "m"}]})

    def do_POST(self) -> None:
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        try:
            text = Replies().generate(prompt=asked["prompt"]).text
        except RuntimeError as e:
            self._answer(400, {"error": str(e)})
            return
        counts = {"prompt_eval_count": 10, "eval_count": 1}
        self._answer(200, {"response": text, "done": True, **counts})

    def _answer(self, status: int, body: dict[str, Any]) -> None:
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_: Any) -> None:
        pass


@pytest.fixture(scope="module")
def ollama() -> Iterator[str]:
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Ollama)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_port}"
    server.shutdown()
    server.server_close()


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


class Engines:
    def __init__(self, folder: Path, binary: Path, url: str, document: str) -> None:
        self.folder = folder
        self.binary = binary
        (folder / "home").mkdir()
        adapter = {"base_url": url, "stream": False}
        config = {
            "default_adapter": "ollama",
            "default_model": "m",
            "runtime": {"adapters": {"ollama": adapter}},
        }
        (folder / "config.json").write_text(json.dumps(config), encoding="utf-8")
        (folder / "doc.yml").write_text(document, encoding="utf-8")

    def cof(self, state: Any, **how: Any) -> Any:
        events = self.folder / "cof.jsonl"
        result = run(
            RunRequest(
                orchestration_path=self.folder / "doc.yml",
                config=resolve_config(explicit_path=self.folder / "config.json"),
                initial_state=json.loads(json.dumps(state)),
                state_path=None,
                out_path=None,
                dry_run=False,
                validate_only=False,
                events_path=events,
                **how,
            )
        )
        saved = json.loads(dumps_saved_state(result.state, pretty=False))
        return self._told(saved, result.error, result.warnings, events)

    def electricity(self, state: Any, *options: str) -> Any:
        events, out = self.folder / "electricity.jsonl", self.folder / "out.json"
        (self.folder / "state.json").write_text(json.dumps(state), encoding="utf-8")
        environment = {
            name: value
            for name, value in os.environ.items()
            if name not in harness.CREDENTIAL_ENV_VARS and not name.startswith("CIRCUITRY_")
        }
        result = subprocess.run(
            [
                str(self.binary), "run", "doc.yml", "--config", "config.json", "--out", "out.json",
                "--events", events.name, "--state", "state.json", *options,
            ],
            cwd=self.folder,
            env={**environment, "HOME": str(self.folder / "home")},
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        told = json.loads(result.stdout)
        saved = json.loads(out.read_text(encoding="utf-8"))
        return self._told(saved, told["error"], told["warnings"], events)

    @staticmethod
    def _told(state: Any, error: Any, warnings: list[str], events: Path) -> Any:
        last_run = state["runtime"]["last_run"]
        written = events.read_text(encoding="utf-8") if events.exists() else ""
        events.unlink(missing_ok=True)
        lines = [json.loads(line) for line in written.splitlines()]
        kept = ("ev", "path", "error", "tokens_sent", "effects", "ms", "from")
        lines = [
            {k: v for k, v in line.items() if k in kept and (k != "ms" or line["ev"] == "reused")}
            for line in lines
        ]
        return {
            "prime": normalize(state.get("prime")),
            "last_run": {k: last_run.get(k) for k in ("from", "reused", "stopped_after")},
            "spent": {k: v for k, v in last_run["totals"].items() if k != "wall_time_s"},
            "error": error,
            "warnings": warnings,
            # The branches of a tree end in any order.
            "events": sorted(json.dumps(line, sort_keys=True) for line in lines),
            "state": state,
        }


def _differences(cof: Any, electricity: Any, path: str = "") -> Iterator[str]:
    if isinstance(cof, dict) and isinstance(electricity, dict):
        for key in sorted({*cof, *electricity} - ({"state"} if not path else set())):
            yield from _differences(cof.get(key, "-"), electricity.get(key, "-"), f"{path}.{key}")
    elif cof != electricity:
        yield f"{path[1:]}: cof {json.dumps(cof)}, electricity {json.dumps(electricity)}"


@pytest.mark.parametrize("name", RUNS)
def test_a_run_from_and_up_to_any_step(
    tmp_path: Path, electricity_binary: Path, ollama: str, name: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, RUNS[name])
    inputs = {"input": {"files": ["p", "q"]}}
    begun = engines.cof(inputs)
    assert begun["error"] is None, begun["error"]
    first = begun["state"]
    problems = []
    for path in steps(first["prime"]):
        for what, cof, electricity in (
            ("from", {"from_path": path}, ["--from", path]),
            ("set", {"set_values": ((path, "mine"),)}, ["--set", f"{path}.value=mine"]),
            (
                "from and until",
                {"from_path": path, "until_path": path},
                ["--from", path, "--until", path],
            ),
        ):
            found = _differences(engines.cof(first, **cof), engines.electricity(first, *electricity))
            problems += [f"{what} {path}: {found}" for found in found]
        stopped = engines.cof(inputs, until_path=path)
        found = _differences(stopped, engines.electricity(inputs, "--until", path))
        problems += [f"until {path}: {found}" for found in found]
        if stopped["error"] is None:
            found = _differences(
                engines.cof(stopped["state"], resume=True),
                engines.electricity(stopped["state"], "--resume", "x"),
            )
            problems += [f"until {path}, then --resume: {found}" for found in found]
    assert not problems, f"{len(problems)} differences\n" + "\n".join(problems[:6])
