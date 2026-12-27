"""A program that prints without end is stopped at the step's limit, and the
engine's own memory stays flat while it prints (issue #1093): the peak of each
engine's process, as the system measured it, for the default limit of 10 MB.

Not a `tests/conformance/cases/` case: the state holds the first 10 MB.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from . import harness

if sys.platform == "win32":
    pytest.skip("needs os.wait4", allow_module_level=True)

#: Generous: neither engine needs half of it, and a program that prints for as
#: long as the step may run needs gigabytes.
_MOST_BYTES = 500 * 1024 * 1024

_PRINTER = """#!/usr/bin/env python3
import sys
while True:
    sys.stdout.write("0123456789abcde\\n" * 65536)
"""

_DOCUMENT = """name: endless
effects:
  - type: tool
    name: endless
    provider: shell
    on_error: continue
    timeout_ms: 10000
    params: {command: printer, allowed_commands: [printer]}
"""


@pytest.mark.parametrize("engine", ["python", "electricity"])
def test_a_program_that_prints_without_end_leaves_memory_flat(engine: str, tmp_path: Path) -> None:
    if engine == "python":
        command = [sys.executable, "-m", "circuitry.cli.app"]
    else:
        binary, error = harness.resolve_electricity_binary()
        if binary is None:
            pytest.fail(error) if error else pytest.skip("no electricity binary")
        command = [str(binary)]
    case = tmp_path / "case"
    (case / "fakes").mkdir(parents=True)
    printer = case / "fakes" / "printer"
    printer.write_text(_PRINTER, encoding="utf-8")
    printer.chmod(0o755)
    (case / "orchestration.yml").write_text(_DOCUMENT, encoding="utf-8")
    home = tmp_path / "home"
    home.mkdir()
    out = tmp_path / "out.json"

    process = subprocess.Popen(
        [*command, "run", "orchestration.yml", "--out", str(out)],
        cwd=case,
        env=harness._sandboxed_env(case, home),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    _, status, usage = os.wait4(process.pid, 0)
    process.returncode = os.waitstatus_to_exitcode(status)

    assert process.returncode == 0
    node = json.loads(out.read_text(encoding="utf-8"))["prime"]["endless"]
    assert "has more than 10 MB, the limit for one step, and it was stopped" in node["meta"]["error"]
    assert node["value"] is None
    limit = 10 * 1024 * 1024
    assert len(node["meta"]["stdout"]) == limit + len("\n[cut here: more than 10 MB came]")
    # Kilobytes on Linux, bytes on macOS.
    peak = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
    assert peak < _MOST_BYTES, f"{engine} needed {peak / 1024 / 1024:.0f} MB"
