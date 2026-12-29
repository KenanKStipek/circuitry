"""Where a `gpg` step's passphrase is while `gpg` runs, and after it, on `cof`
and electricity (#1063): in a file that only its user can open, never in an
argument or an environment variable, and gone however the step ends.

`gpg` is a stand-in that writes down what it was given and then does what
`GPG_DOES` says. Each test runs its documents at the same time, since some wait
for a timeout.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import conformance.harness as harness
import pytest
from _signal_test_support import _pid_alive, _sandboxed_env, _wait_for_paths

PASSPHRASE = "PLACEHOLDER-ONE"
MODES: dict[str, dict[str, Any]] = {
    "encrypt": {"recipient": "somebody"},
    "decrypt": {},
    "sign": {},
    "verify": {"signature": "a signature"},
}
ENDINGS = ("success", "failure", "timeout", "cancelled", "not_started", "second_signal")
#: A run with a limit has a cancellation token of its own (#1170).
LIMITED = ("--max-time", "1h")
#: The stand-in starts well within it, also on a busy computer.
TIMEOUT_MS = 8000
PATIENCE_SECONDS = 60

GPG = f"""#!{sys.executable} -IS
import json, os, stat, sys, time

args = sys.argv[1:]
name = args[args.index("--passphrase-file") + 1] if "--passphrase-file" in args else None
seen = {{"args": args, "env": dict(os.environ), "pid": os.getpid(), "parent": os.getppid()}}
if name is not None:
    with open(name, "rb") as file:
        content = file.read()
    seen["file"] = {{
        "name": name,
        "mode": stat.S_IMODE(os.stat(name).st_mode),
        "folder_mode": stat.S_IMODE(os.stat(os.path.dirname(name)).st_mode),
        "content": content.hex(),
    }}
    sys.stderr.buffer.write(b"read " + content + b" from " + os.fsencode(name))
    sys.stderr.flush()
with open("seen.part", "w") as file:
    json.dump(seen, file)
os.rename("seen.part", "seen.json")
if os.environ["GPG_DOES"] == "hang":
    time.sleep(120)
