"""The ``service`` tool plugin (#368): start, own and stop long-running
background processes.

Every test runs throwaway local HTTP servers (``python -m http.server``) on
free ports and a per-test state directory; a process a test starts on its
own (a "foreign" one the plugin must never touch) is killed by the test's
own teardown, and so is any process group a record still names. Every such
server also runs through ``_server_guard`` (#412), so none survives even if
this pytest process itself is killed before that teardown runs.
"""

from __future__ import annotations

import inspect
import json
import os
import shlex
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import textwrap
import threading
import time
import urllib.request
import uuid
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import pytest
from process_ownership_support import owned

from circuitry.cli.interrupts import SigTermInterrupt
from circuitry.core import cancellation
from circuitry.core.cancellation import RunCancelledBySignal, get_token
from circuitry.plugins import service as service_mod
from circuitry.plugins.capabilities import NETWORK, SHELL, capabilities_of
from circuitry.plugins.factory import build_plugin
from circuitry.plugins.service import ServicePlugin, boot_time, process_start_time

pytestmark = pytest.mark.skipif(os.name != "posix", reason="service is POSIX only")

HAS_LSOF = shutil.which("lsof") is not None

#: Every long-lived test server in this module runs through ``_GUARD_SCRIPT``,
#: whose watchdog -- forked before the guard execs into the real command, so
#: it shares the server's process group and pgid -- keeps this in its own
#: argv even once the guard process's own argv has become the real command's
#: and lost it (#412): a run that got killed mid-test can be found by it
#: afterwards without a system-wide `pgrep http.server` -- other runs on the
#: same machine start servers too. Sourced from the environment so an outer
#: acceptance run (see `test_a_killed_pytest_run_leaves_no_server_running`)
#: can pick a value it already knows, to search for.
_SERVER_MARKER = os.environ.get("CIRCUITRY_TEST_SERVER_MARKER", uuid.uuid4().hex)
#: The wrapper every long-lived test server in this module runs through, so
#: that a killed pytest process never leaves one running (#412).
_GUARD_SCRIPT = Path(__file__).with_name("_server_guard.py")


def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _guarded(
    command: list[str], *, max_lifetime: float = 300, started_here: bool = True
) -> list[str]:
    """*command*, run through ``_server_guard`` so it never outlives the
    process that started it (#412), and stays discoverable by marker."""
    return [
        sys.executable,
        str(_GUARD_SCRIPT),
        "--max-lifetime",
        str(max_lifetime),
        # When this process starts the server itself, a guard that finds
        # itself already reparented by the time it runs knows its starter is
        # gone (see `start_ppid_watchdog`).
        *(["--expected-parent", str(os.getpid())] if started_here else []),
        "--marker",
        _SERVER_MARKER,
        "--",
        *command,
    ]


def _http_server(port: int, *, started_here: bool = True) -> list[str]:
    return _guarded(
        [sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1"],
        started_here=started_here,
    )


def _group_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        # EPERM: nothing left in that group this process may signal. On macOS
        # that is a group of unreaped zombies only (see the service plugin's
        # own _group_exists); elsewhere the id now names another user's
        # group. Either way the group this test started is gone (#559).
        return False
    return True


def _pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        # EPERM: the id now belongs to another user's process. One this test
        # started is always signalable by it, so that one is gone (#559).
        return False
    return True


def _wait_until(predicate: Any, timeout: float = 30.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.05)
    return bool(predicate())


def _port_open(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.5):
            return True
    except OSError:
        return False


def _owned(pgid: int, *extra_tokens: str) -> bool:
    """Whether *pgid* still names a live group this module's own
    ``_SERVER_MARKER`` (or one of *extra_tokens*) can be found in (#561): a
    dead group's id, or one reused since, never does, so a teardown must
    not killpg it either."""
    return owned(pgid, (_SERVER_MARKER, *extra_tokens), by="pgid")


def _kill_owned_group(pgid: int, *extra_tokens: str) -> None:
    if _owned(pgid, *extra_tokens):
        try:
            os.killpg(pgid, signal.SIGKILL)
        except OSError:
            pass


@pytest.fixture
def state_dir(tmp_path: Path) -> Iterator[Path]:
    path = tmp_path / "state"
    yield path
    # Safety net: never leave a process group a record still names running.
    # `tmp_path` is a second token alongside `_SERVER_MARKER` (issue #561):
    # a test's own script runs from under it, so its argv carries it even
    # when the command predates the server guard (a group whose leader
    # already exited, a child a test starts without going through it).
    for record_path in path.glob("*.json"):
        try:
            pgid = int(json.loads(record_path.read_text())["pgid"])
        except (OSError, ValueError, KeyError, TypeError):
            continue
        _kill_owned_group(pgid, str(tmp_path))


@pytest.fixture
def plugin(state_dir: Path) -> ServicePlugin:
    return ServicePlugin(state_dir=str(state_dir))


@pytest.fixture
def foreign(tmp_path: Path) -> Iterator[list[subprocess.Popen[bytes]]]:
    """Processes the test starts itself — the plugin must never signal them."""
    procs: list[subprocess.Popen[bytes]] = []
    yield procs
    for proc in procs:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
        proc.wait(timeout=10)


def _start_foreign(
    procs: list[subprocess.Popen[bytes]], argv: list[str], cwd: Path
) -> subprocess.Popen[bytes]:
    cwd.mkdir(parents=True, exist_ok=True)
    proc = subprocess.Popen(
        argv,
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,  # its own group leader: a killpg would reach it
    )
    procs.append(proc)
    return proc


def _start(plugin: ServicePlugin, name: str, port: int, **extra: Any) -> Any:
    params = {
        "action": "start",
        "name": name,
        "command": _http_server(port),
        "ports": [port],
        "ready": f"http://127.0.0.1:{port}/",
        "ready_timeout_ms": 20000,
        **extra,
    }
    return plugin.execute(params=params)


def test_start_ready_status_stop_against_a_local_http_server(
    plugin: ServicePlugin, state_dir: Path, tmp_path: Path
) -> None:
    port = _free_port()
    log = tmp_path / "logs" / "web.log"

    started = _start(plugin, "web", port, log=str(log))

    assert started.ok, started.stderr
    assert started.value["ready"] is True
    assert started.value["already_running"] is False
    assert "namespace" not in started.value
    assert "namespace" not in started.raw
    pgid = started.value["pgid"]
    assert _group_alive(pgid)
    with urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=5) as response:
        assert response.status == 200
    record = json.loads((state_dir / "web.json").read_text())
    assert record["pgid"] == pgid
    assert record["start_time"] == process_start_time(pgid)
    assert abs(record["boot_time"] - boot_time()) <= 5
    assert record["ports"] == [port]
    assert record["log"] == str(log.resolve())
    assert "namespace" not in record
    assert log.exists()

    status = plugin.execute(params={"action": "status", "name": "web"})
    assert status.ok
    assert status.value["running"] is True
    assert status.value["ready"] is True
    assert status.value["port_holders"], "the server's own port must show as held"
    if HAS_LSOF:
        assert all(h["ours"] for h in status.value["port_holders"])

    stopped = plugin.execute(params={"action": "stop", "name": "web"})
    assert stopped.ok, stopped.stderr
    assert stopped.value["stopped"] is True
    assert stopped.value["ports_free"] is True
    assert "namespace" not in stopped.value
    assert "namespace" not in stopped.raw
    assert not _group_alive(pgid)
    assert not _port_open(port)
    assert not (state_dir / "web.json").exists()

    # Idempotent: stopping again, and asking for status, are not errors.
    again = plugin.execute(params={"action": "stop", "name": "web"})
    assert again.ok and again.value["stopped"] is False
    assert again.value["pgid"] is None
    status = plugin.execute(params={"action": "status", "name": "web"})
    assert status.value["running"] is False and status.value["ready"] is False


