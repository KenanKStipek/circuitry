"""Unit tests for `core.cancellation` (#356): the `cleanup()`
suppression scope, its propagation into a worker thread via
`submit_with_context`, and the `armed` gate on starting a tracked child in
its own process group.

These are fast, in-process checks of the mechanism `tests/cli/
test_run_cancel_parallel.py`'s real-subprocess tests exercise end to end —
covering the retry-backoff/slot-wait-style "worker thread polls the token"
shape without a real sleep or a real signal.
"""

from __future__ import annotations

import contextlib
import io
import locale
import logging
import multiprocessing
import os
import signal
import subprocess
import sys
import threading
import time
import uuid
from collections.abc import Iterator
from concurrent.futures import Future, ThreadPoolExecutor
from contextlib import contextmanager
from typing import Any

import pytest
from process_ownership_support import owned

from circuitry.core import cancellation
from circuitry.core.cancellation import (
    CancellationToken,
    OutputNotHandedOver,
    RunCancelledBySignal,
    acquire_promptly,
    as_completed_promptly,
    deferred_signal_region,
    kill_process_group,
    kill_tracked_process,
    poll_promptly,
    run_tracked,
    submit_with_context,
    wait_for_cancelled_branches,
)


class _FakeTrackedProc:
    """Stands in for a `subprocess.Popen` tracked by `CancellationToken` —
    just enough of the interface `kill_process_group`/`track` touch."""

    def __init__(self, pid: int = 4242) -> None:
        self.pid = pid
        self._exited = False
        self.killed = False

    def poll(self) -> int | None:
        return 0 if self._exited else None

    def kill(self) -> None:
        self.killed = True
        self._exited = True


class _FakeMpProcess:
    """Stands in for a `multiprocessing.Process` tracked by
    `CancellationToken.track_process` (#357 follow-up) — just enough of
    the interface `kill_tracked_process`/`track_process` touch."""

    def __init__(self) -> None:
        self._alive = True
        self.killed = False

    def is_alive(self) -> bool:
        return self._alive

    def kill(self) -> None:
        self.killed = True
        self._alive = False


@pytest.fixture
def token() -> CancellationToken:
    """A fresh, already-cancelled token — never the module singleton
    (`get_token()`), so these tests can't leak state into another test
    that happens to run in the same process."""
    t = CancellationToken()
    t.request()
    return t


def test_check_raises_once_cancelled(token: CancellationToken) -> None:
    with pytest.raises(RunCancelledBySignal):
        token.check()


def test_check_does_not_raise_inside_cleanup(token: CancellationToken) -> None:
    with token.cleanup():
        token.check()  # must not raise


def test_check_raises_again_after_cleanup_exits(token: CancellationToken) -> None:
    with token.cleanup():
        token.check()
    with pytest.raises(RunCancelledBySignal):
        token.check()


def test_sleep_or_raise_raises_once_cancelled(token: CancellationToken) -> None:
    with pytest.raises(RunCancelledBySignal):
        token.sleep_or_raise(0)


def test_sleep_or_raise_does_not_raise_inside_cleanup(token: CancellationToken) -> None:
    with token.cleanup():
        token.sleep_or_raise(0)  # must not raise, just a plain (zero) sleep


def test_cleanup_nests(token: CancellationToken) -> None:
    """A `finally:` inside a `finally:` (dynamic-in-dynamic) must not have
    the inner scope's exit re-enable cancellation for the outer one."""
    with token.cleanup():
        with token.cleanup():
            token.check()
        token.check()  # still suppressed — the outer scope is still open
    with pytest.raises(RunCancelledBySignal):
        token.check()


def test_cleanup_suppression_propagates_into_a_worker_thread_via_submit_with_context(
    token: CancellationToken,
) -> None:
    """A nested tree-flow dynamic inside `finally:` submits its branches
    with `submit_with_context` (#356) specifically so this holds \u2014 a bare
    `executor.submit` would not carry the suppression into the new thread
    at all, reintroducing F1 one level down."""

    def poll() -> str:
        token.check()  # would raise on a bare executor.submit
        return "ran"

    with token.cleanup():
        with ThreadPoolExecutor(max_workers=1) as executor:
            # `submit_with_context` asserts its caller already holds a
            # `deferred_signal_region` (#555 follow-up) -- see that
            # function's own docstring for why.
            with deferred_signal_region():
                future = submit_with_context(executor, poll)
            assert future.result() == "ran"


def test_bare_executor_submit_does_not_carry_the_suppression(
    token: CancellationToken,
) -> None:
    """Documents why `submit_with_context` exists at all: contextvars are
    not inherited by a bare `ThreadPoolExecutor.submit` the way they are
    across an ordinary function call on the same thread."""

    def poll() -> None:
        token.check()

    with token.cleanup():
        with ThreadPoolExecutor(max_workers=1) as executor:
            future = executor.submit(poll)
            with pytest.raises(RunCancelledBySignal):
                future.result()


def test_armed_defaults_false_and_toggles() -> None:
    t = CancellationToken()
    assert t.armed is False
    t.arm()
    assert t.armed is True
    t.disarm()
    assert t.armed is False