sys.exit(2 if os.environ["GPG_DOES"] == "fail" else 0)
"""


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


@pytest.fixture(params=("cof", "electricity"))
def engine(request: pytest.FixtureRequest) -> list[str]:
    if request.param == "cof":
        return [sys.executable, "-m", "circuitry.cli.app"]
    return [str(request.getfixturevalue("electricity_binary"))]


@dataclass
class Run:
    folder: Path
    process: subprocess.Popen[str]

    def seen(self) -> dict[str, Any]:
        seen: dict[str, Any] = json.loads((self.folder / "seen.json").read_text())
        return seen

    def left_in_temp(self) -> list[Path]:
        return sorted((self.folder / "temp").rglob("*"))

    def end(self) -> str:
        """Everything that the run has printed and recorded, once it is over."""
        printed = "".join(self.process.communicate(timeout=PATIENCE_SECONDS))
        records = (self.folder / name for name in ("out.json", "events.jsonl"))
        return printed + "".join(r.read_text() for r in records if r.exists())


def _start(
    engine: list[str],
    folder: Path,
    params: dict[str, Any],
    *,
    does: str = "succeed",
    timeout_ms: int = PATIENCE_SECONDS * 1000,
    in_finally: bool = False,
    at_once: int = 1,
    script: str = GPG,
    options: tuple[str, ...] = (),
) -> Run:
    (folder / "bin").mkdir(parents=True)
    (folder / "temp").mkdir()
    gpg = folder / "bin" / "gpg"
    gpg.write_text(script, encoding="utf-8")
    gpg.chmod(0o755)
    step = {
        "type": "tool", "name": "step", "provider": "gpg",
        "timeout_ms": timeout_ms, "params": {"input": "x", **params},
    }
    if at_once > 1:
        branches = [{**step, "name": f"step_{n}"} for n in range(at_once)]
        step = {"type": "dynamic", "name": "steps", "flow": "tree", "effects": branches}
    first = {"type": "tool", "name": "first", "provider": "uuid", "params": {}}
    document = {"effects": [first], "finally": [step]} if in_finally else {"effects": [step]}
    # JSON is YAML too, and keeps every character of a passphrase.
    text = json.dumps(document, ensure_ascii=False)
    (folder / "orchestration.yml").write_text(text, encoding="utf-8")
    env = _sandboxed_env(folder)
    env["PATH"] = f"{folder / 'bin'}{os.pathsep}{env['PATH']}"
    env["TMPDIR"] = str(folder / "temp")
    env["GPG_DOES"] = does
    process = subprocess.Popen(
        [
            *engine, "run", "orchestration.yml",
            "--out", "out.json", "--events", "events.jsonl", *options,
        ],
        cwd=folder, env=env, text=True,
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    return Run(folder, process)


def _stop(runs: dict[str, Run]) -> None:
    for run in runs.values():
        run.process.kill()
        run.process.wait()


@pytest.mark.parametrize(
    ("ending", "options"),
    [
        *(pytest.param(ending, (), id=ending) for ending in ENDINGS),
        pytest.param("second_signal", LIMITED, id="second_signal-limited"),
    ],
)
def test_nobody_else_can_read_the_passphrase_and_nothing_of_it_is_left(
    tmp_path: Path, engine: list[str], ending: str, options: tuple[str, ...]
) -> None:
    does = {"success": "succeed", "not_started": "succeed", "failure": "fail"}.get(ending, "hang")
    runs = {
        mode: _start(
            engine,
            tmp_path / mode,
            {"mode": mode, "passphrase": PASSPHRASE, **params},
            does=does,
            timeout_ms=TIMEOUT_MS if ending == "timeout" else PATIENCE_SECONDS * 1000,
            in_finally=ending == "second_signal",
            # Found on PATH, but the system can't start it.
            script="#!/no/such/program\n" if ending == "not_started" else GPG,
            options=options,
        )
        for mode, params in MODES.items()
    }
    try:
        if ending in ("cancelled", "second_signal"):
            _wait_for_paths([run.folder / "seen.json" for run in runs.values()], timeout=60)
            for run in runs.values():
                run.process.send_signal(signal.SIGINT)
        if ending == "second_signal":
            # Two at the same moment could become one, and the first is to
            # leave a step of a `finally:` alone.
            time.sleep(1)
            for run in runs.values():
                assert run.process.poll() is None
                assert Path(run.seen()["file"]["name"]).exists()
                run.process.send_signal(signal.SIGTERM)
        recorded = {mode: run.end() for mode, run in runs.items()}
    finally:
        _stop(runs)

    for mode, run in runs.items():
        codes = {"success": 0, "cancelled": 130, "second_signal": 143}
        # `verify` answers `false` where `gpg` fails.
        expected = 0 if (mode, ending) == ("verify", "failure") else codes.get(ending, 1)
        assert run.process.returncode == expected, mode
        assert PASSPHRASE not in recorded[mode], mode
        assert "/passphrase" not in recorded[mode], mode
        for path in run.left_in_temp():
            # `verify` has a folder with the signature too, which only the
            # second signal leaves.
            assert (mode, ending) == ("verify", "second_signal"), path
            assert path.is_dir() or PASSPHRASE not in path.read_text(), path
        if ending == "not_started":
            assert not (run.folder / "seen.json").exists()
            continue
        seen = run.seen()
        assert seen["parent"] == run.process.pid, mode  # No shell or helper in between.
        assert PASSPHRASE not in json.dumps([seen["args"], seen["env"]]), mode
        assert seen["file"]["mode"] == 0o600, mode
        assert seen["file"]["folder_mode"] == 0o700, mode
        assert bytes.fromhex(seen["file"]["content"]) == PASSPHRASE.encode(), mode
        assert not Path(seen["file"]["name"]).parent.exists(), mode
        assert not _pid_alive(seen["pid"]), mode


@pytest.mark.parametrize("options", [(), LIMITED], ids=["", "limited"])
@pytest.mark.parametrize("ending", ("cancelled", "second_signal"))
def test_steps_that_run_at_the_same_time_leave_nothing_either(
    tmp_path: Path, engine: list[str], ending: str, options: tuple[str, ...]
) -> None:
    """In a parallel group `cof` makes the files on other threads than the one that gets the signal."""
    of_its_own = GPG.replace('"seen.part"', 'f"{os.getpid()}.part"').replace(
        '"seen.json"', 'f"seen-{os.getpid()}.json"'
    )
    run = _start(
        engine,
        tmp_path / "run",
        {"mode": "decrypt", "passphrase": PASSPHRASE},
        does="hang",
        in_finally=ending == "second_signal",
        at_once=3,
        script=of_its_own,
        options=options,
    )
    try:
        until = time.monotonic() + PATIENCE_SECONDS
        while len(found := sorted(run.folder.glob("seen-*.json"))) < 3:
            assert time.monotonic() < until, f"only {len(found)} of 3 steps have started"
            assert run.process.poll() is None, "the run has ended before its steps started"
            time.sleep(0.02)
        seen = [json.loads(path.read_text()) for path in found]
        run.process.send_signal(signal.SIGINT)
        if ending == "second_signal":
            time.sleep(1)
            assert run.process.poll() is None
            assert all(Path(each["file"]["name"]).exists() for each in seen)
            run.process.send_signal(signal.SIGTERM)
        recorded = run.end()
    finally:
        _stop({"run": run})
    assert run.process.returncode == (143 if ending == "second_signal" else 130)
    assert len({each["file"]["name"] for each in seen}) == 3
    assert run.left_in_temp() == []
    assert PASSPHRASE not in recorded
    assert not any(_pid_alive(each["pid"]) for each in seen)


def test_gpg_reads_every_byte_of_the_passphrase(tmp_path: Path, engine: list[str]) -> None:
    word = "PLACEHOLDER"
    passphrases = {
        "spaces": f"  {word}   ",
        "tabs": f"\t{word}\t",
        "carriage_return": f"{word}\r",
        "not_ascii": f"{word} é€\U0001f511 ",
        "very_long": word * 10_000,
    }
    runs = {
        name: _start(engine, tmp_path / name, {"mode": "decrypt", "passphrase": passphrase})
        for name, passphrase in passphrases.items()
    }
    try:
        recorded = {name: run.end() for name, run in runs.items()}
    finally:
        _stop(runs)
    for name, run in runs.items():
        assert run.process.returncode == 0, name
        # (Compared first: a failure shouldn't print a very long one.)
        is_whole = bytes.fromhex(run.seen()["file"]["content"]) == passphrases[name].encode()
        assert is_whole, name
        is_recorded = word in recorded[name]
        assert not is_recorded, name


def test_a_step_without_a_passphrase_makes_no_file(tmp_path: Path, engine: list[str]) -> None:
    run = _start(engine, tmp_path / "run", {"mode": "decrypt"})
    try:
        run.end()
    finally:
        _stop({"run": run})
    assert run.process.returncode == 0
    assert "--passphrase-file" not in run.seen()["args"]
    assert "--pinentry-mode" not in run.seen()["args"]
