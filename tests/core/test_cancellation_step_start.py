"""#893: a first signal's own handler must not raise anywhere between
``subprocess.Popen()`` creating a step's own process and
``CancellationToken.track`` registering it -- wherever it lands in that
stretch, the process must still be gone and reaped once ``run_tracked``
returns, within the time cancellation normally takes.

Also #838: once a process has been killed, the wait for it has a
deadline and never depends on ``Popen``'s own ``_waitpid_lock`` staying
free.

Each injection technique below raises (or, inside a
``deferred_signal_region``, parks) the exception at one exact call the
real bug reports pointed at, the same way #555's own tests use
``sys.settrace`` to land an exception at a chosen frame rather than
racing a real signal against real timing.
"""

from __future__ import annotations

import inspect
import os
import signal
import subprocess
import sys
import threading
import time
import uuid
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

import pytest

from circuitry.cli.interrupts import SigTermInterrupt
from circuitry.core import cancellation
from circuitry.core.cancellation import CancellationToken, get_token, run_tracked

pytestmark = pytest.mark.skipif(
    os.name != "posix", reason="process-group cancellation is POSIX only"
)

_SIGNAL_LIKE = [KeyboardInterrupt, SigTermInterrupt]


@pytest.fixture(autouse=True)
def _reset_token() -> Iterator[None]:
    yield
    get_token().reset()


def _fork_exec_patch_target() -> tuple[Any, str, Any]:
    """The process-wide fork+exec hook ``Popen._execute_child`` calls:
    ``subprocess._fork_exec`` from 3.11 on, ``_posixsubprocess.fork_exec``
    directly on 3.10, which has no such name on ``subprocess`` itself."""
    if hasattr(subprocess, "_fork_exec"):
        return subprocess, "_fork_exec", subprocess._fork_exec
    import _posixsubprocess

    return _posixsubprocess, "fork_exec", _posixsubprocess.fork_exec


def _inject(exc_type: type[BaseException]) -> None:
    """Exactly what ``cli.interrupts``'s own handler does for a first
    signal: park the exception if a `deferred_signal_region` is active,
    otherwise raise it immediately."""
    if cancellation.is_deferring_first_signal():
        cancellation.defer_first_signal_exception(exc_type())
    else:
        raise exc_type()


def _sleep_forever_cmd(marker: str) -> list[str]:
    return [sys.executable, "-c", f"import time; MARKER={marker!r}; time.sleep(60)"]


def _pid_is_gone(pid: int) -> bool:
    """True once *pid* no longer appears to ``ps`` at all -- not running,
    not a zombie either: it has been waited on."""
    out = subprocess.run(
        ["ps", "-p", str(pid)], capture_output=True, text=True, check=False
    )
    return str(pid) not in out.stdout


