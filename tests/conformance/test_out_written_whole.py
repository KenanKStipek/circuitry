"""``--out`` is the old file or the new one, whatever happens while it is written (#1239)."""

from __future__ import annotations

import errno
import json
import os
import signal
import struct
import subprocess
import sys
import time
from collections.abc import Sequence
from pathlib import Path

import pytest

from . import harness

ENGINES = ("cof", "electricity")
#: Writing it takes some milliseconds.
BIG = "x" * 12_000_000
OLD = '{"of": "an earlier run"}\n'
DOCUMENT = "effects:\n  - {type: yield, name: done, template: done}\n"
PATIENCE_S = 60.0


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


@pytest.fixture
def folder(tmp_path: Path) -> Path:
    (tmp_path / "home").mkdir()
    (tmp_path / "runs").mkdir()
    (tmp_path / "config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "doc.yml").write_text(DOCUMENT, encoding="utf-8")
    (tmp_path / "state.json").write_text(json.dumps({"input": {"big": BIG}}), encoding="utf-8")
    (tmp_path / "runs" / "out.json").write_text(OLD, encoding="utf-8")
    return tmp_path


def start(
    engine: str,
    binary: Path,
    folder: Path,
    *,
    under: Sequence[str] = (),
    into: Sequence[str] = ("--out", "runs/out.json"),
) -> subprocess.Popen[str]:
    program = [str(binary)] if engine == "electricity" else [sys.executable, "-m", "circuitry.cli.app"]
    kept = {
        name: value
        for name, value in os.environ.items()
        if name not in harness.CREDENTIAL_ENV_VARS and not name.startswith("CIRCUITRY_")
    }
    options = ["--config", "config.json", "--state", "state.json", *into]
    return subprocess.Popen(
        [*under, *program, "run", "doc.yml", *options],
        cwd=folder,
        env={**kept, "HOME": str(folder / "home")},
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def killed_while_it_writes(run: subprocess.Popen[str], out: Path) -> bool:
    """Ends *run* as soon as something happens in the folder of *out*. Whether that was
    in time: its other file is still there."""
    deadline = time.monotonic() + PATIENCE_S
    try:
        while os.listdir(out.parent) == [out.name] and out.stat().st_size == len(OLD):
            if run.poll() is not None:
                return False
            assert time.monotonic() < deadline, f"nothing was written within {PATIENCE_S} s"
    finally:
        run.send_signal(signal.SIGKILL)
        run.communicate(timeout=PATIENCE_S)
    return os.listdir(out.parent) != [out.name]


@pytest.mark.parametrize("engine", ENGINES)
def test_a_run_that_is_killed_while_it_writes_leaves_the_old_file_or_the_new_one(
    folder: Path, electricity_binary: Path, engine: str
) -> None:
    out = folder / "runs" / "out.json"
    for _ in range(10):
        in_time = killed_while_it_writes(start(engine, electricity_binary, folder), out)
        text = out.read_text(encoding="utf-8")
        if text != OLD:
            assert text.endswith("}\n"), f"it is cut off after {len(text)} characters"
            assert json.loads(text)["input"]["big"] == BIG
        if in_time:
            return
        for file in out.parent.iterdir():
            file.unlink()
        out.write_text(OLD, encoding="utf-8")
    pytest.fail("no run was killed before its file had its name")


#: What it starts can't write a file of more than about a million bytes, and gets an error if it tries.
SMALL_FILES_ONLY = ("sh", "-c", 'trap "" XFSZ; ulimit -f 1000; exec "$@"', "sh")


@pytest.mark.parametrize("engine", ENGINES)
def test_without_room_for_the_new_file_the_old_one_stays_and_the_error_names_it(
    folder: Path, electricity_binary: Path, engine: str
) -> None:
    run = start(engine, electricity_binary, folder, under=SMALL_FILES_ONLY)
    _, stderr = run.communicate(timeout=PATIENCE_S)
    out = folder / "runs" / "out.json"
    assert (run.returncode, out.read_text(encoding="utf-8")) == (1, OLD), stderr
    assert os.listdir(out.parent) == [out.name]
    assert "could not write --out runs/out.json: File too large" in stderr
    assert "Traceback" not in stderr


@pytest.mark.parametrize("engine", ENGINES)
def test_a_link_and_the_permissions_behind_it_stay(
    folder: Path, electricity_binary: Path, engine: str
) -> None:
    out, kept = folder / "runs" / "out.json", folder / "kept.json"
    out.rename(kept)
    out.symlink_to("../kept.json")
    kept.chmod(0o640)
    run = start(engine, electricity_binary, folder)
    _, stderr = run.communicate(timeout=PATIENCE_S)
    assert run.returncode == 0, stderr
    assert out.is_symlink()
    assert json.loads(kept.read_text(encoding="utf-8"))["input"]["big"] == BIG
    assert kept.stat().st_mode & 0o7777 == 0o640


@pytest.mark.parametrize("engine", ENGINES)
def test_the_state_and_the_events_can_go_into_a_pipe(
    folder: Path, electricity_binary: Path, engine: str
) -> None:
    (folder / "state.json").write_text('{"input": {"big": "x"}}', encoding="utf-8")
    first = {}
    for option in ("--out", "--events"):
        run = start(engine, electricity_binary, folder, into=(option, "/dev/stdout"))
        stdout, stderr = run.communicate(timeout=PATIENCE_S)
        assert run.returncode == 0, stderr
        first[option] = json.loads(stdout.splitlines()[0])
    assert first["--out"]["prime"]["done"]["value"] == "done"
    assert first["--events"]["ev"] == "run_start"


def _access_list(user: int) -> bytes:
    """What the kernel keeps for ``u::rw-,u:<user>:rw-,g::---,m::rw-,o::---``."""
    nobody = 0xFFFFFFFF
    entries = [(0x01, 6, nobody), (0x02, 6, user), (0x04, 0, nobody), (0x10, 6, nobody), (0x20, 0, nobody)]
    return struct.pack("<I", 2) + b"".join(struct.pack("<HHI", *entry) for entry in entries)


def _give(file: Path, attribute: str) -> None:
    if sys.platform != "linux":
        pytest.skip("only Linux keeps these lists")
    try:
        os.setxattr(file, attribute, _access_list(os.getuid()))
    except OSError as exc:
        # On GitHub's Linux it has to run, or nobody would see that it never does.
        if exc.errno != errno.ENOTSUP or os.environ.get("CI"):
            raise
        pytest.skip("this file system has no access control lists")


def _attributes(file: Path) -> dict[str, bytes]:
    assert sys.platform == "linux"
    return {name: os.getxattr(file, name) for name in os.listxattr(file) if "posix_acl" in name}


@pytest.mark.parametrize("given", ["to the file", "by the folder"])
@pytest.mark.parametrize("engine", ENGINES)
def test_who_gets_at_a_file_stays_with_access_control_lists(
    folder: Path, electricity_binary: Path, engine: str, given: str
) -> None:
    """The group's part of the permissions is what somebody in the list can have at most:
    on a new file without it, they would be the group's."""
    out = folder / "runs" / "out.json"
    out.chmod(0o640 if given == "by the folder" else 0o600)
    if given == "by the folder":
        _give(out.parent, "system.posix_acl_default")
    else:
        _give(out, "system.posix_acl_access")
    before = (_attributes(out), out.stat().st_mode)
    run = start(engine, electricity_binary, folder)
    _, stderr = run.communicate(timeout=PATIENCE_S)
    assert run.returncode == 0, stderr
    assert json.loads(out.read_text(encoding="utf-8"))["input"]["big"] == BIG
    assert (_attributes(out), out.stat().st_mode) == before
    assert os.listdir(out.parent) == [out.name]