def test_kill_process_group_kills_only_the_child_when_it_shares_our_own_group(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#357: a child never started with `start_new_session`
    (an unarmed token — the SDK, the MCP server, the REST host, any
    embedder) shares this interpreter's own process group. `killpg` on it
    would SIGKILL this process and its whole group along with the child;
    `kill_process_group` must fall back to killing just the child."""
    proc = _FakeTrackedProc()
    monkeypatch.setattr(os, "getpgid", lambda pid: 777)
    monkeypatch.setattr(os, "getpgrp", lambda: 777)

    def _fail_killpg(pgid: int, sig: int) -> None:
        raise AssertionError("must not killpg our own process group")

    monkeypatch.setattr(os, "killpg", _fail_killpg)

    kill_process_group(proc)  # type: ignore[arg-type]
    assert proc.killed is True


def test_kill_process_group_kills_the_whole_group_when_isolated(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A child started with `start_new_session=True` (armed) is its own
    process-group leader — `kill_process_group` must still killpg it, the
    pre-#357-review behaviour, so a `shell` step's whole subtree dies."""
    proc = _FakeTrackedProc()
    monkeypatch.setattr(os, "getpgid", lambda pid: 999)
    monkeypatch.setattr(os, "getpgrp", lambda: 777)
    killed_groups: list[tuple[int, int]] = []
    monkeypatch.setattr(
        os, "killpg", lambda pgid, sig: killed_groups.append((pgid, sig))
    )

    kill_process_group(proc)  # type: ignore[arg-type]
    assert killed_groups == [(999, signal.SIGKILL)]
    assert proc.killed is False


def test_kill_process_group_ignores_permissionerror_from_killpg(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#385: a repeated
    `killpg` at the same pgid can raise `PermissionError` once the
    group's last live member is a zombie nothing has reaped yet (macOS;
    see `test_killpg_sigkill_raises_permissionerror_on_an_unreaped_zombie_pgid`
    for the real OS-level confirmation) -- not pgid reuse by some
    unrelated process (same-
    user reuse would make `killpg` *succeed*, not raise `EPERM`). Either
    way, this must be swallowed the same way an already-gone group's
    `ProcessLookupError` already is -- this is a best-effort kill, never
    a crash."""
    proc = _FakeTrackedProc()
    monkeypatch.setattr(os, "getpgid", lambda pid: 999)
    monkeypatch.setattr(os, "getpgrp", lambda: 777)

    def _permissionerror_killpg(pgid: int, sig: int) -> None:
        raise PermissionError("not permitted")

    monkeypatch.setattr(os, "killpg", _permissionerror_killpg)

    kill_process_group(proc)  # type: ignore[arg-type] -- must not raise


@pytest.mark.skipif(sys.platform != "darwin", reason="macOS-specific killpg/zombie quirk")
def test_killpg_sigkill_raises_permissionerror_on_an_unreaped_zombie_pgid() -> None:
    """#385: confirms, against the real OS rather than a mock,
    what actually raises the `PermissionError` `kill_process_group`/
    `_repeat_group_kill` swallow -- not pgid reuse by an unrelated
    process (same-user reuse would make `killpg` succeed), but macOS
    itself: a second `killpg(pgid, SIGKILL)` at a pgid whose one member
    the first `SIGKILL` already killed, before anything `wait()`s on it,
    reliably raises `PermissionError`, not `ProcessLookupError`, even
    though the pgid number hasn't gone anywhere and still belongs to
    this same process's own child.
    """
    proc = subprocess.Popen(["sleep", "2"], start_new_session=True)
    pgid = proc.pid
    try:
        os.killpg(pgid, signal.SIGKILL)
        time.sleep(0.05)  # now a zombie -- nothing has called wait() yet
        with pytest.raises(PermissionError):
            os.killpg(pgid, signal.SIGKILL)
    finally:
        proc.wait()


def test_track_kills_a_process_added_after_cancellation_was_already_requested(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#357: `request()` only kills the processes it can already
    see at the moment it's called. A process registered via `track()`
    right after that snapshot must not run unseen to completion —
    `track()` itself must kill it immediately if cancellation is already
    set."""
    token = CancellationToken()
    token.request()
    killed: list[Any] = []
    monkeypatch.setattr(cancellation, "kill_process_group", killed.append)

    proc = _FakeTrackedProc()
    with token.track(proc):
        pass

    assert killed == [proc]


def test_track_does_not_kill_inside_cleanup_even_if_already_cancelled(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A `finally:` block's own subprocess steps (`run_tracked` already
    lets these start via its own `cleanup()` check) must not be killed on
    registration just because the run they're cleaning up from was
    already cancelled."""
    token = CancellationToken()
    token.request()
    killed: list[Any] = []
    monkeypatch.setattr(cancellation, "kill_process_group", killed.append)

    proc = _FakeTrackedProc()
    with token.cleanup():
        with token.track(proc):
            pass

    assert killed == []


def test_request_spares_a_process_registered_during_cleanup(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#796: the first signal a `finally:` step's own tracked process
    sees while it is already running must not kill it -- `request()`
    only ever kills the processes its own snapshot marks `in_cleanup=
    False`, and `track()` records that flag at registration time."""
    token = CancellationToken()
    killed: list[Any] = []
    monkeypatch.setattr(cancellation, "kill_process_group", killed.append)

    proc = _FakeTrackedProc()
    with token.cleanup():
        with token.track(proc):
            token.request()
            assert killed == []


@pytest.fixture
def exit_codes(monkeypatch: pytest.MonkeyPatch) -> list[int]:
    """What `end_process` would have ended this process with."""
    codes: list[int] = []
    monkeypatch.setattr(os, "_exit", codes.append)
    return codes


@pytest.fixture
def ending_token(exit_codes: list[int]) -> Iterator[CancellationToken]:
    """One to call `end_process` on. This process goes on after it, so at the
    end no thread may be left waiting for that end."""
    del exit_codes  # only so that `os._exit` is replaced
    token = CancellationToken()
    yield token
    token.reset()


def test_end_process_kills_a_spared_process_and_every_other(
    monkeypatch: pytest.MonkeyPatch, ending_token: CancellationToken, exit_codes: list[int]
) -> None:
    """#796, #1083: a *second* signal ends a `finally:` step's own process,
    which `request()` spares, and one of the run's body too: the first signal
    may not have got to that one yet."""
    killed: list[Any] = []
    monkeypatch.setattr(cancellation, "kill_process_group", killed.append)

    body, cleaning_up = _FakeTrackedProc(), _FakeTrackedProc()
    with ending_token.track(body):
        with ending_token.cleanup(), ending_token.track(cleaning_up):
            ending_token.end_process(130)
    assert killed == [body, cleaning_up]
    assert exit_codes == [130]


requires_posix = pytest.mark.skipif(
    os.name != "posix", reason="process groups are POSIX-only"
)


@requires_posix
def test_a_step_that_a_second_signal_kills_gets_no_further(
    ending_token: CancellationToken, exit_codes: list[int],
) -> None:
    """The handler kills the step's process and then ends this one. Between
    the two, another thread's step must not go on from its dead process: it
    would record an end, and what comes after it."""
    started, went_on = threading.Event(), threading.Event()

    def step() -> None:
        with ending_token.cleanup():
            proc = subprocess.Popen(["sleep", "60"], start_new_session=True)
            with ending_token.track(proc):
                started.set()
                proc.wait()
        went_on.set()

    thread = threading.Thread(target=step, daemon=True)
    thread.start()
    assert started.wait(10)
    ending_token.end_process(130)
    assert exit_codes == [130]
    assert not went_on.wait(0.5)
    ending_token.reset()  # in place of `os._exit`: this process goes on
    thread.join(10)
    assert went_on.is_set()


def _start_a_sleep(token: CancellationToken) -> tuple[subprocess.Popen[bytes], Any]:
    """Inside `token.starting()`: what `run_tracked` does there. Its caller
    keeps both: a `track` that nobody holds is over."""
    proc = subprocess.Popen(["sleep", "60"], start_new_session=True)
    tracked = token.track(proc)
    tracked.__enter__()
    return proc, tracked


@requires_posix
def test_a_second_signal_waits_for_the_process_that_another_thread_is_starting(
    ending_token: CancellationToken, exit_codes: list[int],
) -> None:
    """#1083: it is in no list yet, so nothing would kill it."""
    is_starting = threading.Event()
    started: list[tuple[subprocess.Popen[bytes], Any]] = []

    def step() -> None:
        with ending_token.starting():
            is_starting.set()
            deadline = time.monotonic() + 30
            while ending_token._ending is None and time.monotonic() < deadline:
                time.sleep(0.001)
            started.append(_start_a_sleep(ending_token))

    thread = threading.Thread(target=step, daemon=True)
    thread.start()
    assert is_starting.wait(10)
    ending_token.end_process(130)
    thread.join(10)
    assert exit_codes == [130]
    assert not _pid_exists(started[0][0].pid)


@requires_posix
def test_a_second_signal_that_interrupts_the_start_of_a_process_ends_it_afterwards(
    ending_token: CancellationToken, exit_codes: list[int],
) -> None:
    """#1083: on the main thread the handler runs in the middle of the start."""
    started: list[tuple[subprocess.Popen[bytes], Any]] = []
    with ending_token.starting():
        ending_token.end_process(130)
        assert exit_codes == []
        started.append(_start_a_sleep(ending_token))
    assert exit_codes == [130]
    assert not _pid_exists(started[0][0].pid)


def test_no_thread_starts_a_process_once_a_second_signal_is_there(
    ending_token: CancellationToken, exit_codes: list[int],
) -> None:
    started = threading.Event()

    def step() -> None:
        with ending_token.starting():
            started.set()

    ending_token.end_process(130)
    thread = threading.Thread(target=step, daemon=True)
    thread.start()
    assert not started.wait(0.3)
    ending_token.reset()  # in place of `os._exit`: this process goes on
    thread.join(10)
    assert started.is_set()


@requires_posix
def test_end_process_kills_what_outlives_the_process_that_started_it(
    ending_token: CancellationToken, exit_codes: list[int],
) -> None:
    proc = subprocess.Popen(
        ["sh", "-c", "sleep 60 >/dev/null & echo $!"],
        stdout=subprocess.PIPE, start_new_session=True,
    )
    with ending_token.track(proc):
        assert proc.stdout is not None
        child = int(proc.stdout.read())
        proc.stdout.close()
        proc.wait()
        ending_token.end_process(130)
    assert exit_codes == [130]
    assert not _pid_exists(child)


def _pid_exists(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def test_cleanup_exit_raises_the_parked_signal_only_once_the_outermost_scope_exits(
    token: CancellationToken,
) -> None:
    """#796: a `finally:` nested inside another one (a dynamic's own
    `finally:` that itself contains a dynamic with its own `finally:`)
    must not let the inner scope's own exit raise a signal parked while
    it ran -- only the outermost `cleanup()` scope's own exit may, once
    every nested `finally:` is actually done."""
    parked = RunCancelledBySignal()
    cancellation.defer_first_signal_exception(parked)
    reached_after_inner_exit = False
    with pytest.raises(RunCancelledBySignal) as exc_info:
        with token.cleanup():
            with token.cleanup():
                pass
            reached_after_inner_exit = True
    assert reached_after_inner_exit, "the inner scope's own exit must not raise"
    assert exc_info.value is parked


def test_kill_tracked_process_kills_by_pid_only() -> None:
    """#357 follow-up: `python_eval`'s sandboxed child shares cof's own
    process group (it is never started with `start_new_session`), so
    unlike `kill_process_group` there is no group-vs-pid branch at all —
    `kill_tracked_process` must always just call `proc.kill()`."""
    proc = _FakeMpProcess()
    kill_tracked_process(proc)  # type: ignore[arg-type]
    assert proc.killed is True


def test_kill_tracked_process_is_a_no_op_once_already_exited() -> None:
    proc = _FakeMpProcess()
    proc.kill()
    assert proc.killed is True
    proc.killed = False  # reset the flag to prove a second kill() isn't called
    kill_tracked_process(proc)  # type: ignore[arg-type]
    assert proc.killed is False


def test_track_process_kills_a_process_added_after_cancellation_was_already_requested() -> None:
    """Mirrors `test_track_kills_a_process_added_after_cancellation_was_
    already_requested` for `track_process`/multiprocessing children."""
    token = CancellationToken()
    token.request()
    proc = _FakeMpProcess()

    with token.track_process(proc):  # type: ignore[arg-type]
        pass

    assert proc.killed is True


def test_track_process_does_not_kill_inside_cleanup_even_if_already_cancelled() -> None:
    token = CancellationToken()
    token.request()
    proc = _FakeMpProcess()

    with token.cleanup():
        with token.track_process(proc):  # type: ignore[arg-type]
            pass

    assert proc.killed is False


def test_request_kills_every_tracked_mp_process() -> None:
    token = CancellationToken()
    proc = _FakeMpProcess()
    with token.track_process(proc):  # type: ignore[arg-type]
        token.request()
        assert proc.killed is True


@pytest.mark.skipif(
    not hasattr(signal, "pthread_kill"), reason="signal.pthread_kill is POSIX-only"
)
def test_as_completed_promptly_notices_a_signal_delivered_to_a_worker_thread() -> None:
    """#385 follow-up: deterministic regression for the real hang the #385
    investigation found underneath the test-timing symptom.

    POSIX may deliver a process-directed signal to any thread that
    doesn't block it, not necessarily the thread actually waiting on it —
    forced here with `signal.pthread_kill` at the worker thread, the same
    way `tests/cli/test_run_sighup.py`'s stuck child's own stack dump
    showed it happening for real (main thread blocked in a lock acquire,
    worker thread blocked in `poll()`). Plain `concurrent.futures.
    as_completed` sits in one unbounded wait the whole time, so the main
    thread never returns from it to run the pending signal handler until
    the future it's waiting on happens to finish on its own —
    `as_completed_promptly` must notice and run it within about one poll
    interval instead.
    """
    worker_tid: dict[str, int] = {}
    worker_ready = threading.Event()
    t0 = time.monotonic()
    interrupted_at: list[float] = []

    def handler(signum: int, frame: Any) -> None:
        interrupted_at.append(time.monotonic() - t0)
        raise KeyboardInterrupt

    def worker() -> str:
        worker_tid["tid"] = threading.get_ident()
        worker_ready.set()
        time.sleep(2.0)
        return "done"

    def deliver() -> None:
        time.sleep(0.3)
        signal.pthread_kill(worker_tid["tid"], signal.SIGUSR1)

    previous = signal.signal(signal.SIGUSR1, handler)
    executor = ThreadPoolExecutor(max_workers=1)
    try:
        future = executor.submit(worker)
        assert worker_ready.wait(timeout=5.0), "worker thread never started"
        threading.Thread(target=deliver, daemon=True).start()

        with pytest.raises(KeyboardInterrupt):
            for _ in as_completed_promptly([future], poll_seconds=0.1):
                pass
    finally:
        executor.shutdown(wait=False, cancel_futures=True)
        signal.signal(signal.SIGUSR1, previous)

    assert interrupted_at, "the signal handler never ran at all"
    assert interrupted_at[0] < 1.0, (
        f"handler ran at {interrupted_at[0]:.2f}s, not within ~1s of the "
        "0.3s delivery -- as_completed_promptly isn't polling the main "
        "thread back in; it waited for the 2s future instead"
    )


@contextmanager
def _sigusr1_raises_keyboard_interrupt() -> Iterator[list[float]]:
    """Installs a SIGUSR1 handler that raises `KeyboardInterrupt` and
    records when it actually ran, relative to this context's own entry --
    shared by every pthread_kill test below (#385 follow-up), which
    otherwise all set up and tear down the identical handler.
    """
    interrupted_at: list[float] = []
    t0 = time.monotonic()

    def handler(signum: int, frame: Any) -> None:
        interrupted_at.append(time.monotonic() - t0)
        raise KeyboardInterrupt

    previous = signal.signal(signal.SIGUSR1, handler)
    try:
        yield interrupted_at
    finally:
        signal.signal(signal.SIGUSR1, previous)


def _deliver_sigusr1_after(tid_holder: dict[str, int], *, delay: float = 0.3) -> None:
    """Starts a daemon thread that force-delivers SIGUSR1 to
    `tid_holder["tid"]` after *delay* -- the same `signal.pthread_kill`
    forced-delivery-to-a-worker-thread shape every test below uses to
    simulate POSIX handing a real signal to a thread other than the one
    actually blocked in the call under test.
    """

    def deliver() -> None:
        time.sleep(delay)
        signal.pthread_kill(tid_holder["tid"], signal.SIGUSR1)

    threading.Thread(target=deliver, daemon=True).start()


@pytest.mark.skipif(
    not hasattr(signal, "pthread_kill"), reason="signal.pthread_kill is POSIX-only"
)
def test_wait_for_cancelled_branches_notices_a_signal_delivered_to_a_worker_thread() -> None:
    """This wait must have no total time limit (issue #385): a fixed
    grace period would let a branch still running once it elapsed outlive
    `cli.interrupts.sigterm_as_interrupt`'s own `token.reset()` and start
    a further effect with nothing left to track or kill it. Only
    `as_completed_promptly`'s own polled wait bounds it, which this proves
    still notices a signal delivered to a worker thread within about one
    poll interval, not the whole branch.
    """
    worker_tid: dict[str, int] = {}
    worker_ready = threading.Event()

    def worker() -> str:
        worker_tid["tid"] = threading.get_ident()
        worker_ready.set()
        time.sleep(2.0)
        return "done"

    executor = ThreadPoolExecutor(max_workers=1)
    try:
        future = executor.submit(worker)
        assert worker_ready.wait(timeout=5.0), "worker thread never started"
        with _sigusr1_raises_keyboard_interrupt() as interrupted_at:
            _deliver_sigusr1_after(worker_tid)
            with pytest.raises(KeyboardInterrupt):
                wait_for_cancelled_branches([future])
    finally:
        executor.shutdown(wait=False, cancel_futures=True)

    assert interrupted_at, "the signal handler never ran at all"
    assert interrupted_at[0] < 1.0, (
        f"handler ran at {interrupted_at[0]:.2f}s, not within ~1s of delivery"
    )


@pytest.mark.skipif(
    not hasattr(signal, "pthread_kill"), reason="signal.pthread_kill is POSIX-only"
)
def test_sleep_or_raise_notices_a_signal_delivered_to_a_worker_thread() -> None:
    """#385 (wider inventory): a retry backoff can run on the
    *main* thread too (a sequential chain's own retry, not just a tree-
    flow worker's) -- the one single `Event.wait(seconds)` this used to do
    for the whole backoff is exactly the kind of blocking call that defers
    a signal delivered to some other thread until it returns on its own.
    """
    worker_tid: dict[str, int] = {}
    worker_ready = threading.Event()

    def worker() -> None:
        worker_tid["tid"] = threading.get_ident()
        worker_ready.set()
        time.sleep(2.0)

    threading.Thread(target=worker, daemon=True).start()
    assert worker_ready.wait(timeout=5.0), "worker thread never started"

    token = CancellationToken()
    with _sigusr1_raises_keyboard_interrupt() as interrupted_at:
        _deliver_sigusr1_after(worker_tid)
        with pytest.raises(KeyboardInterrupt):
            token.sleep_or_raise(2.0)

    assert interrupted_at, "the signal handler never ran at all"
    assert interrupted_at[0] < 1.0, (
        f"handler ran at {interrupted_at[0]:.2f}s, not within ~1s of delivery"
    )


@pytest.mark.skipif(
    not hasattr(signal, "pthread_kill"), reason="signal.pthread_kill is POSIX-only"
)
def test_acquire_promptly_notices_a_signal_delivered_to_a_worker_thread() -> None:
    """#385 (wider inventory): `adapters.cyberdiner`'s own
    `max_in_flight` semaphore wait is untimed and can run on the main
    thread (a plain sequential chain's own model call) -- a slot that
    never frees must still notice a signal delivered elsewhere.
    """
    worker_tid: dict[str, int] = {}
    worker_ready = threading.Event()

    def worker() -> None:
        worker_tid["tid"] = threading.get_ident()
        worker_ready.set()
        time.sleep(2.0)

    threading.Thread(target=worker, daemon=True).start()
    assert worker_ready.wait(timeout=5.0), "worker thread never started"

    sem = threading.Semaphore(0)  # never released -- must still notice promptly
    with _sigusr1_raises_keyboard_interrupt() as interrupted_at:
        _deliver_sigusr1_after(worker_tid)
        with pytest.raises(KeyboardInterrupt):
            acquire_promptly(sem, poll_seconds=0.1)

    assert interrupted_at, "the signal handler never ran at all"
    assert interrupted_at[0] < 1.0, (
        f"handler ran at {interrupted_at[0]:.2f}s, not within ~1s of delivery"
    )


@pytest.mark.skipif(
    not hasattr(signal, "pthread_kill"), reason="signal.pthread_kill is POSIX-only"
)
def test_poll_promptly_notices_a_signal_delivered_to_a_worker_thread() -> None:
    """#385 (wider inventory): `plugins.python_eval`'s own
    `read_conn.poll(wall_seconds)` is bounded by the step's own timeout,
    but that can still be minutes long -- this must still notice a signal
    delivered elsewhere well before the child ever responds.
    """
    worker_tid: dict[str, int] = {}
    worker_ready = threading.Event()

    def worker() -> None:
        worker_tid["tid"] = threading.get_ident()
        worker_ready.set()
        time.sleep(2.0)

    threading.Thread(target=worker, daemon=True).start()
    assert worker_ready.wait(timeout=5.0), "worker thread never started"

    read_conn, write_conn = multiprocessing.Pipe(duplex=False)
    try:
        with _sigusr1_raises_keyboard_interrupt() as interrupted_at:
            _deliver_sigusr1_after(worker_tid)
            with pytest.raises(KeyboardInterrupt):
                poll_promptly(read_conn, 2.0, poll_seconds=0.1)
    finally:
        read_conn.close()
        write_conn.close()

    assert interrupted_at, "the signal handler never ran at all"
    assert interrupted_at[0] < 1.0, (
        f"handler ran at {interrupted_at[0]:.2f}s, not within ~1s of delivery"
    )


@pytest.mark.skipif(
    not hasattr(signal, "pthread_kill"), reason="signal.pthread_kill is POSIX-only"
)
def test_communicate_promptly_notices_a_signal_delivered_to_a_worker_thread() -> None:
    """#385 (wider inventory): `run_tracked`'s own
    `proc.communicate(timeout=timeout)` is bounded only by the step's own
    timeout -- a long curl/ffmpeg call, with a Rich `Live` refresh thread
    alive alongside it -- so this must still notice a signal delivered to
    that other thread well before the child exits on its own.
    """
    worker_tid: dict[str, int] = {}
    worker_ready = threading.Event()

    def worker() -> None:
        worker_tid["tid"] = threading.get_ident()
        worker_ready.set()
        time.sleep(2.0)

    threading.Thread(target=worker, daemon=True).start()
    assert worker_ready.wait(timeout=5.0), "worker thread never started"

    proc = subprocess.Popen(
        [sys.executable, "-c", "import time; time.sleep(5)"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        with _sigusr1_raises_keyboard_interrupt() as interrupted_at:
            _deliver_sigusr1_after(worker_tid)
            with pytest.raises(KeyboardInterrupt):
                cancellation._communicate_promptly(
                    proc, input=None, timeout=5.0, poll_seconds=0.1
                )
    finally:
        proc.kill()
        proc.wait()

    assert interrupted_at, "the signal handler never ran at all"
    assert interrupted_at[0] < 1.0, (
        f"handler ran at {interrupted_at[0]:.2f}s, not within ~1s of delivery"
    )


@pytest.mark.parametrize("armed", [False, True], ids=["unarmed", "armed"])
@pytest.mark.parametrize("timeout", [None, 5.0], ids=["no-step-timeout", "step-timeout"])
def test_communicate_promptly_delivers_all_stdin_across_slices(
    monkeypatch: pytest.MonkeyPatch, timeout: float | None, armed: bool
) -> None:
    """#385: a regression in `_communicate_promptly` passed
    *input* to `proc.communicate()` only on its very first retry slice,
    `None` on every one after. That loses input, not just the retry
    itself: CPython 3.11's POSIX `Popen._communicate` registers `stdin`
    for writing only `if self.stdin and input`, and closes it only `if
    not self._communication_started` -- both gates true on the first
    call alone. Any input not fully written inside that first ~0.2s slice
    was then never resumed, and stdin was never closed, so a child that
    read stdin after that slice waited for EOF until the step's own
    timeout, or forever with none. A helper thread now owns writing and
    closing stdin on its own, independent of `communicate`'s slicing --
    this drives `run_tracked` itself (not just the helper in isolation)
    with input well past any pipe buffer and a child that reads late,
    with and without a step timeout, and whether `CancellationToken` is
    armed (its own process group) or not.
    """
    token = CancellationToken()
    if armed:
        token.arm()
    monkeypatch.setattr(cancellation, "_token", token)

    data = "x" * (1024 * 1024)
    result = run_tracked(
        [
            sys.executable,
            "-c",
            "import sys, time; time.sleep(0.5); print(len(sys.stdin.read()))",
        ],
        input=data,
        timeout=timeout,
    )
    assert result.returncode == 0
    assert result.stdout.strip() == str(len(data)), (
        "child did not receive the full input -- stdin was never resumed/closed "
        "after the first retry slice"
    )


def test_run_tracked_unicode_encode_error_in_stdin_fails_the_step() -> None:
    """#385: the stdin writer thread must encode in the
    *calling* thread, not its own -- a lone surrogate (or any character
    the stdin encoding can't represent) used to raise `UnicodeEncodeError`
    inside `communicate()` itself and fail the step; writing straight to
    the `TextIOWrapper` from the writer thread instead let that exception
    escape only into the thread's own excepthook, so the step saw nothing
    but EOF on the child's stdin. Encoding before the thread starts means
    this still raises synchronously out of `run_tracked`.
    """
    with pytest.raises(UnicodeEncodeError):
        run_tracked([sys.executable, "-c", "import sys; sys.stdin.read()"], input="\udcff")


def test_run_tracked_writer_thread_handles_bytes_input() -> None:
    """#385 (test tidiness): the writer thread's `text=False`
    path -- `stdin` is already a raw byte stream with no `.buffer` to
    unwrap, and *input* is already `bytes`, not `str` to encode."""
    result = run_tracked(
        [sys.executable, "-c", "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())"],
        text=False,
        input=b"raw bytes\x00\xff",
    )
    assert result.stdout == b"raw bytes\x00\xff"


def test_run_tracked_writer_thread_handles_empty_input() -> None:
    """#385 (test tidiness): `input=\"\"` closes stdin at once,
    the same as before the writer thread existed -- the child must see
    immediate EOF, not hang waiting for input that will never arrive."""
    result = run_tracked(
        [sys.executable, "-c", "import sys; print(repr(sys.stdin.read()))"],
        input="",
        timeout=10.0,
    )
    assert result.returncode == 0
    assert result.stdout.strip() == "''"


def test_run_tracked_writer_thread_child_never_reads_stdin() -> None:
    """#385 (test tidiness): a child that exits without ever
    reading its stdin must not hang `run_tracked` -- the writer thread's
    own write gets `BrokenPipeError` once the child's read end closes,
    and that is swallowed, not raised into the main thread."""
    result = run_tracked(
        [sys.executable, "-c", "pass"],
        input="x" * (1024 * 1024),
        timeout=10.0,
    )
    assert result.returncode == 0


def test_communicate_promptly_stdin_wrapper_finalizer_does_not_block_the_main_thread() -> None:
    """A #385 regression (07c754d): `_communicate_promptly` handed
    the writer thread only `stdin.buffer`, keeping no reference to the
    `TextIOWrapper` itself alive past this function's own return.
    CPython garbage collects it almost at once -- its finalizer still
    calls `close()`, which flushes *and closes the buffer it wraps* even
    though nothing was ever written through the wrapper itself, on
    *this*, the main thread. That flush blocks for as long as the
    writer thread's own in-flight `write()` holds the buffer's internal
    lock, in C, where no pending signal is ever checked.

    Reproduced with a direct child that never reads its own stdin but
    spawns a grandchild which inherits that same stdin and outlives the
    direct child -- the pipe's read end stays open (so the writer
    thread's `write()` stays blocked on a full pipe) for as long as the
    grandchild lives, well past `_communicate_promptly`'s own return.
    Measured at ~6s before the fix (`stdin.detach()` instead of a plain
    `.buffer` read), ~0.03s after.
    """
    # A token unique to this test run, carried in the grandchild's own
    # argv (#561): its pid is captured well before the kill below, long
    # enough after that an unrelated process could since have reused it.
    token = uuid.uuid4().hex
    grandchild_pid: int | None = None
    try:
        direct_child_script = (
            "import subprocess, sys\n"
            "gc = subprocess.Popen(\n"
            f"    [sys.executable, '-c', 'import time; time.sleep(90)', {token!r}],\n"
            "    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,\n"
            ")\n"
            "print(gc.pid)\n"
            "sys.stdout.flush()\n"
        )
        proc = subprocess.Popen(
            [sys.executable, "-c", direct_child_script],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        t0 = time.monotonic()
        out, _err = cancellation._communicate_promptly(
            proc, input="x" * (2 * 1024 * 1024), timeout=60.0
        )
        elapsed = time.monotonic() - t0
        grandchild_pid = int(out.strip())
        assert elapsed < 30.0, (
            f"_communicate_promptly took {elapsed:.2f}s -- the stdin "
            "TextIOWrapper's own finalizer blocked the main thread "
            "flushing/closing a buffer the writer thread still owned"
        )
    finally:
        if grandchild_pid is not None and owned(grandchild_pid, (token,), by="pid"):
            try:
                os.kill(grandchild_pid, signal.SIGKILL)
            except OSError:
                pass


def test_communicate_promptly_does_not_repeat_the_group_kill_during_cleanup(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#385 (test tidiness): cancellation can be set while a
    `finally:` step's own subprocess call runs inside `token.cleanup()`
    -- that must not trigger the repeat kill either, the same gate
    `_communicate_promptly` already applies to its *first* kill via
    `run_tracked`'s own `except BaseException` (#356), covered here
    directly at `_communicate_promptly` instead."""
    token = CancellationToken()
    token.request()
    monkeypatch.setattr(cancellation, "_token", token)

    killpg_calls: list[tuple[int, int]] = []
    monkeypatch.setattr(
        os, "killpg", lambda pgid, sig: killpg_calls.append((pgid, sig))
    )

    class _FakeProc:
        pid = 4242

        def __init__(self) -> None:
            self.calls = 0
            self.args = ["x"]

        def communicate(
            self, input: Any = None, timeout: float | None = None
        ) -> tuple[str, str]:
            self.calls += 1
            if self.calls < 3:
                raise subprocess.TimeoutExpired(self.args, timeout or 0.0)
            return "out", "err"

    proc = _FakeProc()
    with token.cleanup():
        result = cancellation._communicate_promptly(
            proc, input=None, timeout=None, pgid=777, poll_seconds=0.01  # type: ignore[arg-type]
        )
    assert result == ("out", "err")
    assert killpg_calls == []


def test_communicate_promptly_cancellation_while_writing_kills_without_hanging(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#385: input large enough that the writer thread is still
    blocked on a full pipe -- because the child never reads it -- when
    cancellation lands (the same `CancellationToken.request()` a real
    SIGINT/SIGTERM handler calls, killing every tracked process group).
    `run_tracked` must still return promptly once the kill lands, not
    hang on the stdin write.
    """
    token = CancellationToken()
    token.arm()
    monkeypatch.setattr(cancellation, "_token", token)

    def cancel_shortly() -> None:
        time.sleep(0.3)
        token.request()

    threading.Thread(target=cancel_shortly, daemon=True).start()

    t0 = time.monotonic()
    result = run_tracked(
        [sys.executable, "-c", "import time; time.sleep(120)"],
        input="x" * (16 * 1024 * 1024),
        timeout=None,
    )
    elapsed = time.monotonic() - t0

    assert elapsed < 30.0, f"run_tracked took {elapsed:.1f}s -- it hung on the write"
    assert result.returncode != 0, "the child was killed; it cannot have exited 0"


def test_run_tracked_on_line_sees_every_line_streamed_before_a_mid_call_cancellation(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """``on_line`` (#636) changes nothing else about ``run_tracked``'s own
    cancellation handling: the poll cadence, the repeat process-group kill
    and the fact that ``run_tracked`` itself returns rather than raising are
    all unchanged. Cancellation requested from inside ``on_line`` -- the
    reader thread, not the main thread -- kills the process the same way
    ``request()`` called from anywhere else does, and every line the child
    printed before that already reached ``on_line``.
    """
    token = CancellationToken()
    token.arm()
    monkeypatch.setattr(cancellation, "_token", token)
    lines: list[str] = []

    def _on_line(line: str) -> None:
        lines.append(line)
        if len(lines) == 2:
            token.request()

    script = (
        "import sys, time\n"
        "for i in range(2):\n"
        "    print(f'line-{i}', flush=True)\n"
        "    time.sleep(0.1)\n"
        "time.sleep(120)\n"
    )
    t0 = time.monotonic()
    result = run_tracked(
        [sys.executable, "-c", script], on_line=_on_line, new_session=True, timeout=None
    )
    elapsed = time.monotonic() - t0

    assert lines == ["line-0", "line-1"]
    assert elapsed < 30.0, f"run_tracked took {elapsed:.1f}s -- the kill didn't land promptly"
    assert result.returncode != 0, "the child was killed; it cannot have exited 0"
    assert result.stdout == "line-0\nline-1\n"


def test_run_tracked_on_line_failure_does_not_stop_draining_stdout(
    caplog: pytest.LogCaptureFixture,
) -> None:
    """A failing on_line (a disk-full transcript append, say) must never
    corrupt the call it's attached to: the reader keeps draining every
    remaining line into `lines` exactly as if on_line were never passed,
    so the end-of-turn parse still gets the full output rather than
    EPIPE/SIGPIPE from an undrained pipe (#636 follow-up).
    """
    calls = 0

    def _on_line(line: str) -> None:
        nonlocal calls
        calls += 1
        if calls == 1:
            raise ValueError("boom")

    script = "for i in range(5): print('line-%d' % i)"
    with caplog.at_level(logging.ERROR, logger="circuitry.core.cancellation"):
        result = run_tracked([sys.executable, "-c", script], on_line=_on_line, timeout=5.0)

    assert result.returncode == 0
    assert result.stdout == "line-0\nline-1\nline-2\nline-3\nline-4\n"
    # Only the first line's failure is ever logged -- on_line is never
    # called again for the rest of this stream, so `calls` stays 1.
    assert calls == 1
    assert any("on_line" in record.message for record in caplog.records)


def test_run_tracked_on_line_lagging_past_5s_still_drains_fully_when_time_remains() -> None:
    """The initial 5s join for the ``on_line`` reader thread is only a
    first bound: a reader still draining already-printed output past it
    -- a slow synchronous ``on_line`` callback, not a child that kept the
    pipe open -- gets the rest of this call's own timeout too, rather
    than ``run_tracked`` returning with the lines collected so far and
    silently cutting the output short (#856).
    """

    def _on_line(line: str) -> None:
        if line == "line-0":
            # Long enough to be still running five seconds after the
            # process has exited, however late on a busy machine that is.
            time.sleep(9.0)

    script = "for i in range(3): print('line-%d' % i)"
    t0 = time.monotonic()
    result = run_tracked([sys.executable, "-c", script], on_line=_on_line, timeout=120.0)
    elapsed = time.monotonic() - t0

    assert result.stdout == "line-0\nline-1\nline-2\n"
    assert elapsed < 90.0, f"run_tracked took {elapsed:.1f}s -- it waited out the full timeout"


def test_run_tracked_on_line_never_waits_for_a_slow_callback_once_cancelled(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Once cancellation is requested, ``run_tracked`` waits for the
    ``on_line`` reader no longer than the few seconds every reader gets to
    reach EOF, however long ``on_line`` itself is taking -- whether the
    request lands before the process has exited or after.
    """
    token = CancellationToken()
    token.arm()
    monkeypatch.setattr(cancellation, "_token", token)
    release = threading.Event()

    def _on_line(line: str) -> None:
        if line == "line-0":
            token.request()
            release.wait(120.0)

    script = "for i in range(3): print('line-%d' % i, flush=True)"
    t0 = time.monotonic()
    try:
        run_tracked([sys.executable, "-c", script], on_line=_on_line, new_session=True, timeout=None)
        elapsed = time.monotonic() - t0
    finally:
        release.set()

    assert elapsed < 60.0, f"run_tracked took {elapsed:.1f}s -- it waited for on_line after the cancellation"


def test_run_tracked_on_line_still_drains_fully_inside_a_finally_blocks_cleanup(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A step that runs inside a ``finally:`` block's own cleanup after the
    run was cancelled runs to completion, and that includes its output: a
    slow ``on_line`` there is waited for exactly as in a run that was never
    cancelled.
    """
    token = CancellationToken()
    token.arm()
    monkeypatch.setattr(cancellation, "_token", token)
    token.request()

    def _on_line(line: str) -> None:
        if line == "line-0":
            # Long enough to be still running five seconds after the
            # process has exited, however late on a busy machine that is.
            time.sleep(9.0)

    script = "for i in range(3): print('line-%d' % i, flush=True)"
    with token.cleanup():
        result = run_tracked(
            [sys.executable, "-c", script], on_line=_on_line, new_session=True, timeout=40.0
        )

    assert result.returncode == 0
    assert result.stdout == "line-0\nline-1\nline-2\n"


def test_run_tracked_on_line_still_inside_the_callback_at_the_deadline_is_a_timeout() -> None:
    """The process exits in time, but ``on_line`` is still busy with its
    output when the call's own timeout runs out: that is a timeout of its
    own kind (a ``subprocess.TimeoutExpired`` all the same), never the
    lines read so far returned as if they were the whole output.
    """
    release = threading.Event()

    def _on_line(line: str) -> None:
        if line == "line-0":
            release.wait(120.0)

    script = "for i in range(3): print('line-%d' % i, flush=True)"
    t0 = time.monotonic()
    try:
        with pytest.raises(OutputNotHandedOver):
            run_tracked([sys.executable, "-c", script], on_line=_on_line, timeout=7.0)
        elapsed = time.monotonic() - t0
    finally:
        release.set()

    assert elapsed < 60.0, f"run_tracked took {elapsed:.1f}s -- it waited for on_line past the deadline"


def test_run_tracked_on_line_does_not_wait_for_a_pipe_something_else_keeps_writing_to() -> None:
    """A command that exits cleanly but leaves a background process that
    keeps printing to its stdout: the lines keep coming, but none of them
    is the command's own output. ``run_tracked`` returns a few seconds
    after the exit all the same.
    """
    script = (
        "import subprocess, sys\n"
        "chatter = 'import sys, time\\nfor i in range(400):\\n    print(\"later %d\" % i, flush=True)\\n    time.sleep(0.3)\\n'\n"
        "child = subprocess.Popen([sys.executable, '-c', chatter],"
        " start_new_session=True, stderr=subprocess.DEVNULL)\n"
        "print('holder %d' % child.pid, flush=True)\n"
        "print('done', flush=True)\n"
    )
    seen: list[str] = []
    t0 = time.monotonic()
    try:
        result = run_tracked([sys.executable, "-c", script], on_line=seen.append, timeout=150.0)
        elapsed = time.monotonic() - t0
        assert result.returncode == 0
        assert "done\n" in result.stdout
        assert elapsed < 60.0, f"run_tracked took {elapsed:.1f}s -- it waited on the background process"
    finally:
        holder = next((line for line in seen if line.startswith("holder ")), None)
        if holder is not None:
            try:
                os.kill(int(holder.split()[1]), signal.SIGKILL)
            except ProcessLookupError:
                pass


@pytest.mark.skipif(os.name != "posix", reason="the pipe can only be asked what it holds on POSIX")
def test_run_tracked_on_line_slower_than_a_background_writer_still_returns_the_output() -> None:
    """A command that exits cleanly but leaves a background process printing
    to its stdout faster than ``on_line`` handles a line: the reader never
    runs out of lines, and is inside ``on_line`` nearly all the time. The
    command's own output is complete all the same, so ``run_tracked``
    returns it a few seconds after the exit -- it neither waits out its
    timeout nor reports one.
    """
    script = (
        "import subprocess, sys\n"
        "chatter = 'import sys, time\\nfor i in range(9000):\\n    print(\"later %d\" % i, flush=True)\\n    time.sleep(0.02)\\n'\n"
        "child = subprocess.Popen([sys.executable, '-c', chatter],"
        " start_new_session=True, stderr=subprocess.DEVNULL)\n"
        "print('holder %d' % child.pid, flush=True)\n"
        "for i in range(5): print('own %d' % i, flush=True)\n"
        "print('done', flush=True)\n"
    )
    seen: list[str] = []

    def _on_line(line: str) -> None:
        seen.append(line)
        time.sleep(0.03)

    t0 = time.monotonic()
    try:
        result = run_tracked([sys.executable, "-c", script], on_line=_on_line, timeout=150.0)
        elapsed = time.monotonic() - t0
        own = [line for line in result.stdout.splitlines() if not line.startswith("later ")]
        assert result.returncode == 0
        assert own[1:] == ["own 0", "own 1", "own 2", "own 3", "own 4", "done"]
        assert elapsed < 60.0, f"run_tracked took {elapsed:.1f}s -- it waited on the background process"
    finally:
        holder = next((line for line in seen if line.startswith("holder ")), None)
        if holder is not None:
            try:
                os.kill(int(holder.split()[1]), signal.SIGKILL)
            except ProcessLookupError:
                pass


@pytest.mark.skipif(os.name != "posix", reason="the pipe can only be asked what it holds on POSIX")
def test_counting_pipe_is_drained_once_the_stream_goes_on_past_the_processs_own_output() -> None:
    """``_CountingPipe`` says ``drained`` when a raw read that starts after
    everything the pipe can still hold of the process's own output
    returns more data -- never before that, and never while ``exit_seen``
    is unset.
    """
    read_fd, write_fd = os.pipe()
    pipe = cancellation._CountingPipe(read_fd)
    reader = io.BufferedReader(pipe)
    try:
        os.write(write_fd, b"one\ntwo\n")
        assert reader.readline() == b"one\n"
        assert (pipe.bytes_read, pipe.drained) == (8, False)

        # "two" is already in the buffered layer: no raw read, nothing decided.
        pipe.exit_seen = True
        assert reader.readline() == b"two\n"
        assert (pipe.own_total, pipe.drained) == (None, False)

        # The next raw read finds 6 more bytes in the pipe. Nobody noted
        # what the pipe held at the exit, so they count as the process's own.
        os.write(write_fd, b"three\n")
        assert reader.readline() == b"three\n"
        assert (pipe.own_total, pipe.bytes_read, pipe.drained) == (14, 14, False)

        # Whatever arrives now is somebody else's: the read that fetches it
        # started with everything of the process's own handed on.
        os.write(write_fd, b"later\n")
        assert reader.readline() == b"later\n"
        assert pipe.drained is True
    finally:
        os.close(write_fd)
        reader.close()


@pytest.mark.skipif(os.name != "posix", reason="the pipe can only be asked what it holds on POSIX")
def test_counting_pipe_counts_only_what_the_pipe_held_at_the_exit_as_the_processs_own() -> None:
    """Bytes that arrive after the exit are somebody else's, however long
    the reader takes to come back for them.
    """
    read_fd, write_fd = os.pipe()
    pipe = cancellation._CountingPipe(read_fd)
    reader = io.BufferedReader(pipe)
    try:
        os.write(write_fd, b"one\n")
        assert reader.readline() == b"one\n"

        # The process exits with the pipe empty; a writer that is left fills it.
        pipe.pending_at_exit = 0
        pipe.exit_seen = True
        os.write(write_fd, b"later\n" * 50)
        assert reader.readline() == b"later\n"
        assert (pipe.own_total, pipe.drained) == (4, True)
    finally:
        os.close(write_fd)
        reader.close()


@pytest.mark.skipif(os.name != "posix", reason="the pipe can only be asked what it holds on POSIX")
def test_counting_pipe_is_not_drained_by_the_end_of_the_stream() -> None:
    """A last line with no newline is only handed on once the stream ends:
    the read that finds the end says nothing about ``drained``, so the
    reader is waited for until it has handed that line on.
    """
    read_fd, write_fd = os.pipe()
    pipe = cancellation._CountingPipe(read_fd)
    reader = io.BufferedReader(pipe)
    try:
        os.write(write_fd, b"one\nlast")
        os.close(write_fd)
        write_fd = -1
        assert reader.readline() == b"one\n"
        pipe.pending_at_exit = 0
        pipe.exit_seen = True
        assert reader.readline() == b"last"
        assert (pipe.own_total, pipe.bytes_read, pipe.drained) == (8, 8, False)
    finally:
        if write_fd != -1:
            os.close(write_fd)
        reader.close()


def test_run_tracked_on_line_waits_for_a_last_line_that_has_no_newline() -> None:
    """The process's last line has no newline, so the reader gets it only
    at the end of the stream -- here long after the process has exited,
    because ``on_line`` is slow. ``run_tracked`` returns that line too, and
    only once ``on_line`` has returned for it.
    """
    finished: list[str] = []

    def _on_line(line: str) -> None:
        # The first call is still running five seconds after the process
        # has exited, however late on a busy machine that is.
        time.sleep(9.0 if line == "first" else 2.0)
        finished.append(line)

    script = "import sys; sys.stdout.write('first\\nlast'); sys.stdout.flush()"
    result = run_tracked([sys.executable, "-c", script], on_line=_on_line, timeout=60.0)

    assert result.stdout == "first\nlast"
    assert finished == ["first", "last"]


def test_counting_pipe_decides_nothing_before_the_exit_is_seen() -> None:
    read_fd, write_fd = os.pipe()
    pipe = cancellation._CountingPipe(read_fd)
    reader = io.BufferedReader(pipe)
    try:
        os.write(write_fd, b"one\n")
        assert reader.readline() == b"one\n"
        os.write(write_fd, b"two\n")
        assert reader.readline() == b"two\n"
        os.close(write_fd)
        write_fd = -1
        assert reader.readline() == b""
        assert (pipe.bytes_read, pipe.own_total, pipe.drained) == (8, None, False)
    finally:
        if write_fd != -1:
            os.close(write_fd)
        reader.close()


@pytest.mark.skipif(os.name != "posix", reason="the stream is only rebuilt on POSIX")
@pytest.mark.skipif(
    locale.getpreferredencoding(False).lower().replace("-", "") != "utf8",
    reason="the child's bytes are UTF-8",
)
def test_run_tracked_on_line_reads_text_through_the_counting_pipe_unchanged() -> None:
    """The stream ``on_line``'s reader reads through is rebuilt on a counting
    pipe: the decoding and the newline translation are what a plain
    ``subprocess.run(text=True)`` gives, and a line ends at a newline only.
    """
    script = (
        "import sys\n"
        "sys.stdout.buffer.write("
        "'caf\\u00e9 \\u2028 one \\u2029 two \\u0085 three\\r\\nfour\\rfive\\n'"
        ".encode('utf-8'))\n"
    )
    seen: list[str] = []
    result = run_tracked([sys.executable, "-c", script], on_line=seen.append, timeout=20.0)
    plain = subprocess.run(
        [sys.executable, "-c", script], capture_output=True, text=True, timeout=20.0, check=False
    )

    assert plain.stdout == "caf\u00e9 \u2028 one \u2029 two \u0085 three\nfour\nfive\n"
    assert result.stdout == plain.stdout
    assert seen == ["caf\u00e9 \u2028 one \u2029 two \u0085 three", "four", "five"]


def test_run_tracked_on_line_does_not_wait_for_a_pipe_something_else_keeps_open() -> None:
    """A command that exits cleanly but leaves a background process holding
    its stdout (and only its stdout) open: the ``on_line`` reader never
    sees EOF. ``run_tracked`` returns the output a few seconds after the
    exit and never waits out the rest of its own timeout for a reader that
    is doing nothing.
    """
    script = (
        "import subprocess, sys\n"
        "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(120)'],"
        " start_new_session=True, stderr=subprocess.DEVNULL)\n"
        "print('holder %d' % child.pid, flush=True)\n"
        "print('done', flush=True)\n"
    )
    seen: list[str] = []
    holder_pid: int | None = None
    t0 = time.monotonic()
    try:
        result = run_tracked([sys.executable, "-c", script], on_line=seen.append, timeout=150.0)
        elapsed = time.monotonic() - t0
        for line in seen:
            if line.startswith("holder "):
                holder_pid = int(line.split()[1])
        assert result.returncode == 0
        assert result.stdout.endswith("done\n")
        assert elapsed < 60.0, f"run_tracked took {elapsed:.1f}s -- it waited on the held-open pipe"
    finally:
        for line in seen:
            if line.startswith("holder "):
                holder_pid = int(line.split()[1])
        if holder_pid is not None:
            try:
                os.kill(holder_pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def test_run_tracked_decode_error_mid_stream_drains_to_eof_then_fails(
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Invalid UTF-8 mid-stream with `text=True` (a `UnicodeDecodeError`, a
    `ValueError`) must fail this call loudly, the same as a plain
    `communicate()` always has for the same bytes -- not end the reader
    silently, close stdout while the child is still writing to it, and
    return truncated output with no error at all (issue #636). The child
    here writes several megabytes after the bad bytes -- more than any
    pipe buffer holds -- so if the reader stopped draining instead of
    falling back to the raw byte stream underneath, the child would block
    on a full pipe until this call's own timeout instead of exiting on its
    own well before it.
    """
    lines: list[str] = []
    script = (
        "import sys, time\n"
        "buf = sys.stdout.buffer\n"
        "buf.write(b'line-0\\n'); buf.flush()\n"
        "time.sleep(0.3)\n"
        "buf.write(b'\\xff\\xfe\\n'); buf.flush()\n"
        "time.sleep(0.3)\n"
        "chunk = b'x' * 65536 + b'\\n'\n"
        "for _ in range(64):\n"
        "    buf.write(chunk)\n"
        "    buf.flush()\n"
    )
    t0 = time.monotonic()
    with caplog.at_level(logging.ERROR, logger="circuitry.core.cancellation"):
        with pytest.raises(UnicodeDecodeError):
            run_tracked(
                [sys.executable, "-c", script], on_line=lines.append, timeout=120.0
            )
    elapsed = time.monotonic() - t0

    assert lines == ["line-0"]
    assert elapsed < 60.0, (
        f"run_tracked took {elapsed:.1f}s -- stdout wasn't drained past the decode "
        "error, so the child blocked on a full pipe until the timeout"
    )


@pytest.mark.parametrize(
    "write",
    [
        pytest.param(
            "sys.stdout.write('line one\\r\\nline two\\r\\n')",
            id="crlf",
        ),
        pytest.param(
            "sys.stdout.write('a\\rb\\rc\\n')",
            id="lone-cr",
        ),
        pytest.param(
            "import time\n"
            "sys.stdout.write('line one\\r'); sys.stdout.flush()\n"
            "time.sleep(0.3)\n"
            "sys.stdout.write('\\nline two\\r\\n')",
            id="crlf-split-across-writes",
        ),
    ],
)
def test_run_tracked_on_live_chunk_matches_a_plain_text_run_including_crlf(
    write: str,
) -> None:
    """``on_live_chunk`` (#741) must never change the final ``stdout`` a
    plain ``subprocess.run(text=True)`` would have produced: CRLF and a
    lone CR are both translated to LF by the pipe's own ``TextIOWrapper``
    (``newline=None``, the default for ``text=True``) whether or not a
    live tail is also reading it, and a ``\\r\\n`` split across two
    separate writes (so across two separate reads on this end) is still
    translated correctly either way. An earlier version of this read raw
    bytes off the pipe's own underlying buffer instead of through its
    ``TextIOWrapper``, which skipped that translation and left CRLF in
    the final text a plain run never would have (caught by a conformance
    case, ``c-shell-crlf``, going stale).
    """
    script = f"import sys\n{write}\n"
    cmd = [sys.executable, "-c", script]
    baseline = subprocess.run(cmd, capture_output=True, text=True, check=False)
    chunks: list[tuple[str, bytes]] = []
    mine = run_tracked(cmd, on_live_chunk=lambda stream, data: chunks.append((stream, data)))
    assert mine.stdout == baseline.stdout
    assert chunks, "on_live_chunk was never called"
    assert all(stream == "stdout" for stream, _ in chunks)


def test_run_tracked_reader_thread_start_failure_does_not_leave_a_zombie(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The reader thread is started inside `with proc, token.track(proc):`'s
    own `try:` (issue #636), not before it -- so a failed `Thread.start()`
    there still reaches this `with` block's own cleanup (`Popen.__exit__`
    calls `self.wait()`), reaping the child instead of leaving it a zombie
    nothing ever waits on.
    """
    marker = f"run-tracked-thread-start-fail-{uuid.uuid4()}"

    def _failing_start(self: threading.Thread) -> None:
        raise RuntimeError("boom")

    monkeypatch.setattr(threading.Thread, "start", _failing_start)
    script = f"print({marker!r})"
    with pytest.raises(RuntimeError, match="boom"):
        run_tracked(
            [sys.executable, "-c", script], on_line=lambda _line: None, timeout=5.0
        )

    deadline = time.monotonic() + 30.0
    zombie = True
    while time.monotonic() < deadline:
        out = subprocess.run(
            ["ps", "-ww", "-eo", "stat,command"], capture_output=True, text=True, check=False
        ).stdout
        zombie = any(
            line.split(None, 1)[0].startswith("Z") and marker in line
            for line in out.splitlines()
        )
        if not zombie:
            break
        time.sleep(0.1)
    assert not zombie, "the child was never reaped -- Thread.start() failing orphaned it"


def test_communicate_promptly_step_timeout_while_writing_does_not_hang(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#385: the step's own timeout fires while the writer thread
    is still blocked on a full pipe (the child never reads it). The
    timeout must still raise promptly -- `_communicate_promptly` cannot
    join that thread unconditionally, or an unread child turns the step's
    own timeout into the same unbounded wait this fix exists to close.
    """
    token = CancellationToken()
    token.arm()
    monkeypatch.setattr(cancellation, "_token", token)

    t0 = time.monotonic()
    with pytest.raises(subprocess.TimeoutExpired):
        run_tracked(
            [sys.executable, "-c", "import time; time.sleep(120)"],
            input="x" * (16 * 1024 * 1024),
            timeout=0.5,
        )
    elapsed = time.monotonic() - t0

    assert elapsed < 30.0, f"run_tracked took {elapsed:.1f}s -- the timeout itself hung"


def test_communicate_promptly_repeats_the_group_kill_while_cancelled(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#385: a real production race, not just a quirk of the CLI
    signal tests' own scripts -- any `bash -c "a; b"` step can lose it,
    since macOS's /bin/bash (3.2) forks a *child* process to run a
    non-tail command like `b` rather than exec'ing into it. A single
    `killpg` sent from the signal handler the instant cancellation is
    requested can land in the narrow window between that `fork()` and
    the new child actually joining the group, so the escaped child
    survives it -- `_communicate_promptly` must keep repeating the same
    `killpg` on every slice while cancellation stays set, until
    `communicate()` finally sees EOF.
    """
    token = CancellationToken()
    token.request()
    monkeypatch.setattr(cancellation, "_token", token)

    killpg_calls: list[tuple[int, int]] = []
    monkeypatch.setattr(
        os, "killpg", lambda pgid, sig: killpg_calls.append((pgid, sig))
    )

    class _FakeProc:
        pid = 4242

        def __init__(self) -> None:
            self.calls = 0
            self.args = ["x"]

        def communicate(
            self, input: Any = None, timeout: float | None = None
        ) -> tuple[str, str]:
            self.calls += 1
            if self.calls < 3:
                raise subprocess.TimeoutExpired(self.args, timeout or 0.0)
            return "out", "err"

    proc = _FakeProc()
    result = cancellation._communicate_promptly(
        proc, input=None, timeout=None, pgid=777, poll_seconds=0.01  # type: ignore[arg-type]
    )
    assert result == ("out", "err")
    assert proc.calls == 3
    assert killpg_calls == [(777, signal.SIGKILL), (777, signal.SIGKILL)]


def test_communicate_promptly_does_not_repeat_the_group_kill_when_not_cancelled(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The repeat kill above is gated on cancellation actually being
    requested -- an ordinary step timeout retry loop (no cancellation at
    all) must never call `killpg` on its own account."""
    token = CancellationToken()
    monkeypatch.setattr(cancellation, "_token", token)

    killpg_calls: list[tuple[int, int]] = []
    monkeypatch.setattr(
        os, "killpg", lambda pgid, sig: killpg_calls.append((pgid, sig))
    )

    class _FakeProc:
        pid = 4242

        def __init__(self) -> None:
            self.calls = 0
            self.args = ["x"]

        def communicate(
            self, input: Any = None, timeout: float | None = None
        ) -> tuple[str, str]:
            self.calls += 1
            if self.calls < 3:
                raise subprocess.TimeoutExpired(self.args, timeout or 0.0)
            return "out", "err"

    proc = _FakeProc()
    result = cancellation._communicate_promptly(
        proc, input=None, timeout=None, pgid=777, poll_seconds=0.01  # type: ignore[arg-type]
    )
    assert result == ("out", "err")
    assert killpg_calls == []


def test_communicate_promptly_stops_repeating_the_group_kill_once_the_group_is_gone(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#411: the leader can exit (and get reaped) on its own just before
    the signal arrives, so `CancellationToken.request()`'s own
    `kill_process_group` finds it already gone and sends no `killpg` at
    all -- the repeat loop here then sends the *first* `killpg` for this
    pgid, which raises `ProcessLookupError` (the group is genuinely
    empty by then). A process outside the group still holds the step's
    pipe open regardless (the real-world shape: something that forked
    before the leader died, inheriting the same stdout/stderr), so
    `communicate()` keeps timing out -- `_communicate_promptly` must not
    call `killpg` again for this pgid once it has seen that error, since
    the pgid is free for the kernel to reuse from that point on.
    """
    token = CancellationToken()
    token.request()
    monkeypatch.setattr(cancellation, "_token", token)

    killpg_calls: list[tuple[int, int]] = []

    def _fake_killpg(pgid: int, sig: int) -> None:
        killpg_calls.append((pgid, sig))
        raise ProcessLookupError

    monkeypatch.setattr(os, "killpg", _fake_killpg)

    class _FakeProc:
        pid = 4242

        def __init__(self) -> None:
            self.calls = 0
            self.args = ["x"]

        def communicate(
            self, input: Any = None, timeout: float | None = None
        ) -> tuple[str, str]:
            self.calls += 1
            if self.calls < 4:
                raise subprocess.TimeoutExpired(self.args, timeout or 0.0)
            return "out", "err"

    proc = _FakeProc()
    result = cancellation._communicate_promptly(
        proc, input=None, timeout=None, pgid=777, poll_seconds=0.01  # type: ignore[arg-type]
    )
    assert result == ("out", "err")
    assert proc.calls == 4
    assert killpg_calls == [(777, signal.SIGKILL)]


def test_run_tracked_does_not_repeat_the_group_kill_when_communicate_promptly_already_saw_it_gone(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#411 follow-up: `_communicate_promptly`'s own `pgid_gone` is a
    plain local, lost the instant an exception unwinds through it --
    simulated here by having it record the pgid already gone (via the
    `pgid_seen_gone` out-param) and then raise, the same way a real
    `BaseException` (a second signal, say) could interrupt it right
    after its own repeat-kill loop confirmed the group empty.
    `run_tracked`'s `except BaseException` path must see that and skip
    its own trailing `_repeat_group_kill` -- sending one more `killpg`
    to a pgid already confirmed empty risks reaching an unrelated
    process that reused it in the meantime.
    """

    def _fake_communicate_promptly(
        proc: Any,
        *,
        input: Any,
        timeout: Any,
        pgid: int | None,
        pgid_seen_gone: list[bool] | None = None,
        reader_done_events: Any = (),
        over_limit: Any = None,
        check_silence: object = None,
    ) -> tuple[str, str]:
        if pgid_seen_gone is not None:
            pgid_seen_gone.append(True)
        raise KeyboardInterrupt

    monkeypatch.setattr(
        cancellation, "_communicate_promptly", _fake_communicate_promptly
    )
    monkeypatch.setattr(cancellation, "kill_process_group", lambda proc: None)
    repeat_kill_calls: list[int | None] = []

    def _fake_repeat_group_kill(pgid: int | None) -> None:
        repeat_kill_calls.append(pgid)

    monkeypatch.setattr(cancellation, "_repeat_group_kill", _fake_repeat_group_kill)

    with pytest.raises(KeyboardInterrupt):
        run_tracked([sys.executable, "-c", "pass"])

    assert repeat_kill_calls == []


@contextmanager
def _raise_keyboard_interrupt_at_condition_exit() -> Iterator[None]:
    """Arms `sys.settrace` to simulate a first signal's handler running
    the instant the *next* `threading.Condition.__exit__` frame anywhere
    in this process is entered -- the deterministic technique #555's own
    repro uses, with no real signal and no timing-dependent race.
    Disarms itself the moment it fires (at most one `Condition.__exit__`
    call is affected per use).

    Mirrors `cli.interrupts`'s own handler, not just an unconditional
    raise: outside any `deferred_signal_region`, it raises
    `KeyboardInterrupt` right there (the pre-#555 shape, and still
    today's behaviour everywhere except the audited call sites) --
    *inside* one, it parks the exception and returns normally instead,
    the same as the real handler finding `is_deferring_first_signal()`
    true, letting `Condition.__exit__`'s own bytecode run to completion
    and actually release the lock.
    """
    exit_code = threading.Condition.__exit__.__code__
    # Saved and restored, never set to `None`: pytest-cov installs its
    # own tracer via `sys.settrace`, and CI runs with `--cov` --
    # clobbering it with `None` (on the self-
    # disarm below, or this context manager's own exit) silently drops
    # coverage instrumentation on the main thread for every test that
    # runs after this one. There's no `fail_under` configured, so nothing
    # here would have failed CI, only under-reported its coverage numbers.
    previous_trace = sys.gettrace()

    def _tracer(frame: Any, event: str, arg: Any) -> Any:
        if event == "call" and frame.f_code is exit_code:
            sys.settrace(previous_trace)
            if cancellation.is_deferring_first_signal():
                cancellation.defer_first_signal_exception(
                    KeyboardInterrupt(
                        "simulated: deferred while a region was active"
                    )
                )
                return None
            raise KeyboardInterrupt(
                "simulated: a signal's handler ran at Condition.__exit__'s entry"
            )
        return None

    sys.settrace(_tracer)
    try:
        yield
    finally:
        sys.settrace(previous_trace)


def test_bare_add_done_callback_under_a_signal_at_condition_exit_leaks_the_lock(
) -> None:
    """#555: confirms the hazard this fix closes is real on this Python
    version, not just a theoretical concern -- a *bare* `add_done_
    callback` call, with no `deferred_signal_region` around it (the
    pre-#555 shape every call site in `core.cancellation`/`core.dynamic`/
    `core.loop` used to have). A first signal's handler raising at
    exactly `threading.Condition.__exit__`'s entry leaves the future's
    own lock held forever -- a worker thread that later calls
    `set_exception`/`set_result` on the same future blocks forever
    behind it.
    """
    f: Future[None] = Future()

    with _raise_keyboard_interrupt_at_condition_exit():
        with pytest.raises(KeyboardInterrupt):
            f.add_done_callback(lambda fut: None)

    assert f._condition._is_owned(), (
        "expected the bare call to leak the future's lock -- if it "
        "didn't, the hazard this fix exists for doesn't reproduce on "
        "this Python version"
    )

    worker = threading.Thread(
        target=lambda: f.set_exception(RuntimeError("branch failed")), daemon=True
    )
    worker.start()
    worker.join(timeout=1.0)
    assert worker.is_alive(), "expected the worker to be wedged behind the leaked lock"

    # Clean up: release the leaked lock from the thread that leaked it
    # (an RLock can only be released by its own owner) so this test
    # doesn't actually leave a thread hanging forever.
    f._condition.release()
    worker.join(timeout=2.0)
    assert not worker.is_alive()


def test_as_completed_promptly_registration_defers_the_signal_and_leaves_no_lock_owned(
) -> None:
    """Confirms the fix for the hazard shown above (#555):
    `as_completed_promptly` wraps its own `add_done_callback` loop in
    `deferred_signal_region` -- confirm, with the identical technique,
    that a signal landing there is parked (not raised while any lock
    could still be held), the future's own lock is never left owned, and
    a worker racing to resolve it afterward is never stuck.
    """
    f: Future[None] = Future()

    with _raise_keyboard_interrupt_at_condition_exit():
        gen = as_completed_promptly([f])
        with pytest.raises(KeyboardInterrupt):
            # `deferred_signal_region`'s own `__exit__` raises the parked
            # exception the moment the registration loop's `with` block
            # exits -- before this generator ever reaches its own `while`
            # loop below.
            next(gen)

    assert not f._condition._is_owned(), (
        "as_completed_promptly's own callback registration leaked the "
        "future's lock under a signal landing at Condition.__exit__'s "
        "entry"
    )

    worker = threading.Thread(
        target=lambda: f.set_exception(RuntimeError("branch failed")), daemon=True
    )
    worker.start()
    worker.join(timeout=2.0)
    assert not worker.is_alive(), (
        "a worker thread calling set_exception on the same future was "
        "stuck behind a lock as_completed_promptly's registration left owned"
    )


def test_future_cancel_dispatch_site_defers_the_signal_and_leaves_no_lock_owned(
) -> None:
    """`Future.cancel()` on a not-yet-started future is exactly what
    `core.dynamic`'s `_await_tree_branches` calls
    (`pending.cancel()`) and what `executor.shutdown(cancel_futures=
    True)` calls internally on every future still queued -- both wrapped
    in `deferred_signal_region` (#555). Same technique and the same two
    checks as the registration test above, this time against a worker
    racing to dequeue the same future (`set_running_or_notify_cancel`,
    what `concurrent.futures.thread._WorkItem.run` calls first).
    """
    f: Future[None] = Future()

    with _raise_keyboard_interrupt_at_condition_exit():
        with pytest.raises(KeyboardInterrupt):
            with deferred_signal_region():
                f.cancel()

    assert not f._condition._is_owned()
    assert f.cancelled()

    worker = threading.Thread(target=f.set_running_or_notify_cancel, daemon=True)
    worker.start()
    worker.join(timeout=2.0)
    assert not worker.is_alive(), (
        "a worker racing to dequeue the same future was stuck behind a "
        "lock the cancel() dispatch site left owned"
    )


def test_as_completed_promptly_no_longer_uses_a_private_threading_event(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#555 replaced the private `threading.Event` `as_completed_
    promptly` used to poll on with `queue.SimpleQueue` -- `Event.wait`/
    `.set()` are themselves built on a `threading.Condition`, so that
    private lock had exactly the same exposure as a `Future`'s own.
    Confirms the exposure is actually gone, not just unlikely to matter:
    constructing a `threading.Event` while draining the generator now
    fails this test instead of quietly succeeding.
    """

    def _no_event(*args: Any, **kwargs: Any) -> Any:
        raise AssertionError("as_completed_promptly must not construct a threading.Event")

    monkeypatch.setattr(threading, "Event", _no_event)

    f: Future[None] = Future()
    f.set_result(None)
    assert list(as_completed_promptly([f])) == [f]


def test_a_worker_threads_deferred_region_never_defers_the_main_threads_signal() -> None:
    """A tree nested inside a tree branch dispatches from a worker thread,
    inside its own `deferred_signal_region`. That region must not count for
    the main thread: the main thread's first signal still raises on the
    main thread, and the worker's region exit raises nothing."""
    import os

    from circuitry.cli.interrupts import sigterm_as_interrupt
    from circuitry.core import cancellation

    worker_outcome: list[str] = []
    in_region = threading.Event()
    release = threading.Event()

    def worker() -> None:
        try:
            with cancellation.deferred_signal_region():
                in_region.set()
                release.wait(5)
            worker_outcome.append("ok")
        except BaseException as exc:  # pragma: no cover - the failure mode
            worker_outcome.append(type(exc).__name__)

    # Handler restore and token reset are the autouse `_restore_process_
    # signal_state` fixture's job now -- this used to restore inline.
    with sigterm_as_interrupt():
        thread = threading.Thread(target=worker)
        thread.start()
        try:
            assert in_region.wait(5)
            assert not cancellation.is_deferring_first_signal()
            with pytest.raises(KeyboardInterrupt):
                os.kill(os.getpid(), signal.SIGINT)
                for _ in range(100):
                    time.sleep(0.02)
        finally:
            release.set()
            thread.join(5)
    assert worker_outcome == ["ok"]


def test_check_deferred_signal_on_a_worker_thread_leaves_the_main_threads_exception() -> None:
    from circuitry.core import cancellation

    parked = KeyboardInterrupt()
    cancellation.defer_first_signal_exception(parked)
    try:
        raised: list[BaseException] = []

        def worker() -> None:
            try:
                cancellation.check_deferred_signal()
            except BaseException as exc:  # pragma: no cover - the failure mode
                raised.append(exc)

        thread = threading.Thread(target=worker)
        thread.start()
        thread.join(5)
        assert raised == []
        with pytest.raises(KeyboardInterrupt):
            cancellation.check_deferred_signal()
    finally:
        cancellation.defer_first_signal_exception(None)  # type: ignore[arg-type]


def test_request_interrupted_mid_set_does_not_leave_the_tokens_event_locked_after_reset() -> None:
    """A first signal's handler calls `CancellationToken.request()`,
    which calls `Event.set()` -- if a handler-like interruption
    (simulated with the settrace technique) raises right at
    `Condition.__exit__`'s entry there, the old `Event`'s own lock is
    left owned. `reset()` no longer calls `Event.clear()` on that same
    object: it builds a fresh `threading.Event()` instead, so the
    token's *current* `Event` is never the one a prior call could have
    left locked.

    Reverting to the old `self._event.clear()` makes this test hang
    instead of failing cleanly -- `clear()` tries to take the exact
    lock this test already confirmed is still owned by this same
    (non-reentrant) thread, deadlocking on itself. Confirmed manually
    with a background thread and a join timeout, not in this test
    itself (a real hang can't be asserted on without risking the
    suite).
    """
    token = CancellationToken()
    with _raise_keyboard_interrupt_at_condition_exit():
        with pytest.raises(KeyboardInterrupt):
            token.request(signum=signal.SIGINT)

    # Confirms the hazard this test exercises is real on this Python
    # version -- otherwise `reset()`'s own fix below isn't actually
    # being exercised by anything.
    assert token._event._cond._is_owned(), (
        "expected request()'s own Event.set() to leak the lock here -- "
        "if it didn't, this test isn't exercising the hazard reset() "
        "has to clean up"
    )

    token.reset()

    assert not token._event._cond._is_owned(), (
        "reset() must leave the token with a fresh, unlocked Event, "
        "never the same object a leaked lock could still be held on"
    )


def test_request_only_calls_event_set_once(monkeypatch: pytest.MonkeyPatch) -> None:
    """A repeat `request()` call -- the watcher thread racing the main
    thread's own handler, or anything else calling it again once
    cancellation is already requested -- must never call `Event.set()`
    a second time: that call is the one place this token's own `Event`
    still touches its `Condition`-backed lock on the main thread, and a
    second, unnecessary touch is exactly the exposure this closes.
    """
    token = CancellationToken()
    set_calls: list[int] = []
    real_set = token._event.set

    def _spy_set() -> None:
        set_calls.append(1)
        real_set()

    monkeypatch.setattr(token._event, "set", _spy_set)

    assert token.request(signum=signal.SIGINT) is True
    assert token.request(signum=signal.SIGINT) is False
    assert token.request() is False
    assert set_calls == [1], "Event.set() must only ever be called once"


def test_sleep_or_raise_on_main_thread_notices_within_one_poll_slice() -> None:
    """`sleep_or_raise` is lock-free on the main thread -- a plain
    `time.sleep` slice plus `Event.is_set()` -- so it must notice
    a cancellation requested from another thread within about one poll
    slice, the same promptness the old `Event.wait`-based version gave,
    not just eventually once the full *seconds* argument elapses.
    """
    token = CancellationToken()
    assert threading.current_thread() is threading.main_thread()

    def _request_shortly() -> None:
        time.sleep(0.05)
        token.request(signum=signal.SIGINT)

    threading.Thread(target=_request_shortly, daemon=True).start()
    t0 = time.monotonic()
    with pytest.raises(RunCancelledBySignal):
        token.sleep_or_raise(120.0)
    elapsed = time.monotonic() - t0
    assert elapsed < 30.0, (
        f"sleep_or_raise took {elapsed:.2f}s to notice a cancellation "
        "requested from another thread -- expected about one poll slice"
    )


def test_sleep_or_raise_never_touches_a_condition_lock_on_the_main_thread() -> None:
    """On the main thread, `sleep_or_raise` must be lock-free outright,
    not merely as prompt as the old `Event.wait`-based wait --
    a signal's handler raising at `Condition.__exit__`'s entry during
    that old wait would leak the lock, the same #555-style exposure
    `request()`'s own `Event.set()` has. The old version is just as
    *prompt* (both poll every `_SIGNAL_POLL_SECONDS`), so a timing-only
    check (the test above) would not fail against it -- this instead
    confirms no `Condition.__exit__` call happens at all.

    Pre-cancels the token *before* tracing starts: `request()` itself
    calls `Event.set()`, a `Condition.__exit__` of its own that must not
    be counted here.
    """
    token = CancellationToken()
    token.request(signum=signal.SIGINT)
    assert threading.current_thread() is threading.main_thread()

    fired: list[int] = []
    exit_code = threading.Condition.__exit__.__code__
    previous_trace = sys.gettrace()

    def _tracer(frame: Any, event: str, arg: Any) -> Any:
        if event == "call" and frame.f_code is exit_code:
            fired.append(1)
        return None

    sys.settrace(_tracer)
    try:
        with pytest.raises(RunCancelledBySignal):
            token.sleep_or_raise(5.0)
    finally:
        sys.settrace(previous_trace)

    assert fired == [], (
        "sleep_or_raise touched a threading.Condition's own lock on the "
        "main thread -- it must be lock-free there (time.sleep + "
        "Event.is_set(), never Event.wait)"
    )


def test_acquire_promptly_releases_the_semaphore_if_interrupted_right_after_acquiring() -> None:
    """`acquire_promptly`'s own `sem.acquire(...)` call is wrapped in
    `deferred_signal_region` -- the same #555-style audit
    `RunConcurrencyLimiter`'s own `_acquire_one` got -- but unlike
    that limiter, this function's caller has no
    `held` list and no `try`/`finally` active yet when it's called:
    `adapters.cyberdiner`'s own ``acquire_promptly(sem); try: ...;
    finally: sem.release()`` only registers that `finally` *after* this
    call returns. A deferred exception raised at this function's own
    region exit, right after a successful acquire, would otherwise
    escape before that `finally` is ever registered -- leaking the
    slot with nothing left to release it. `acquire_promptly` releases
    it itself, before re-raising, in exactly that case.
    """
    sem = threading.Semaphore(1)
    with _raise_keyboard_interrupt_at_condition_exit():
        with pytest.raises(KeyboardInterrupt):
            acquire_promptly(sem)

    # If the slot leaked, this blocks forever; bounded so the test fails
    # instead of hanging.
    reacquired = sem.acquire(timeout=2.0)
    assert reacquired, (
        "the semaphore's slot was never released after the interrupted "
        "acquire -- it leaked"
    )
    if reacquired:
        sem.release()


@pytest.mark.skipif(not hasattr(signal, "SIGTERM") or os.name != "posix", reason="needs signals")
def test_a_shutdown_puts_a_run_aside_only_while_a_question_can_wait(
    ending_token: CancellationToken, exit_codes: list[int], capfd: pytest.CaptureFixture[str]
) -> None:
    ends = [ending_token.can_be_put_aside(f"{name} waits\n") for name in "ab"]
    assert ending_token.puts_aside(signal.SIGTERM)
    assert not ending_token.puts_aside(signal.SIGINT)
    # No `finally:` begins.
    assert not ending_token.request(signal.SIGTERM)
    ending_token.check()
    for end in ends:
        end()
    # The answers came first: the signal is for the run.
    assert not ending_token.put_aside(143)
    assert exit_codes == []
    assert ending_token.request(signal.SIGTERM)
    ending_token.can_be_put_aside("late")
    assert not ending_token.puts_aside(signal.SIGTERM)


@pytest.mark.skipif(os.name != "posix", reason="needs signals")
@pytest.mark.parametrize("fails", [False, True])
def test_a_shutdown_that_interrupts_the_opening_of_a_question_comes_again_after_it(
    ending_token: CancellationToken, exit_codes: list[int], monkeypatch: pytest.MonkeyPatch, fails: bool
) -> None:
    again: list[tuple[int, bool]] = []
    monkeypatch.setattr(
        signal, "raise_signal", lambda signum: again.append((signum, ending_token.puts_aside(signum)))
    )
    with contextlib.suppress(OSError), ending_token.opening_a_question("it waits\n"):
        # What the handler does, and the thread that has seen the signal first.
        assert not ending_token.request(signal.SIGTERM)
        assert ending_token.put_aside(143)
        assert (exit_codes, again) == ([], [])
        if fails:
            raise OSError
    # If there is no question, it is for the run.
    assert again == [(signal.SIGTERM, not fails)]
    ending_token.check()


@pytest.mark.skipif(os.name != "posix", reason="needs signals")
def test_a_shutdown_waits_while_another_thread_opens_a_question(
    ending_token: CancellationToken, monkeypatch: pytest.MonkeyPatch
) -> None:
    opens, is_there = threading.Event(), threading.Event()
    seen = []
    monkeypatch.setattr(ending_token, "end_process", lambda *_given: seen.append(is_there.is_set()))

    def asks() -> None:
        with ending_token.opening_a_question("it waits\n"):
            opens.set()
            time.sleep(0.1)
            is_there.set()

    asking = threading.Thread(target=asks, daemon=True)
    asking.start()
    assert opens.wait(10)
    assert ending_token.put_aside(143)
    assert seen == [True]
    asking.join(10)


@pytest.mark.skipif(os.name != "posix", reason="needs signals")
def test_no_question_closes_once_the_run_is_put_aside(
    ending_token: CancellationToken, monkeypatch: pytest.MonkeyPatch
) -> None:
    end = ending_token.can_be_put_aside("it waits\n")
    closed = threading.Event()
    closing = threading.Thread(target=lambda: (end(), closed.set()), daemon=True)
    said = []

    def ends_the_process(exit_code: int, last_words: str) -> None:
        said.append((exit_code, last_words))
        closing.start()
        assert not closed.wait(0.2)

    monkeypatch.setattr(ending_token, "end_process", ends_the_process)
    assert ending_token.put_aside(143)
    assert said == [(143, "it waits\n")]
    closing.join(10)