def _wait_until_pid_gone(pid: int, timeout: float = 5.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if _pid_is_gone(pid):
            return True
        time.sleep(0.05)
    return _pid_is_gone(pid)


@contextmanager
def _settrace_once(matches: Any, on_match: Any) -> Iterator[None]:
    """Arms a self-disarming ``sys.settrace`` tracer: the first frame
    for which *matches(frame, event)* is true gets *on_match(frame)*
    called, the real trace function already in place (pytest-cov's own,
    under ``--cov``) is restored at once, and no later frame is ever
    looked at again."""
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


@pytest.mark.parametrize("exc_type", _SIGNAL_LIKE)
def test_signal_as_the_fork_returns_inside_popen_still_ends_the_child(
    monkeypatch: pytest.MonkeyPatch, exc_type: type[BaseException]
) -> None:
    """The exception lands the instant ``_fork_exec`` -- the C call that
    does the actual ``fork()``+``exec()`` -- returns, before
    ``Popen.__init__`` has even stored the pid on ``self``."""
    marker = f"cancel893-fork-{uuid.uuid4()}"
    owner, attr, real_fork_exec = _fork_exec_patch_target()
    pids: list[int] = []

    def _fake_fork_exec(*args: Any, **kwargs: Any) -> int:
        pid = real_fork_exec(*args, **kwargs)
        # Only the first call injects -- the fork+exec hook is a
        # process-wide one, so a plain `ps` call this test's own cleanup
        # makes later (via `subprocess.run`, also uncached by
        # `posix_spawn`'s fast path once `close_fds` is true, the
        # default) would otherwise trigger a second, unguarded injection
        # outside the `pytest.raises` block below.
        if not pids:
            pids.append(pid)
            _inject(exc_type)
        return pid

    monkeypatch.setattr(owner, attr, _fake_fork_exec)

    start = time.monotonic()
    with pytest.raises(exc_type):
        run_tracked(_sleep_forever_cmd(marker), new_session=True, timeout=10.0)
    elapsed = time.monotonic() - start

    assert pids, "the fake _fork_exec was never reached"
    assert elapsed < 3.0, f"run_tracked took {elapsed:.2f}s to return"
    assert _wait_until_pid_gone(pids[0]), "the child was never reaped"


@pytest.mark.parametrize("exc_type", _SIGNAL_LIKE)
def test_signal_while_popen_waits_for_exec_still_ends_the_child(
    monkeypatch: pytest.MonkeyPatch, exc_type: type[BaseException]
) -> None:
    """The exception lands while ``Popen._execute_child`` is still
    blocked in ``os.read()`` on the exec-failure pipe, waiting to find
    out whether the child's own ``exec()`` succeeded -- after the fork,
    before `Popen.__init__` returns."""
    marker = f"cancel893-waitexec-{uuid.uuid4()}"
    execute_child_code = subprocess.Popen._execute_child.__code__  # type: ignore[attr-defined]
    real_read = os.read
    captured: dict[str, int] = {}

    def _fake_read(fd: int, n: int) -> bytes:
        data = real_read(fd, n)
        if "pid" not in captured:
            caller = sys._getframe(1)
            if caller.f_code is execute_child_code:
                captured["pid"] = caller.f_locals["self"].pid
                _inject(exc_type)
        return data

    monkeypatch.setattr(os, "read", _fake_read)

    start = time.monotonic()
    with pytest.raises(exc_type):
        run_tracked(_sleep_forever_cmd(marker), new_session=True, timeout=10.0)
    elapsed = time.monotonic() - start

    assert "pid" in captured, "the fake os.read was never reached from _execute_child"
    assert elapsed < 3.0, f"run_tracked took {elapsed:.2f}s to return"
    assert _wait_until_pid_gone(captured["pid"]), "the child was never reaped"


@pytest.mark.parametrize("exc_type", _SIGNAL_LIKE)
def test_signal_after_popen_returns_before_tracked_still_ends_the_child(
    exc_type: type[BaseException],
) -> None:
    """The exception lands right as ``CancellationToken.track`` is
    called -- ``Popen()`` has already returned a real process, but
    nothing has registered it with the token yet."""
    marker = f"cancel893-untracked-{uuid.uuid4()}"
    track_code = CancellationToken.track.__wrapped__.__code__  # type: ignore[attr-defined]
    captured: dict[str, int] = {}

    def _matches(frame: Any, event: str) -> bool:
        return event == "call" and frame.f_code is track_code

    def _on_match(frame: Any) -> None:
        captured["pid"] = frame.f_locals["proc"].pid
        _inject(exc_type)

    start = time.monotonic()
    with _settrace_once(_matches, _on_match):
        with pytest.raises(exc_type):
            run_tracked(_sleep_forever_cmd(marker), new_session=True, timeout=10.0)
    elapsed = time.monotonic() - start

    assert "pid" in captured, "CancellationToken.track was never reached"
    assert elapsed < 3.0, f"run_tracked took {elapsed:.2f}s to return"
    assert _wait_until_pid_gone(captured["pid"]), "the child was never reaped"


@pytest.mark.parametrize("exc_type", _SIGNAL_LIKE)
def test_signal_while_track_is_being_entered_still_ends_the_child(
    exc_type: type[BaseException],
) -> None:
    """The exception lands while ``CancellationToken.track``'s own body
    is still running -- after it has registered the process and run its
    own already-cancelled check, right before it would yield control
    back to ``run_tracked`` -- matching #838's own report of a real hang
    starting with the main thread partway through entering `with proc,
    token.track(proc):`."""
    marker = f"cancel893-entering-track-{uuid.uuid4()}"
    track_fn = CancellationToken.track.__wrapped__  # type: ignore[attr-defined]
    lines, first_line = inspect.getsourcelines(track_fn)
    yield_line = first_line + next(
        i for i, line in enumerate(lines) if line.strip() == "yield"
    )
    captured: dict[str, int] = {}

    def _matches(frame: Any, event: str) -> bool:
        return (
            event == "line"
            and frame.f_code is track_fn.__code__
            and frame.f_lineno == yield_line
        )

    def _on_match(frame: Any) -> None:
        captured["pid"] = frame.f_locals["proc"].pid
        _inject(exc_type)

    start = time.monotonic()
    with _settrace_once(_matches, _on_match):
        with pytest.raises(exc_type):
            run_tracked(_sleep_forever_cmd(marker), new_session=True, timeout=10.0)
    elapsed = time.monotonic() - start

    assert "pid" in captured, "CancellationToken.track's own yield was never reached"
    assert elapsed < 3.0, f"run_tracked took {elapsed:.2f}s to return"
    assert _wait_until_pid_gone(captured["pid"]), "the child was never reaped"


def test_run_tracked_still_ends_and_reaps_when_popens_own_wait_lock_is_held(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#838: once a step's process has been killed, the wait for it must
    not depend on ``Popen``'s own ``_waitpid_lock`` -- held here by hand,
    for the rest of the test, simulating it left taken for good. `run_
    tracked` must still end and the child must still be reaped, via the
    lock-free fallback.

    Lowers the module's own kill-wait deadline first, so the fallback
    kicks in well under a second rather than after the real one. A wait
    that never returns would hang the whole suite, so the call runs on a
    thread joined with a timeout instead of directly -- a hang then fails
    this test alone.
    """
    monkeypatch.setattr(cancellation, "_KILL_WAIT_DEADLINE_SECONDS", 0.2)
    marker = f"cancel893-stucklock-{uuid.uuid4()}"
    captured: dict[str, Any] = {}
    outcome: dict[str, BaseException | None] = {}

    def _fake_communicate_promptly(proc: Any, **kwargs: Any) -> Any:
        captured["proc"] = proc
        proc._waitpid_lock.acquire()  # never released -- the point of this test
        raise KeyboardInterrupt

    monkeypatch.setattr(
        cancellation, "_communicate_promptly", _fake_communicate_promptly
    )

    def _call() -> None:
        try:
            run_tracked(_sleep_forever_cmd(marker), new_session=True, timeout=10.0)
        except BaseException as exc:
            outcome["exc"] = exc
        else:
            outcome["exc"] = None

    start = time.monotonic()
    thread = threading.Thread(target=_call, daemon=True)
    thread.start()
    thread.join(timeout=5.0)
    elapsed = time.monotonic() - start

    assert not thread.is_alive(), (
        f"run_tracked was still stuck after {elapsed:.2f}s with the wait lock held"
    )
    assert isinstance(outcome.get("exc"), KeyboardInterrupt)
    # Well under the real deadline (5 s, then a 2 s fallback wait), with
    # room for a slow machine.
    assert elapsed < 3.0, f"run_tracked took {elapsed:.2f}s to return"

    assert "proc" in captured, "the fake _communicate_promptly was never reached"
    assert captured["proc"].returncode is not None, "returncode was never set"
    assert _wait_until_pid_gone(captured["proc"].pid), "the child was never reaped"


def test_run_tracked_cleans_up_when_building_its_own_reader_threads_raises(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The process is already tracked by the time ``run_tracked`` builds
    its own reader threads for ``on_line``/``on_live_chunk`` -- a
    ``threading.Thread(...)`` call failing there (a ``MemoryError``, say;
    the test raises a ``RuntimeError``) must still end with the child
    killed and reaped, the deferred-signal region closed, and the
    original exception propagating, exactly like a failure anywhere
    else in this stretch. The exception is held until the region's
    depth is read, so its frames can't close the region for it."""
    marker = f"cancel893-readerthread-{uuid.uuid4()}"
    captured: dict[str, Any] = {}

    real_isolated_pgid = cancellation._isolated_pgid

    def _capture_pgid(proc: Any) -> Any:
        captured["pid"] = proc.pid
        return real_isolated_pgid(proc)

    monkeypatch.setattr(cancellation, "_isolated_pgid", _capture_pgid)

    real_thread = cancellation.threading.Thread

    def _fake_thread(*args: Any, **kwargs: Any) -> Any:
        if kwargs.get("target") is cancellation._read_lines_promptly:
            raise RuntimeError("no reader thread")
        return real_thread(*args, **kwargs)

    monkeypatch.setattr(cancellation.threading, "Thread", _fake_thread)

    depth_before = cancellation._defer_depth

    try:
        with pytest.raises(RuntimeError, match="no reader thread") as raised:
            run_tracked(
                _sleep_forever_cmd(marker),
                new_session=True,
                timeout=10.0,
                on_line=lambda line: None,
            )
        depth_after = cancellation._defer_depth
        del raised
        assert depth_after == depth_before, (
            "the deferred-signal region was left open after the exception"
        )
        assert "pid" in captured, "the fake _isolated_pgid was never reached"
        assert _wait_until_pid_gone(captured["pid"]), "the child was never reaped"
    finally:
        cancellation._defer_depth = depth_before
        if "pid" in captured:
            try:
                os.killpg(captured["pid"], signal.SIGKILL)
            except OSError:
                pass


def test_an_uncancelled_run_tracked_call_is_unaffected(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """No signal, no injection: `run_tracked`'s own deferred-signal
    region around `Popen()`/`track()` must cost nothing -- same result,
    same quick return, and nothing extra killed."""
    kill_calls: list[Any] = []

    def _track_kill(proc: Any) -> None:
        kill_calls.append(proc)

    monkeypatch.setattr(cancellation, "kill_process_group", _track_kill)
    result = run_tracked([sys.executable, "-c", "print('ok')"])
    assert kill_calls == [], "a successful run_tracked call killed something"
    assert result.stdout == "ok\n"
    assert result.returncode == 0


def test_an_uncancelled_timeout_does_not_sleep_a_poll_slice(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A step that merely times out -- no signal, no cancellation --
    must not wait out a full, fixed poll slice after the kill before
    reaping the process: the cleanup that follows a kill must never call
    `time.sleep` itself, only `proc.wait(timeout=...)`, which returns the
    moment the kernel reaps the child rather than after a fixed slice
    regardless. Counts every long sleep instead of measuring wall time --
    `Popen.wait`'s own internal backoff never sleeps this long on its
    own, so any sleep this long can only be this module's former poll
    loop."""
    long_sleeps: list[float] = []
    real_sleep = time.sleep

    def _tracking_sleep(seconds: float) -> None:
        if seconds >= 0.1:
            long_sleeps.append(seconds)
        real_sleep(seconds)

    monkeypatch.setattr(cancellation.time, "sleep", _tracking_sleep)

    marker = f"cancel893-timeout-{uuid.uuid4()}"
    with pytest.raises(subprocess.TimeoutExpired):
        run_tracked(_sleep_forever_cmd(marker), new_session=True, timeout=0.2)

    assert long_sleeps == [], (
        f"cancellation.py's own cleanup slept a full poll slice after the kill: {long_sleeps}"
    )


def test_a_second_signal_during_the_popen_region_still_exits_at_once(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A second SIGINT/SIGTERM must still take the immediate `os._exit`
    path while the main thread is inside a `deferred_signal_region` --
    the same invariant #555 already established for every use of one.
    This enters a bare region directly rather than calling `run_tracked`,
    since `run_tracked`'s own region is just one more caller of it and
    the invariant does not depend on what that caller is doing inside
    it."""
    from circuitry.cli.interrupts import _make_handler, _SignalCount

    exit_codes: list[int] = []

    def _fake_exit(code: int) -> None:
        exit_codes.append(code)
        raise SystemExit(code)

    monkeypatch.setattr(os, "_exit", _fake_exit)
    handler = _make_handler(KeyboardInterrupt, _SignalCount())

    with pytest.raises(KeyboardInterrupt):
        with cancellation.deferred_signal_region():
            assert handler(signal.SIGINT, None) is None
            with pytest.raises(SystemExit):
                handler(signal.SIGINT, None)

    assert exit_codes == [130]
