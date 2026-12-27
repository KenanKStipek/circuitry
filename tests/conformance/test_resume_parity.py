"""What a resumed run keeps and what it runs, the same on both engines (#1116).

Every document runs up to a step that fails (``stop``, whose input isn't JSON),
then goes on from the saved state with an input that is. Each engine resumes
the state of the other one too. Compared are the steps that ran, from the
event log, and the whole state at the end.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from . import harness
from .normalize import normalize

ENGINES = ("cof", "electricity")

STEP = "{{name: {name}, type: tool, provider: json, params: {{mode: parse, input: '\"{name}\"'}}}}"
STOP = "{name: stop, type: tool, provider: json, params: {mode: parse, input: '{{input.go}}'}}"


def _step(name: str) -> str:
    return STEP.format(name=name)


#: document (its effects), then what runs when it goes on.
DOCUMENTS: dict[str, tuple[str, list[str]]] = {
    "unnamed-if-is-kept": (
        f"""
  - {_step("a")}
  - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("b")}]}}
  - {_step("c")}
  - {STOP}
  - {_step("d")}
""",
        ["prime.stop", "prime.d"],
    ),
    "unnamed-if-without-a-branch-is-kept": (
        f"""
  - {{type: if, if: {{mode: cel, expr: "false"}}, then: [{_step("b")}]}}
  - {_step("c")}
  - {STOP}
""",
        ["prime.stop"],
    ),
    "goes-on-inside-an-unnamed-if": (
        f"""
  - type: if
    if: {{mode: cel, expr: "false"}}
    then: [{_step("a")}]
    else:
      - {_step("b")}
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("c")}]}}
      - {STOP}
      - {_step("d")}
""",
        ["prime.stop", "prime.d"],
    ),
    "unnamed-loops-are-kept": (
        f"""
  - {{type: loop, each: {{in: input.items, as: item}}, body: [{_step("a")}]}}
  - {{type: loop, each: {{in: input.items, as: item}}, flow: tree, body: [{_step("b")}]}}
  - {{type: loop, while: {{mode: cel, expr: "false"}}, max_iterations: 3, body: [{_step("c")}]}}
  - {STOP}
""",
        ["prime.stop"],
    ),
    "an-unfinished-unnamed-loop-starts-again": (
        f"""
  - {_step("a")}
  - {{type: loop, each: {{in: input.items, as: item}}, body: [{_step("b")}, {STOP}]}}
""",
        ["prime.b", "prime.stop", "prime.b", "prime.stop"],
    ),
    "in-a-pass-of-a-named-loop": (
        f"""
  - name: rounds
    type: loop
    each: {{in: input.items, as: item}}
    body:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("a")}]}}
      - {_step("b")}
      - {STOP}
""",
        [
            "prime.rounds",
            "prime.rounds.iter_0.stop",
            "prime.rounds.iter_1.a",
            "prime.rounds.iter_1.b",
            "prime.rounds.iter_1.stop",
        ],
    ),
    "in-a-named-if": (
        f"""
  - name: choice
    type: if
    if: {{mode: cel, expr: "true"}}
    then:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("a")}]}}
      - {STOP}
""",
        ["prime.choice", "prime.choice.stop"],
    ),
    "branches-of-a-tree": (
        f"""
  - name: both
    type: dynamic
    flow: tree
    max_concurrency: 1
    effects:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("a")}]}}
      - type: if
        if: {{mode: cel, expr: "true"}}
        then:
          - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("b")}]}}
          - {STOP}
""",
        ["prime.both", "prime.both.b", "prime.both.stop"],
    ),
    "finally-leaves-no-record": (
        f"""
  - name: work
    type: dynamic
    effects: [{STOP}]
    finally:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("clean")}]}}
""",
        ["prime.work", "prime.work.stop", "prime.work.clean"],
    ),
}


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


def _run(
    engine: str, binary: Path, case: Path, out: str, *args: str
) -> tuple[int, dict[str, Any], list[str]]:
    """The exit code, the state, and the paths that started, in order."""
    command = (
        [sys.executable, "-m", "circuitry.cli.app", "run"]
        if engine == "cof"
        else [str(binary), "run"]
    )
    environment = {
        name: value
        for name, value in os.environ.items()
        if name not in harness.CREDENTIAL_ENV_VARS and not name.startswith("CIRCUITRY_")
    }
    result = subprocess.run(
        [
            *command, "doc.yml", "--config", "config.json",
            "--out", out, "--events", f"{out}.events", *args,
        ],
        cwd=case,
        env={**environment, "HOME": str(case / "home")},
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert (case / out).exists(), (engine, result.stdout, result.stderr)
    events = [json.loads(line) for line in (case / f"{out}.events").read_text().splitlines()]
    return (
        result.returncode,
        json.loads((case / out).read_text(encoding="utf-8")),
        [event["path"] for event in events if event["ev"] == "start"],
    )


def _case(tmp_path: Path, effects: str) -> Path:
    (tmp_path / "home").mkdir()
    (tmp_path / "config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "doc.yml").write_text(f"effects:{effects}", encoding="utf-8")
    return tmp_path


@pytest.mark.parametrize("name", DOCUMENTS)
def test_both_engines_keep_and_run_the_same(
    tmp_path: Path, electricity_binary: Path, name: str
) -> None:
    effects, expected = DOCUMENTS[name]
    case = _case(tmp_path, effects)
    inputs = ("-e", "items=[1, 2]")
    finals: list[Any] = []
    for writer in ENGINES:
        code, first, _ = _run(
            writer, electricity_binary, case, f"{writer}.json", *inputs, "-e", "go=not JSON"
        )
        assert code == 1, first["prime"]["meta"]
        for reader in ENGINES:
            code, state, started = _run(
                reader, electricity_binary, case, f"{writer}-{reader}.json",
                "--state", f"{writer}.json", "--resume", "last", *inputs, "-e", "go=1",
            )  # fmt: skip
            assert (code, started) == (0, ["prime", *expected]), (writer, reader)
            finals.append(normalize(state["prime"]))
    assert all(final == finals[0] for final in finals)