def test_start_of_a_running_service_leaves_it_running(plugin: ServicePlugin) -> None:
    port = _free_port()
    first = _start(plugin, "web", port)
    assert first.ok, first.stderr

    second = _start(plugin, "web", port)

    assert second.ok, second.stderr
    assert second.value["already_running"] is True
    assert second.value["pgid"] == first.value["pgid"]
    assert plugin.execute(params={"action": "stop", "name": "web"}).value["stopped"]


def test_concurrent_starts_of_one_name_start_one_process(plugin: ServicePlugin) -> None:
    port = _free_port()
    results: list[Any] = []

    def _go() -> None:
        results.append(_start(plugin, "web", port))

    threads = [threading.Thread(target=_go) for _ in range(2)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(timeout=60)

    assert all(r.ok for r in results), [r.stderr for r in results]
    assert len({r.value["pgid"] for r in results}) == 1
    assert sorted(r.value["already_running"] for r in results) == [False, True]
    plugin.execute(params={"action": "stop", "name": "web"})


def test_a_port_held_by_a_foreign_process_fails_start_and_leaves_it_running(
    plugin: ServicePlugin,
    state_dir: Path,
    tmp_path: Path,
    foreign: list[subprocess.Popen[bytes]],
) -> None:
    port = _free_port()
    holder_cwd = tmp_path / "somebody-elses-project"
    holder = _start_foreign(foreign, _http_server(port), holder_cwd)
    assert _wait_until(lambda: _port_open(port))

    result = _start(plugin, "web", port)

    assert result.ok is False
    assert "did not start" in (result.stderr or "")
    holders = result.raw["port_holders"]
    assert [h["port"] for h in holders] == [port]
    if HAS_LSOF:
        assert holders[0]["pid"] == holder.pid
        assert "http.server" in holders[0]["command"]
        assert Path(holders[0]["cwd"]).resolve() == holder_cwd.resolve()
        assert str(holder.pid) in result.stderr
    assert not (state_dir / "web.json").exists()

    # Nothing of ours to stop either: the holder is never signalled.
    assert plugin.execute(params={"action": "stop", "name": "web"}).value["stopped"] is False
    time.sleep(0.3)
    assert holder.poll() is None
    assert _port_open(port)


def test_without_lsof_a_foreign_port_holder_is_still_detected_and_left_running(
    plugin: ServicePlugin,
    state_dir: Path,
    tmp_path: Path,
    foreign: list[subprocess.Popen[bytes]],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    real_which = shutil.which
    monkeypatch.setattr(
        service_mod.shutil,
        "which",
        lambda cmd, *a, **k: None if cmd == "lsof" else real_which(cmd, *a, **k),
    )
    port = _free_port()
    holder = _start_foreign(foreign, _http_server(port), tmp_path / "holder")
    assert _wait_until(lambda: _port_open(port))

    result = _start(plugin, "web", port)

    assert result.ok is False
    assert result.raw["port_holders"] == [
        {"port": port, "pid": None, "pgid": None, "command": None, "cwd": None}
    ]
    assert "install lsof" in (result.stderr or "")
    assert not (state_dir / "web.json").exists()
    assert "lsof not found" in (plugin.check().message or "")
    time.sleep(0.3)
    assert holder.poll() is None


def test_a_port_claimed_by_another_service_fails_start(plugin: ServicePlugin) -> None:
    port = _free_port()
    assert _start(plugin, "web", port).ok

    result = plugin.execute(
        params={"action": "start", "name": "web2", "command": ["sleep", "60"], "ports": [port]}
    )

    assert result.ok is False
    assert "service 'web'" in (result.stderr or "")
    plugin.execute(params={"action": "stop", "name": "web"})


def test_two_namespaces_with_the_same_name_keep_separate_records_and_processes(
    plugin: ServicePlugin,
) -> None:
    port_a = _free_port()
    port_b = _free_port()
    a = _start(plugin, "web", port_a, namespace="ns-a")
    b = _start(plugin, "web", port_b, namespace="ns-b")
    assert a.ok, a.stderr
    assert b.ok, b.stderr
    assert a.value["pgid"] != b.value["pgid"]

    plugin.execute(params={"action": "stop", "name": "web", "namespace": "ns-a"})

    status_a = plugin.execute(params={"action": "status", "name": "web", "namespace": "ns-a"})
    status_b = plugin.execute(params={"action": "status", "name": "web", "namespace": "ns-b"})
    assert status_a.value["running"] is False
    assert status_b.value["running"] is True
    assert _group_alive(b.value["pgid"])

    plugin.execute(params={"action": "stop", "name": "web", "namespace": "ns-b"})
    assert not _group_alive(b.value["pgid"])


def test_status_without_a_namespace_never_sees_a_namespaced_record(
    plugin: ServicePlugin,
) -> None:
    port = _free_port()
    started = _start(plugin, "web", port, namespace="ns-a")
    assert started.ok, started.stderr
    try:
        bare_status = plugin.execute(params={"action": "status", "name": "web"})
        assert bare_status.value["running"] is False
    finally:
        plugin.execute(params={"action": "stop", "name": "web", "namespace": "ns-a"})


def test_a_port_held_by_another_namespaces_service_names_it_in_the_refusal(
    plugin: ServicePlugin,
) -> None:
    port = _free_port()
    first = _start(plugin, "web", port, namespace="ns-a")
    assert first.ok, first.stderr

    second = plugin.execute(
        params={
            "action": "start",
            "name": "web",
            "namespace": "ns-b",
            "command": ["sleep", "60"],
            "ports": [port],
        }
    )

    assert second.ok is False
    assert "ns-a@web" in (second.stderr or "")
    plugin.execute(params={"action": "stop", "name": "web", "namespace": "ns-a"})


def test_the_record_key_and_default_log_use_the_namespace(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    port = _free_port()
    started = _start(plugin, "web", port, namespace="ns-a")
    assert started.ok, started.stderr
    try:
        assert (state_dir / "ns-a@web.json").exists()
        assert not (state_dir / "web.json").exists()
        record = json.loads((state_dir / "ns-a@web.json").read_text())
        assert record["namespace"] == "ns-a"
        assert record["name"] == "web"
        assert record["log"].endswith("ns-a@web.log")
    finally:
        plugin.execute(params={"action": "stop", "name": "web", "namespace": "ns-a"})


def test_invalid_namespace_is_rejected_before_anything_runs(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    with pytest.raises(ValueError, match="namespace"):
        plugin.execute(
            params={
                "action": "start",
                "name": "web",
                "command": ["true"],
                "namespace": "../etc",
            }
        )
    assert not list(state_dir.glob("*.json"))


def _write_record(state_dir: Path, name: str, **fields: Any) -> Path:
    state_dir.mkdir(parents=True, exist_ok=True)
    path = state_dir / f"{name}.json"
    path.write_text(json.dumps({"name": name, "ports": [], **fields}))
    return path


_NO_RECORDS = {
    "package": '{"name": "my-package", "version": "1.0.0"}',
    "list": "[1, 2]",
    "broken": "not json",
}


def test_a_start_leaves_files_alone_that_are_no_records(plugin: ServicePlugin, state_dir: Path) -> None:
    """#1199: the state directory can be an ordinary folder."""
    state_dir.mkdir(parents=True, exist_ok=True)
    for name, text in _NO_RECORDS.items():
        (state_dir / f"{name}.json").write_text(text)
    (state_dir / "folder.json").mkdir()
    stale = _write_record(state_dir, "gone", pgid=2**22 + 7, start_time="long ago", boot_time=boot_time())

    started = _start(plugin, "web", _free_port())
    try:
        assert started.ok, started.stderr
        assert {name: (state_dir / f"{name}.json").read_text() for name in _NO_RECORDS} == _NO_RECORDS
        assert (state_dir / "folder.json").is_dir()
        assert not stale.exists()
    finally:
        plugin.execute(params={"action": "stop", "name": "web"})


@pytest.mark.parametrize("action", ["start", "stop", "status"])
@pytest.mark.parametrize("name", _NO_RECORDS)
def test_a_service_whose_record_would_be_another_file_fails(
    plugin: ServicePlugin, state_dir: Path, action: str, name: str
) -> None:
    state_dir.mkdir(parents=True, exist_ok=True)
    file = state_dir / f"{name}.json"
    file.write_text(_NO_RECORDS[name])

    with pytest.raises(ValueError, match=r"isn't the record of a service.*state_dir to a folder of its own"):
        plugin.execute(params={"action": action, "name": name, "command": ["sleep", "30"]})

    assert file.read_text() == _NO_RECORDS[name]


def test_a_record_that_was_cut_short_is_stale(plugin: ServicePlugin, state_dir: Path) -> None:
    state_dir.mkdir(parents=True, exist_ok=True)
    (state_dir / "web.json").write_text("")

    status = plugin.execute(params={"action": "status", "name": "web"})

    assert status.value["running"] is False
    assert status.value["stale_record"] == "the record is incomplete"
    assert not (state_dir / "web.json").exists()


def test_a_stale_record_is_dropped_without_error(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    gone = subprocess.Popen(["true"], start_new_session=True)
    start_time = process_start_time(gone.pid)
    gone.wait(timeout=10)
    path = _write_record(
        state_dir, "web", pgid=gone.pid, start_time=start_time, boot_time=boot_time()
    )

    status = plugin.execute(params={"action": "status", "name": "web"})

    assert status.ok
    assert status.value["running"] is False
    assert "no longer exists" in status.value["stale_record"]
    assert not path.exists()

    _write_record(state_dir, "web", pgid=gone.pid, start_time=start_time, boot_time=boot_time())
    stopped = plugin.execute(params={"action": "stop", "name": "web"})
    assert stopped.ok and stopped.value["stopped"] is False
    assert not path.exists()

    # And a start over a stale record simply starts.
    _write_record(state_dir, "web", pgid=gone.pid, start_time=start_time, boot_time=boot_time())
    port = _free_port()
    started = _start(plugin, "web", port)
    assert started.ok and started.value["already_running"] is False
    plugin.execute(params={"action": "stop", "name": "web"})


def test_a_record_whose_pid_now_belongs_to_another_process_is_never_signalled(
    plugin: ServicePlugin,
    state_dir: Path,
    tmp_path: Path,
    foreign: list[subprocess.Popen[bytes]],
) -> None:
    unrelated = _start_foreign(foreign, ["sleep", "60"], tmp_path / "unrelated")
    path = _write_record(
        state_dir,
        "web",
        pgid=unrelated.pid,
        start_time="Thu Jan  1 00:00:00 1970",
        boot_time=boot_time(),
    )

    stopped = plugin.execute(params={"action": "stop", "name": "web"})

    assert stopped.ok
    assert stopped.value["stopped"] is False
    assert "different process" in stopped.value["stale_record"]
    assert not path.exists()
    time.sleep(0.3)
    assert unrelated.poll() is None, "a process the plugin did not start was signalled"

    # status and start treat it the same way.
    _write_record(
        state_dir, "web", pgid=unrelated.pid, start_time="x", boot_time=boot_time()
    )
    assert plugin.execute(params={"action": "status", "name": "web"}).value["running"] is False
    assert unrelated.poll() is None


def test_a_record_from_before_a_reboot_is_never_signalled(
    plugin: ServicePlugin,
    state_dir: Path,
    tmp_path: Path,
    foreign: list[subprocess.Popen[bytes]],
) -> None:
    proc = _start_foreign(foreign, ["sleep", "60"], tmp_path / "proc")
    path = _write_record(
        state_dir,
        "web",
        pgid=proc.pid,
        start_time=process_start_time(proc.pid),
        boot_time=boot_time() - 86_400,
    )

    stopped = plugin.execute(params={"action": "stop", "name": "web"})

    assert stopped.value["stopped"] is False
    assert "rebooted" in stopped.value["stale_record"]
    assert not path.exists()
    time.sleep(0.3)
    assert proc.poll() is None


def test_a_group_whose_leader_exited_is_still_ours_and_stopped(
    plugin: ServicePlugin, state_dir: Path, tmp_path: Path
) -> None:
    member_pid_file = tmp_path / "member.pid"
    # A plain `sleep 600` carries no token for the `state_dir` teardown's
    # ownership check to find once the leader (this shell) has exited and
    # left it as the group's only member (#561): a one-shot Python sleep
    # with `tmp_path` appended to its own argv does, harmless to it since
    # it never reads `sys.argv`.
    member_cmd = (
        f"{shlex.quote(sys.executable)} -c 'import time; time.sleep(600)' "
        f"{shlex.quote(str(tmp_path))}"
    )
    started = plugin.execute(
        params={
            "action": "start",
            "name": "orphans",
            "shell": True,
            "command": f"{member_cmd} & echo $! > '{member_pid_file}'; sleep 0.5; exit 0",
        }
    )
    assert started.ok, started.stderr
    pgid = started.value["pgid"]
    leader = service_mod._started[pgid]
    assert _wait_until(lambda: leader.poll() is not None)
    member_pid = int(member_pid_file.read_text())
    assert os.getpgid(member_pid) == pgid

    record = json.loads((state_dir / "orphans.json").read_text())
    ownership = service_mod.check_ownership(record)
    assert ownership.ours, ownership.reason
    assert "members of its process group remain" in ownership.reason
    assert plugin.execute(params={"action": "status", "name": "orphans"}).value["running"]

    stopped = plugin.execute(params={"action": "stop", "name": "orphans"})

    assert stopped.ok, stopped.stderr
    assert stopped.value["stopped"] is True
    assert _wait_until(lambda: not _pid_alive(member_pid))
    assert not (state_dir / "orphans.json").exists()


_START_AND_STAY = textwrap.dedent(
    """
    import json, os, sys, time
    sys.path.insert(0, os.path.dirname(sys.argv[3]))
    from _server_guard import start_ppid_watchdog
    start_ppid_watchdog(expected_parent=int(sys.argv[-1]))
    from circuitry.plugins.service import ServicePlugin
    port = int(sys.argv[2])
    guard, marker = sys.argv[3], sys.argv[4]
    result = ServicePlugin(state_dir=sys.argv[1]).execute(params={
        "action": "start", "name": "web", "ports": [port],
        "command": [sys.executable, guard, "--max-lifetime", "300",
                    "--expected-parent", str(os.getpid()), "--marker", marker, "--",
                    sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1"],
        "ready": f"http://127.0.0.1:{port}/", "ready_timeout_ms": 20000,
    })
    print(json.dumps({"ok": result.ok, "stderr": result.stderr,
                      "pgid": (result.value or {}).get("pgid")}), flush=True)
    time.sleep(600)
    """
)


def test_stop_of_a_service_another_still_running_run_started(
    plugin: ServicePlugin,
    state_dir: Path,
    tmp_path: Path,
    foreign: list[subprocess.Popen[bytes]],
) -> None:
    """The leader's parent is the other run, so once stopped it lingers as
    that run's zombie — which must not count as a running group here."""
    port = _free_port()
    script = tmp_path / "start_and_stay.py"
    script.write_text(_START_AND_STAY)
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in ("OPENAI_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL")
    }
    other_run = subprocess.Popen(
        [
            sys.executable, str(script), str(state_dir), str(port), str(_GUARD_SCRIPT),
            _SERVER_MARKER, str(os.getpid()),
        ],
        cwd=tmp_path,
        env={**env, "HOME": str(tmp_path / "home")},
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        start_new_session=True,
    )
    foreign.append(other_run)
    assert other_run.stdout is not None
    started = json.loads(other_run.stdout.readline())
    assert started["ok"], started["stderr"]
    pgid = started["pgid"]
    assert _group_alive(pgid)
    assert plugin.execute(params={"action": "status", "name": "web"}).value["running"]

    stopped = plugin.execute(params={"action": "stop", "name": "web"})

    assert other_run.poll() is None, "the starting run must still be running"
    assert stopped.ok, stopped.stderr
    assert stopped.value["stopped"] is True
    assert stopped.value["signal"] == "SIGTERM"
    assert stopped.value["ports_free"] is True
    assert not (state_dir / "web.json").exists()
    status = plugin.execute(params={"action": "status", "name": "web"})
    assert status.value["running"] is False


def test_a_start_cleaning_up_never_stops_a_group_it_did_not_start(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    """Another run stopped and restarted the service while this start was
    waiting: its cleanup must leave the new group and its record alone."""
    port = _free_port()
    restarted = _start(plugin, "web", port)
    assert restarted.ok, restarted.stderr
    pgid = restarted.value["pgid"]

    cleanup = plugin._stop("web", "web", "", grace_seconds=1, expected_pgid=pgid + 1)

    assert cleanup.ok and cleanup.value["stopped"] is False
    assert _group_alive(pgid)
    assert (state_dir / "web.json").exists()
    assert plugin.execute(params={"action": "stop", "name": "web"}).value["stopped"]


def test_a_malformed_http_response_counts_as_not_ready() -> None:
    with socket.socket() as server:
        server.bind(("127.0.0.1", 0))
        server.listen()
        port = server.getsockname()[1]

        def _answer_garbage() -> None:
            conn, _ = server.accept()
            with conn:
                conn.recv(4096)
                conn.sendall(b"not http at all\r\n\r\n")

        thread = threading.Thread(target=_answer_garbage)
        thread.start()
        assert service_mod._probe_ready({"url": f"http://127.0.0.1:{port}/"}) is False
        thread.join(timeout=10)


_STUBBORN_CHILD = textwrap.dedent(
    """
    import os, signal, subprocess, sys, time
    sys.path.insert(0, os.path.dirname(sys.argv[3]))
    from _server_guard import start_ppid_watchdog
    start_ppid_watchdog(expected_parent=int(sys.argv[-1]))
    child = subprocess.Popen([sys.executable, "-c",
        "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(600)"])
    with open(sys.argv[1], "w") as fh:
        fh.write(str(child.pid))
    import http.server, socketserver
    http.server.test(HandlerClass=http.server.SimpleHTTPRequestHandler,
                     port=int(sys.argv[2]), bind="127.0.0.1")
    """
)


def test_stop_takes_down_the_whole_group_including_a_child_that_ignores_sigterm(
    plugin: ServicePlugin, tmp_path: Path
) -> None:
    port = _free_port()
    script = tmp_path / "stubborn.py"
    script.write_text(_STUBBORN_CHILD)
    child_pid_file = tmp_path / "child.pid"

    started = plugin.execute(
        params={
            "action": "start",
            "name": "stubborn",
            "command": [
                sys.executable, str(script), str(child_pid_file), str(port), str(_GUARD_SCRIPT),
                str(os.getpid()),
            ],
            "ports": [port],
            "ready": port,
            "ready_timeout_ms": 20000,
        }
    )
    assert started.ok, started.stderr
    assert _wait_until(child_pid_file.exists)
    child_pid = int(child_pid_file.read_text())
    assert os.getpgid(child_pid) == started.value["pgid"]

    stopped = plugin.execute(params={"action": "stop", "name": "stubborn", "grace_ms": 500})

    assert stopped.ok, stopped.stderr
    assert stopped.value["signal"] == "SIGKILL"
    assert not _group_alive(started.value["pgid"])
    assert _wait_until(lambda: not _pid_alive(child_pid))
    assert stopped.value["ports_free"] is True


def test_start_fails_with_the_log_tail_when_the_process_exits_before_ready(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    port = _free_port()

    result = plugin.execute(
        params={
            "action": "start",
            "name": "crashy",
            "shell": True,
            "command": "echo starting up; echo 'bind: address in use' >&2; exit 3",
            "ready": port,
        }
    )

    assert result.ok is False
    assert "exited with code 3 before it was ready" in result.stderr
    assert "bind: address in use" in result.stderr
    assert "starting up" in result.raw["log_tail"]
    assert not (state_dir / "crashy.json").exists()


def test_start_that_never_gets_ready_is_stopped_again(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    result = plugin.execute(
        params={
            "action": "start",
            "name": "slow",
            "command": ["sleep", "60"],
            "ready": _free_port(),
            "ready_timeout_ms": 500,
        }
    )

    assert result.ok is False
    assert "not ready" in result.stderr
    assert not _group_alive(result.raw["pgid"])
    assert not (state_dir / "slow.json").exists()


def test_cancelling_while_waiting_for_readiness_stops_the_started_group(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    token = get_token()
    timer = threading.Timer(0.5, token.request)
    started_pgids: list[int] = []
    real_save = ServicePlugin._save

    def _spy_save(
        self: ServicePlugin, directory: Path, key: str, record: dict[str, Any]
    ) -> None:
        started_pgids.append(int(record["pgid"]))
        real_save(self, directory, key, record)
        # From here on, however long the start took: it waits for the port now.
        if len(started_pgids) == 1:
            timer.start()

    try:
        with pytest.MonkeyPatch.context() as mp:
            mp.setattr(ServicePlugin, "_save", _spy_save)
            with pytest.raises(RunCancelledBySignal):
                plugin.execute(
                    params={
                        "action": "start",
                        "name": "never",
                        "command": ["sleep", "60"],
                        "ready": _free_port(),
                        "ready_timeout_ms": 30000,
                    }
                )
    finally:
        timer.cancel()
        token.reset()

    assert started_pgids
    assert not _group_alive(started_pgids[0])
    assert not (state_dir / "never.json").exists()


@pytest.mark.skipif(shutil.which("openssl") is None, reason="requires openssl")
def test_https_readiness_accepts_a_self_signed_local_certificate(
    plugin: ServicePlugin, tmp_path: Path
) -> None:
    cert, key = tmp_path / "cert.pem", tmp_path / "key.pem"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=localhost", "-keyout", str(key), "-out", str(cert)],
        check=True,
        capture_output=True,
    )
    script = tmp_path / "tls_server.py"
    script.write_text(
        textwrap.dedent(
            """
            import http.server, os, ssl, sys
            sys.path.insert(0, os.path.dirname(sys.argv[4]))
            from _server_guard import start_ppid_watchdog
            start_ppid_watchdog(expected_parent=int(sys.argv[-1]))
            server = http.server.HTTPServer(("127.0.0.1", int(sys.argv[1])),
                                            http.server.SimpleHTTPRequestHandler)
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(sys.argv[2], sys.argv[3])
            server.socket = context.wrap_socket(server.socket, server_side=True)
            server.serve_forever()
            """
        )
    )
    port = _free_port()

    result = plugin.execute(
        params={
            "action": "start",
            "name": "tls",
            "command": [
                sys.executable, str(script), str(port), str(cert), str(key), str(_GUARD_SCRIPT),
                str(os.getpid()),
            ],
            "ready": f"https://localhost:{port}/",
            "ready_timeout_ms": 20000,
        }
    )

    assert result.ok, result.stderr
    assert result.value["ports"] == [port]  # a localhost ready URL claims its port
    with pytest.raises(OSError):  # the certificate really is untrusted
        urllib.request.urlopen(
            f"https://localhost:{port}/", timeout=5, context=ssl.create_default_context()
        )
    plugin.execute(params={"action": "stop", "name": "tls"})


@pytest.mark.parametrize(
    ("params", "match"),
    [
        ({"action": "restart", "name": "web"}, "action"),
        ({"action": "status", "name": "../etc"}, "name"),
        ({"action": "start", "name": "web", "command": "python -m http.server"}, "argv list"),
        ({"action": "start", "name": "web", "shell": True, "command": ["ls"]}, "string"),
        ({"action": "start", "name": "web", "command": ["true"], "ports": [70000]}, "range"),
        ({"action": "start", "name": "web", "command": ["true"], "ready": "ftp://x/"}, "URL"),
        ({"action": "start", "name": "web", "command": ["true"], "env": ["A=1"]}, "env"),
    ],
)
def test_invalid_params_are_rejected_before_anything_runs(
    plugin: ServicePlugin, state_dir: Path, params: dict[str, Any], match: str
) -> None:
    with pytest.raises(ValueError, match=match):
        plugin.execute(params=params)
    assert not list(state_dir.glob("*.json"))


def test_pin_refuses_an_unpinned_argv_command_before_anything_starts(state_dir: Path) -> None:
    pinned = ServicePlugin(state_dir=str(state_dir), pinned_allowed_commands=("node",))
    with pytest.raises(PermissionError, match=r"not in the host's"):
        pinned.execute(
            params={
                "action": "start",
                "name": "web",
                "command": ["python3", "-m", "http.server"],
            }
        )
    assert not state_dir.exists()


def test_pin_refuses_a_path_command_even_when_its_bare_name_is_pinned(
    state_dir: Path,
) -> None:
    pinned = ServicePlugin(state_dir=str(state_dir), pinned_allowed_commands=("python3",))
    with pytest.raises(PermissionError, match=r"not in the host's"):
        pinned.execute(
            params={"action": "start", "name": "web", "command": ["/usr/bin/python3", "-V"]}
        )
    assert not state_dir.exists()


def test_pin_refuses_shell_true_unless_sh_is_pinned(state_dir: Path) -> None:
    pinned = ServicePlugin(state_dir=str(state_dir), pinned_allowed_commands=("node",))
    with pytest.raises(PermissionError, match=r"shell: true needs 'sh'"):
        pinned.execute(
            params={"action": "start", "name": "web", "shell": True, "command": "true"}
        )
    assert not state_dir.exists()


def test_pin_allows_a_pinned_command_to_start(state_dir: Path) -> None:
    pinned = ServicePlugin(state_dir=str(state_dir), pinned_allowed_commands=("sleep",))
    started = pinned.execute(params={"action": "start", "name": "web", "command": ["sleep", "30"]})
    assert started.ok, started.stderr
    pinned.execute(params={"action": "stop", "name": "web"})


def test_pin_with_sh_admits_any_shell_true_string(state_dir: Path) -> None:
    pinned = ServicePlugin(state_dir=str(state_dir), pinned_allowed_commands=("sh",))
    started = pinned.execute(
        params={"action": "start", "name": "web", "shell": True, "command": "sleep 30"}
    )
    assert started.ok, started.stderr
    pinned.execute(params={"action": "stop", "name": "web"})


def test_without_a_pin_any_bare_command_still_starts(state_dir: Path) -> None:
    unpinned = ServicePlugin(state_dir=str(state_dir))
    started = unpinned.execute(
        params={"action": "start", "name": "web", "command": ["sleep", "30"]}
    )
    assert started.ok, started.stderr
    unpinned.execute(params={"action": "stop", "name": "web"})


def test_build_service_reads_the_pin_from_config() -> None:
    plugin = build_plugin(
        plugin_name="service",
        runtime={"plugins": {"service": {"allowed_commands": ["node", "npm"]}}},
    )
    assert isinstance(plugin, ServicePlugin)
    assert plugin.pinned_allowed_commands == ("node", "npm")


def test_build_service_rejects_a_non_list_pin() -> None:
    with pytest.raises(ValueError, match="allowed_commands"):
        build_plugin(
            plugin_name="service",
            runtime={"plugins": {"service": {"allowed_commands": "node"}}},
        )


def test_state_dir_defaults_beside_the_global_config_and_is_configurable(
    tmp_path: Path,
) -> None:
    from circuitry.cli import config as config_module

    default = build_plugin(plugin_name="service", runtime={})
    assert isinstance(default, ServicePlugin)
    assert default._dir() == Path(config_module.GLOBAL_CONFIG_DIR) / "services"
    assert service_mod.default_state_dir() == default._dir()

    configured = build_plugin(
        plugin_name="service",
        runtime={"plugins": {"service": {"state_dir": str(tmp_path / "svc")}}},
    )
    assert isinstance(configured, ServicePlugin)
    assert configured._dir() == tmp_path / "svc"


def test_service_needs_shell_and_network() -> None:
    assert capabilities_of("service") == {SHELL, NETWORK}


# -- stopping at the end of a run: `finally:` -------------------------------


def _finally_orchestration(tmp_path: Path, port: int, middle: str) -> Path:
    middle_steps = {
        "succeed": "      - {type: tool, name: middle, provider: uuid}\n",
        "fail": (
            "      - type: tool\n"
            "        name: middle\n"
            "        provider: shell\n"
            "        params: {command: 'false', allowed_commands: ['false']}\n"
        ),
        "block": (
            "      - type: tool\n"
            "        name: middle\n"
            "        provider: shell\n"
            "        params: {command: sleep, args: ['30'], allowed_commands: [sleep]}\n"
        ),
    }[middle]
    orch = tmp_path / f"with_web_{middle}.yml"
    orch.write_text(
        "effects:\n"
        "  - type: dynamic\n"
        "    name: with_web\n"
        "    effects:\n"
        "      - type: tool\n"
        "        name: start_web\n"
        "        provider: service\n"
        "        params:\n"
        "          action: start\n"
        "          name: web\n"
        # An orchestration may run in a `cof run` subprocess, so the server's
        # starter isn't necessarily this process.
        f"          command: {json.dumps(_http_server(port, started_here=False))}\n"
        f"          ports: [{port}]\n"
        f"          ready: 'http://127.0.0.1:{port}/'\n"
        + middle_steps
        + "    finally:\n"
        "      - type: tool\n"
        "        name: stop_web\n"
        "        provider: service\n"
        "        params: {action: stop, name: web}\n",
        encoding="utf-8",
    )
    return orch


@pytest.fixture
def started_groups() -> Iterator[list[int]]:
    """Process groups a whole-run test started — killed if a test left one
    and `_owned` still finds it ours (#561): a group already gone, or whose
    id has since been reused, is skipped rather than killed."""
    pgids: list[int] = []
    yield pgids
    for pgid in pgids:
        _kill_owned_group(pgid)


def test_started_groups_teardown_skips_a_group_already_seen_gone(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A group a `started_groups` teardown finds already gone -- or whose
    id now names some other live process entirely -- is skipped, never
    signalled (#561): exactly the check each pgid in that fixture's own
    teardown loop runs."""
    gone = subprocess.Popen(["true"], start_new_session=True)
    gone.wait(timeout=10)
    killpg_calls: list[int] = []
    monkeypatch.setattr(os, "killpg", lambda pgid, sig: killpg_calls.append(pgid))

    _kill_owned_group(gone.pid)

    assert killpg_calls == []

    live = subprocess.Popen(["sleep", "5"], start_new_session=True)
    try:
        _kill_owned_group(live.pid)
        assert killpg_calls == []
    finally:
        live.kill()
        live.wait(timeout=10)


@pytest.mark.parametrize("middle", ["succeed", "fail"])
def test_finally_stop_runs_on_success_and_on_failure(
    tmp_path: Path, middle: str, started_groups: list[int]
) -> None:
    from circuitry.cli.runtime_shim import RunRequest, run

    port = _free_port()
    orch = _finally_orchestration(tmp_path, port, middle)

    result = run(
        RunRequest(
            orchestration_path=orch,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
        )
    )

    node = result.state["prime"]["with_web"]
    pgid = node["start_web"]["value"]["pgid"]
    started_groups.append(pgid)
    assert result.ok is (middle == "succeed"), result.error
    assert node["stop_web"]["value"]["stopped"] is True
    assert not _group_alive(pgid)
    assert not _port_open(port)


@pytest.mark.skipif(shutil.which("sleep") is None, reason="requires the 'sleep' binary")
def test_finally_stop_runs_on_ctrl_c(tmp_path: Path, started_groups: list[int]) -> None:
    port = _free_port()
    orch = _finally_orchestration(tmp_path, port, "block")
    home = tmp_path / "home"
    home.mkdir()
    out_path, live_path = tmp_path / "out.json", tmp_path / "live.json"
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in ("OPENAI_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL")
    }
    proc = subprocess.Popen(
        [
            sys.executable, "-m", "circuitry.cli.app", "run", str(orch),
            "--out", str(out_path), "--live-state", str(live_path), "--quiet",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env={**env, "HOME": str(home)},
        cwd=tmp_path,
    )

    def _service_started() -> bool:
        try:
            state = json.loads(live_path.read_text(encoding="utf-8"))
            value = state["prime"]["with_web"]["start_web"]["value"]
        except (OSError, ValueError, KeyError, TypeError):
            return False
        # `None` while the step is still running (#634 made it show up this
        # early, not just once it finishes) -- not started yet, not an error.
        if value is None:
            return False
        started_groups.append(value["pgid"])
        return True

    try:
        assert _wait_until(_service_started, timeout=30), "the service never started"
        time.sleep(0.3)  # let the blocking step start
        proc.send_signal(signal.SIGINT)
        stdout, stderr = proc.communicate(timeout=30)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.communicate(timeout=10)

    assert proc.returncode == 130, (stdout, stderr)
    state = json.loads(out_path.read_text(encoding="utf-8"))
    assert state["prime"]["with_web"]["stop_web"]["value"]["stopped"] is True
    assert not _group_alive(started_groups[-1])
    assert not _port_open(port)
    # The default state directory is per-user, under the (temporary) HOME.
    assert (home / ".config" / "circuitry" / "services").is_dir()
    assert not (home / ".config" / "circuitry" / "services" / "web.json").exists()


# -- a killed pytest run leaves no server running (#412) --------------------


@pytest.mark.skipif(
    "CIRCUITRY_TEST_SERVER_MARKER" not in os.environ,
    reason="only meant to run nested, from test_a_killed_pytest_run_leaves_no_server_running",
)
def test_a_service_stays_up_for_a_few_seconds_then_stops(
    plugin: ServicePlugin, state_dir: Path
) -> None:
    """A server up long enough for `test_a_killed_pytest_run_leaves_no_server_running`
    (run as its own pytest process) to catch it before this test, left to run
    normally, stops it itself."""
    port = _free_port()
    started = _start(plugin, "web", port)
    assert started.ok, started.stderr
    time.sleep(5)
    stopped = plugin.execute(params={"action": "stop", "name": "web"})
    assert stopped.ok and stopped.value["stopped"] is True
    assert not (state_dir / "web.json").exists()


def test_a_guard_whose_starter_is_already_gone_starts_nothing(tmp_path: Path) -> None:
    """A guard that finds itself already reparented when it starts up (its
    starter died first) exits before running its command, so a run killed
    while one of its servers is still starting leaves nothing behind."""
    ran = tmp_path / "ran"
    result = subprocess.run(
        [
            sys.executable,
            str(_GUARD_SCRIPT),
            "--expected-parent",
            str(os.getpid() + 1),  # any pid but this process's: not the guard's parent
            "--",
            sys.executable,
            "-c",
            f"open({str(ran)!r}, 'w').close()",
        ],
        timeout=30,
        check=False,
    )
    assert result.returncode == 1
    assert not ran.exists()


def _pids_with_marker(marker: str) -> list[int]:
    # `-ww`: unlimited width. Without it Linux's procps can cut every line at
    # 80 columns (it does under pytest), and the marker sits past that.
    out = subprocess.run(
        ["ps", "-ww", "-eo", "pid,command"], capture_output=True, text=True, check=False
    )
    pids: list[int] = []
    for line in out.stdout.splitlines()[1:]:
        head, _, rest = line.strip().partition(" ")
        if head.isdigit() and marker in rest:
            pids.append(int(head))
    return pids


@pytest.mark.parametrize(
    "target",
    [
        "test_a_service_stays_up_for_a_few_seconds_then_stops",
        "test_stop_of_a_service_another_still_running_run_started",
    ],
)
def test_a_killed_pytest_run_leaves_no_server_running(tmp_path: Path, target: str) -> None:
    """Acceptance test for #412: SIGKILL a pytest subprocess mid *target*, and
    within a few seconds no process in any process group it started is still
    alive -- found by a marker unique to this run (an argv token), never a
    system-wide `pgrep http.server`: other runs on this machine start test
    servers of their own at the same time.

    Once a guarded server has exec'd, the marker survives only in its
    watchdog's argv, not the server's own -- so `_pids_with_marker` finds the
    watchdog, not the server it guards. Recording each matching pid's process
    group *before* the kill and checking those groups afterwards (the
    watchdog shares its guarded server's group) confirms the server died
    too, not just the watchdog that outlives its own exec."""
    marker = f"circuitry-test-server-acceptance-{uuid.uuid4().hex}"
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in ("OPENAI_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL")
    }
    # pytest-cov's own subprocess hooks (`COV_CORE_*`) would make the nested
    # run, and every server it starts, collect coverage too: slower to start,
    # and not this test's concern.
    env = {k: v for k, v in env.items() if not k.startswith("COV_CORE_")}
    env = {**env, "HOME": str(tmp_path / "home"), "CIRCUITRY_TEST_SERVER_MARKER": marker}
    repo_root = Path(__file__).resolve().parents[2]
    nested_log = tmp_path / "nested.log"
    proc = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "pytest",
            "-q",
            "-p",
            "no:cacheprovider",
            f"{Path(__file__).resolve()}::{target}",
        ],
        cwd=repo_root,
        env=env,
        stdout=nested_log.open("wb"),
        stderr=subprocess.STDOUT,
    )
    try:
        assert _wait_until(lambda: bool(_pids_with_marker(marker)), timeout=60), (
            "the nested run never started a marked server or watchdog; its output:\n"
            + nested_log.read_text(errors="replace")[-3000:]
        )
        pgids: set[int] = set()
        for pid in _pids_with_marker(marker):
            try:
                pgids.add(os.getpgid(pid))
            except ProcessLookupError:
                pass
        os.kill(proc.pid, signal.SIGKILL)
        proc.wait(timeout=10)

        assert _wait_until(lambda: not any(_group_alive(pgid) for pgid in pgids), timeout=30), (
            f"a process group is still alive after the killed run: {sorted(pgids)}"
        )
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=10)
        for pid in _pids_with_marker(marker):
            try:
                os.killpg(os.getpgid(pid), signal.SIGKILL)
            except OSError:
                pass


# #893: a first signal's own handler must not raise anywhere between this
# plugin's own ``subprocess.Popen()`` creating a service's process and its
# record being saved -- wherever it lands in that stretch, the process must
# still be gone, with no record left for ``service stop``/``status`` to
# find, the same way a step's own tool call ends the process it was
# starting.

_SERVICE_SIGNAL_LIKE = [KeyboardInterrupt, SigTermInterrupt]


def _fork_exec_patch_target() -> tuple[Any, str, Any]:
    """The process-wide fork+exec hook ``Popen._execute_child`` calls:
    ``subprocess._fork_exec`` from 3.11 on, ``_posixsubprocess.fork_exec``
    directly on 3.10, which has no such name on ``subprocess`` itself."""
    if hasattr(subprocess, "_fork_exec"):
        return subprocess, "_fork_exec", subprocess._fork_exec
    import _posixsubprocess

    return _posixsubprocess, "fork_exec", _posixsubprocess.fork_exec


def _inject_service_signal(exc_type: type[BaseException]) -> None:
    """Exactly what ``cli.interrupts``'s own handler does for a first
    signal: park the exception if a `deferred_signal_region` is active,
    otherwise raise it immediately."""
    if cancellation.is_deferring_first_signal():
        cancellation.defer_first_signal_exception(exc_type())
    else:
        raise exc_type()


@contextmanager
def _settrace_once_for_service(matches: Any, on_match: Any) -> Iterator[None]:
    """Arms a self-disarming ``sys.settrace`` tracer: the first frame for
    which *matches(frame, event)* is true gets *on_match(frame)* called,
    the real trace function already in place is restored at once, and no
    later frame is ever looked at again."""
    previous_trace = sys.gettrace()
    triggered = False

    def _tracer(frame: Any, event: str, arg: Any) -> Any:
        nonlocal triggered
        if not triggered and matches(frame, event):
            triggered = True
            sys.settrace(previous_trace)
            on_match(frame)
            return None
        return _tracer

    sys.settrace(_tracer)
    try:
        yield
    finally:
        sys.settrace(previous_trace)


@pytest.mark.parametrize("exc_type", _SERVICE_SIGNAL_LIKE)
def test_signal_as_the_fork_returns_inside_popen_during_start_still_ends_the_service(
    monkeypatch: pytest.MonkeyPatch,
    plugin: ServicePlugin,
    state_dir: Path,
    exc_type: type[BaseException],
) -> None:
    """The exception lands the instant ``_fork_exec`` -- the C call that
    does the actual ``fork()``+``exec()`` -- returns, before ``Popen``
    has stored the pid anywhere this plugin can see it."""
    owner, attr, real_fork_exec = _fork_exec_patch_target()
    pids: list[int] = []

    def _fake_fork_exec(*args: Any, **kwargs: Any) -> int:
        pid = real_fork_exec(*args, **kwargs)
        if not pids:
            pids.append(pid)
            _inject_service_signal(exc_type)
        return pid

    monkeypatch.setattr(owner, attr, _fake_fork_exec)

    try:
        with pytest.raises(exc_type):
            plugin.execute(
                params={"action": "start", "name": "forktrip", "command": ["sleep", "60"]}
            )
    finally:
        get_token().reset()

    assert pids, "the fake _fork_exec was never reached"
    assert _wait_until(lambda: not _pid_alive(pids[0])), "the child was never killed"
    assert not (state_dir / "forktrip.json").exists(), "a record was left for a cancelled start"


@pytest.mark.parametrize("exc_type", _SERVICE_SIGNAL_LIKE)
def test_signal_while_popen_waits_for_exec_during_start_still_ends_the_service(
    monkeypatch: pytest.MonkeyPatch,
    plugin: ServicePlugin,
    state_dir: Path,
    exc_type: type[BaseException],
) -> None:
    """The exception lands while ``Popen._execute_child`` is still blocked
    in ``os.read()`` on the exec-failure pipe, waiting to find out whether
    the child's own ``exec()`` succeeded -- after the fork, before
    ``Popen()`` returns to this plugin at all."""
    execute_child_code = subprocess.Popen._execute_child.__code__  # type: ignore[attr-defined]
    real_read = os.read
    captured: dict[str, int] = {}

    def _fake_read(fd: int, n: int) -> bytes:
        data = real_read(fd, n)
        if "pid" not in captured:
            caller = sys._getframe(1)
            if caller.f_code is execute_child_code:
                captured["pid"] = caller.f_locals["self"].pid
                _inject_service_signal(exc_type)
        return data

    monkeypatch.setattr(os, "read", _fake_read)

    try:
        with pytest.raises(exc_type):
            plugin.execute(
                params={"action": "start", "name": "execwait", "command": ["sleep", "60"]}
            )
    finally:
        get_token().reset()

    assert "pid" in captured, "the fake os.read was never reached from _execute_child"
    assert _wait_until(lambda: not _pid_alive(captured["pid"])), "the child was never killed"
    assert not (state_dir / "execwait.json").exists(), "a record was left for a cancelled start"


@pytest.mark.parametrize("exc_type", _SERVICE_SIGNAL_LIKE)
def test_signal_after_popen_returns_before_started_is_recorded_still_ends_the_service(
    plugin: ServicePlugin,
    state_dir: Path,
    exc_type: type[BaseException],
) -> None:
    """The exception lands right as this plugin is about to add the new
    process to ``_started`` -- ``Popen()`` has already returned a real
    process, but nothing here has recorded it anywhere yet."""
    start_fn = ServicePlugin._start
    lines, first_line = inspect.getsourcelines(start_fn)
    target_line = first_line + next(
        i for i, line in enumerate(lines) if line.strip() == "with _started_lock:"
    )
    captured: dict[str, int] = {}

    def _matches(frame: Any, event: str) -> bool:
        return (
            event == "line"
            and frame.f_code is start_fn.__code__
            and frame.f_lineno == target_line
        )

    def _on_match(frame: Any) -> None:
        captured["pid"] = frame.f_locals["proc"].pid
        _inject_service_signal(exc_type)

    try:
        with _settrace_once_for_service(_matches, _on_match):
            with pytest.raises(exc_type):
                plugin.execute(
                    params={"action": "start", "name": "untracked", "command": ["sleep", "60"]}
                )
    finally:
        get_token().reset()

    assert "pid" in captured, "the targeted line in ServicePlugin._start was never reached"
    assert _wait_until(lambda: not _pid_alive(captured["pid"])), "the child was never killed"
    assert not (state_dir / "untracked.json").exists(), "a record was left for a cancelled start"


class _Ended(BaseException):
    """In place of the end of this process."""


def test_a_second_signal_kills_a_service_that_has_no_record_yet(
    monkeypatch: pytest.MonkeyPatch, plugin: ServicePlugin
) -> None:
    """#1083: with its record it may outlive the run, since a later `stop`
    finds it. Without one, nothing would."""
    pids: list[int] = []
    alive_at_the_end: list[bool] = []

    def _second_signal(pid: int) -> str | None:
        pids.append(pid)
        get_token().end_process(130)
        return None

    def _fake_exit(code: int) -> None:
        alive_at_the_end.append(_pid_alive(pids[0]))
        raise _Ended

    monkeypatch.setattr(service_mod, "process_start_time", _second_signal)
    monkeypatch.setattr(os, "_exit", _fake_exit)
    try:
        with pytest.raises(_Ended):
            plugin.execute(
                params={"action": "start", "name": "early", "command": ["sleep", "60"]}
            )
    finally:
        get_token().reset()
    assert alive_at_the_end == [False]


def test_a_start_that_fails_after_popen_still_closes_its_own_region(
    monkeypatch: pytest.MonkeyPatch,
    plugin: ServicePlugin,
    state_dir: Path,
) -> None:
    """A start whose own process_start_time lookup raises once Popen() has
    already returned a process -- the process vanished, or ps could not be
    read -- must still close its own deferred-signal region on the way
    out. Left open, every later first signal in this interpreter would be
    held back for good instead of raising."""

    def _broken_process_start_time(pid: int) -> str | None:
        raise OSError("ps unavailable")

    monkeypatch.setattr(service_mod, "process_start_time", _broken_process_start_time)

    saved_depth = cancellation._defer_depth
    # A caller that keeps the exception around (for reporting, or just
    # logging it) keeps every frame in its traceback alive too -- the
    # `_start` frame holding the region's own generator among them. Only
    # closing the region explicitly, not counting on nothing else ever
    # referencing the traceback, can be relied on to end it right here.
    caught: BaseException | None = None
    try:
        try:
            plugin.execute(
                params={"action": "start", "name": "startfail", "command": ["sleep", "60"]}
            )
        except OSError as exc:
            caught = exc
        assert caught is not None, "the broken process_start_time was never reached"
        assert cancellation._defer_depth == saved_depth, (
            "the region stayed open after a start that failed"
        )
        assert not (state_dir / "startfail.json").exists()

        with pytest.raises(KeyboardInterrupt):
            with cancellation.deferred_signal_region():
                cancellation.defer_first_signal_exception(KeyboardInterrupt())
    finally:
        caught = None
        cancellation._defer_depth = saved_depth
        get_token().reset()
