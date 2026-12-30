"""SIGINT/SIGTERM/SIGHUP-as-cancellation for the CLI's own run commands (#338, #356).

Ctrl-C/SIGINT already raises ``KeyboardInterrupt`` in the main thread via
CPython's default handler, and ``runtime_shim.run`` treats that exactly
like any other failure (#270 F6). SIGTERM (``kill <pid>``, a process
manager, a system shutdown) has no such default — the interpreter just
dies — so a run killed that way wrote neither ``--out`` nor its persistence
snapshot and could never be resumed.

``sigterm_as_interrupt`` installs handlers for *both* signals, for the
duration of one run:

  - SIGTERM raises :class:`SigTermInterrupt` in the main thread — a
    ``KeyboardInterrupt`` subclass, so every place that already treats
    `KeyboardInterrupt` as "an interrupted, still-resumable run" (the
    ``except (Exception, KeyboardInterrupt)`` in ``runtime_shim.run``, the
    ``BaseException`` catch around ``finally:`` in ``core.dynamic``) keeps
    working unchanged, while callers that care which signal it was can
    still ``isinstance`` for this specific subclass to pick exit code 143
    over 130.
  - SIGINT raises plain ``KeyboardInterrupt``, the same as CPython's own
    default handler — installing a handler for it at all is only needed so
    the *first* SIGINT, like the first SIGTERM, also calls
    ``core.cancellation.CancellationToken.request`` (#356): that is what
    lets a tree-flow branch running on a worker thread — which a signal
    never reaches directly — see that the run was cancelled and stop
    promptly instead of running to completion while the main thread waits.
  - A watcher thread sets the run's cancellation flag and kills every
    tracked process directly off the raw signal itself, via
    ``signal.set_wakeup_fd`` (#404) — see :class:`_SignalWatcher`'s own
    docstring for why the main-thread handler above cannot be the only
    thing that does this, and why a branch that asks the token doesn't
    wait for that thread either (#1152).
  - A first signal's own exception is not always raised the instant the
    handler below runs: while the main thread is inside one of
    ``core.cancellation``'s own ``deferred_signal_region`` scopes (#555
    -- a handful of ``concurrent.futures`` call sites in ``core.dynamic``/
    ``core.loop`` that briefly touch a lock a worker thread also takes),
    it is parked instead and raised once that region exits, by which
    point the main thread holds none of those locks. ``request()`` still
    runs immediately either way -- only the exception that unwinds the
    call stack is delayed, never the token's own flag or the kill of
    every tracked process.
  - SIGHUP (a terminal hangup: the terminal window closing, an SSH
    disconnect) is handled exactly like SIGTERM — a hangup kills the
    terminal, not this process's session, and with every tracked child
    started in its own process group (``core.cancellation.run_tracked``)
    a bare, unhandled SIGHUP would otherwise end `cof` with no cleanup at
    all while those children kept running as orphans. Left alone if it is
    already ignored on entry (``signal.getsignal(signal.SIGHUP) is
    signal.SIG_IGN`` — e.g. launched under ``nohup``, which is exactly the
    mechanism by which a caller opts out of this), and skipped entirely on
    a platform with no SIGHUP (Windows).
  - A *second* SIGINT/SIGTERM, while the first one's cleanup
    (``finally:`` blocks, state persistence) is still running, ends the
    process at once via ``os._exit`` — the same exit code, no traceback —
    rather than escaping as an uncaught exception from inside that cleanup.
  - SIGHUP never counts as that second signal (#357 follow-up): a closed
    terminal can deliver SIGHUP to a foreground job twice, a millisecond
    or so apart (observed from an interactive zsh; a plain `kill -HUP`
    or macOS's own bash only ever send one), and the second one landing
    inside this same signal-handling window must not race the first
    one's own cleanup to ``os._exit``. Once cancellation has already been
    requested by *any* signal, every further SIGHUP here is a pure no-op.
    This scope also leaves SIGHUP set to ``SIG_IGN`` — instead of
    restoring whatever handler it found on entry — when it exits with
    cancellation already requested, so a SIGHUP arriving after `cof`
    stops watching for it (while `--out`/the `--last` stash are still
    being written — ``runtime.persistence`` is already written by this
    point, inside the run itself) cannot kill the process before that
    finishes; it is never set to ``SIG_IGN`` any earlier than that, since
    a step can still start a child in here and a child inherits
    ``SIG_IGN`` across ``exec`` the same way `nohup` relies on.
    A second SIGINT/SIGTERM still ends the process at once as above.
  - A SIGHUP while a question waits for a person doesn't stop the run
    (#1052): it can be answered from another terminal. Nor does any SIGHUP
    after that one (``CancellationToken.outlives_hangup``).
  - A SIGTERM while a question waits ends the process at once, without any
    ``finally:``, if the state of the run is saved beside the question: the run
    isn't over then, and goes on when it is answered
    (``CancellationToken.puts_aside``). A computer that shuts down sends one.
  - Nor does a SIGINT while somebody writes an answer in an editor: that Ctrl-C
    is for the editor (``CancellationToken.leaves_alone``).

Only `cof run`/`run-library` install this, only while they run, and only on
the main thread: ``signal.signal`` itself raises off the main thread, and
even if it didn't, an embedder (the SDK, the MCP server, the REST host)
calling into this package from a worker thread must keep its own signal
handling — this module must never install anything on its behalf.
"""

from __future__ import annotations

import os
import select
import selectors
import signal
import sys
import threading
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from types import FrameType
from typing import Any

from ..core.cancellation import (
    defer_first_signal_exception,
    get_token,
    is_deferring_first_signal,
    process_token,
)

#: Conventional POSIX exit code for each signal (128 + signal number) —
#: what a second SIGINT/SIGTERM during cleanup exits with, matching the
#: code the first signal's own (uninterrupted) cleanup path would have
#: produced. No SIGHUP entry: SIGHUP never takes this path (#357
#: follow-up) — its own first-signal exit code (129) is computed in
#: `cli.app` instead, from `result.sighup`.
_EXIT_CODES: dict[int, int] = {signal.SIGINT: 130, signal.SIGTERM: 143}


class SigTermInterrupt(KeyboardInterrupt):
    """Raised in the main thread when SIGTERM arrives during a run."""


class SigHupInterrupt(KeyboardInterrupt):
    """Raised in the main thread when SIGHUP (a terminal hangup) arrives
    during a run — treated exactly like :class:`SigTermInterrupt`."""


class _SignalCount:
    """How many countable signals the main-thread handler has itself seen
    so far this scope — the first-vs-second-signal decision (#404).

    Deliberately not derived from ``CancellationToken.request()``'s own
    return value, the way it was before this class existed: once
    :class:`_SignalWatcher` is installed, that call is no longer the
    first thing to see a given signal — the watcher thread's own call to
    ``request()`` off the raw signal itself (see that class's docstring)
    now ordinarily beats the main thread's Python-level handler to it, so
    by the time the handler below runs, even for a genuinely *first*
    signal, ``request()`` would already report ``False``. Counting here
    instead keeps the first/second decision exactly what it always was:
    whether *this handler* has run before in this scope, not whether the
    token's flag happened to already be set by the time it got around to
    checking.
    """

    def __init__(self) -> None:
        self._count = 0
        self._stood_in_for: list[FrameType] = []

    def is_none(self) -> bool:
        return self._count == 0

    def note(self) -> bool:
        """Record one more countable signal; return whether this is the
        first one this scope has seen."""
        first = self._count == 0
        self._count += 1
        return first

    def stand_in_for(self, handlers: list[FrameType]) -> None:
        """Record that the handlers running in these frames, interrupted
        before they had counted themselves, have nothing left to do."""
        self._stood_in_for.extend(handlers)

    def has_stand_in(self, handler: FrameType) -> bool:
        return any(handler is known for known in self._stood_in_for)


def _handlers_at(frame: FrameType | None) -> list[FrameType]:
    """The frames of other signals' handlers that are running at *frame*,
    which this one's has interrupted."""
    handlers = []
    while frame is not None:
        if frame.f_code is _HANDLER_CODE:
            handlers.append(frame)
        frame = frame.f_back
    return handlers


def _changes_nothing(handler: FrameType) -> bool:
    """If this is the frame of a handler for a signal that isn't for the run."""
    return process_token().leaves_alone(handler.f_locals["signum"])


def _make_handler(exc: type[BaseException], signal_count: _SignalCount):
    def _handler(signum: int, frame: FrameType | None) -> None:
        # Two signals can come so close that the second one's handler runs
        # before the first line of the first one's. That one hasn't counted
        # itself then, and what this one raises would end it before it does:
        # the run would go on as after a single signal (#1083).
        is_hangup = signum == getattr(signal, "SIGHUP", None)
        interrupted = _handlers_at(frame) if signal_count.is_none() else []
        interrupted = [each for each in interrupted if not _changes_nothing(each)]
        del frame
        if interrupted and is_hangup:
            return
        if process_token().leaves_alone(signum):
            # A question is open. This is no first signal either: the next one is.
            return
        if process_token().puts_aside(signum):
            process_token().put_aside(_EXIT_CODES[signum])
            return
        signal_count.stand_in_for(interrupted)
        # Counted before touching the token at all: this decides
        # first-vs-second before either branch below does anything else.
        first = signal_count.note() and not interrupted
        if signal_count.has_stand_in(sys._getframe()):
            # The one that interrupted this one was the second signal, and is
            # done: the end of the start that both have interrupted ends the
            # process. Going on here would be a third signal, which doesn't
            # wait for that, and leaves what is being started running (#1083).
            return
        if not first:
            if is_hangup:
                # Every further SIGHUP is a no-op once cancellation has
                # already been requested by any signal (#357 follow-up) —
                # never the `os._exit` a second SIGINT/SIGTERM takes, so a
                # closed terminal's own double-hangup can't race the first
                # one's cleanup.
                return
            # A second SIGINT/SIGTERM kills every tracked process at once
            # (#796: also one a `finally:` step is still running -- the
            # first signal's own best-effort cleanup gets no further say)
            # and ends the run the same way, same exit code, no traceback
            # (#356). It only returns when this handler has interrupted the
            # start of a process: then the end of that start does it (#1083).
            # Never `request()` again here: that call's own docstring is
            # why -- it touches `self._event`, a `Condition`-backed lock a
            # first signal's own handler raising mid-release of could leave
            # stuck (#404/#555).
            process_token().end_process(_EXIT_CODES.get(signum, 128 + signum))
            return
        # Idempotent, and still the only thing that sets the token's flag
        # and kills tracked processes on a platform with no `_SignalWatcher`
        # at all (Windows -- `signal.set_wakeup_fd` there requires a
        # socket, not a plain `os.pipe()` fd, see `sigterm_as_interrupt`)
        # -- never delete this call, even though on POSIX `_SignalWatcher`
        # now ordinarily beats it to the same `request()`. Only reached
        # for a genuinely first signal (checked above) -- a second one
        # never calls this at all any more.
        token = process_token()
        token.request(signum=signum)
        if is_deferring_first_signal() or token.in_cleanup():
            # The main thread is inside a `core.cancellation.
            # deferred_signal_region` -- ordinarily touching a lock a
            # worker thread also takes (#555) -- or inside a `finally:`
            # block's own `CancellationToken.cleanup()` scope (#796):
            # raising `exc` here, into whatever bytecode that is, either
            # risks leaking a lock forever (the region case -- a real,
            # confirmed deadlock, not a theoretical one) or cuts the
            # `finally:` short mid-step, exactly what cleanup's own "best
            # effort, in full" promise rules out. `request()` above
            # already set the token's flag, and killed every *other*
            # tracked process regardless -- only a process the current
            # `finally:` step itself started is spared that (`request`'s
            # own `in_cleanup` check); only *raising this exception* --
            # unwinding the call stack -- waits for the region, or the
            # outermost `cleanup()` scope, to exit and do it instead.
            defer_first_signal_exception(exc())
            return
        raise exc

    return _handler


#: The code that every handler made here has.
_HANDLER_CODE = _make_handler(KeyboardInterrupt, _SignalCount()).__code__


def _watched_signals() -> frozenset[int]:
    """Signals :class:`_SignalWatcher` reacts to — exactly the ones
    `sigterm_as_interrupt` itself installs a main-thread handler for.

    Built once `SIGHUP`'s own availability is known, not a module-level
    literal, since it doesn't exist on Windows.
    """
    signums = {signal.SIGINT, signal.SIGTERM}
    if hasattr(signal, "SIGHUP"):
        signums.add(signal.SIGHUP)
    return frozenset(signums)


def _kernel_queue() -> Any:
    """On macOS and the BSDs, a kqueue that notes each of a run's signals the
    moment it is sent to this process. ``None`` elsewhere.

    It notes one that has no effect too. So it isn't asked about a hangup that
    is ignored (``nohup``), nor about a signal that this thread blocks, as every
    thread it starts then does.
    """
    if sys.platform == "linux" or sys.platform == "win32":
        return None
    # Nor do Android, Cygwin, Solaris and AIX have one.
    if not hasattr(select, "kqueue"):
        return None
    watched = _watched_signals() - signal.pthread_sigmask(signal.SIG_BLOCK, ())
    if hasattr(signal, "SIGHUP") and signal.getsignal(signal.SIGHUP) is signal.SIG_IGN:
        watched -= {signal.SIGHUP}
    queue = select.kqueue()
    queue.control(
        [
            select.kevent(signum, filter=select.KQ_FILTER_SIGNAL, flags=select.KQ_EV_ADD)
            for signum in watched
        ],
        0,
    )
    return queue


class _SignalWatcher:
    """Sets the run's cancellation flag (and kills every tracked process)
    directly off a SIGINT/SIGTERM/SIGHUP, on whichever thread the OS
    happened to deliver it to — not whenever the main thread next gets
    around to running the Python-level handler above (#404).

    CPython only ever runs a ``signal.signal``-registered handler's
    Python bytecode on the main thread, and only the next time that
    thread's own eval loop checks for one — ordinarily within a fraction
    of a second, but with no actual bound: a long call that holds the
    GIL continuously or the OS simply not scheduling that thread for a
    while can delay it past the point where a tree-flow branch's own
    next step has already started (#399).
    ``core.cancellation.CancellationToken.request`` — the thing that
    actually matters for correctness, not the exit-code bookkeeping the
    handler above still owns — does not need to wait for that: this
    watcher calls it from a dedicated thread that waits for the read end
    of a pipe registered with ``signal.set_wakeup_fd``.
    Writing to that fd happens inside the signal's own low-level,
    async-signal-safe C trampoline — on whichever thread the signal
    actually reached, with no dependency on the GIL or on any thread's
    own bytecode eval loop for that write alone — so this watcher's
    wait ends the instant the signal is delivered, exactly
    like any other reader of a pipe that just received data, regardless
    of what the main thread (or any other thread) happens to be doing at
    that moment. The watcher thread's own subsequent call to ``request``
    is ordinary Python bytecode, though, and does need the GIL like any
    other thread's — it only ever waits for it, briefly, never for the
    main thread's own handler.

    Until it gets the GIL, though, a branch that has it would go on and
    start its next step (#1152). So the thread only *waits* for the pipe.
    What is in it is taken by :meth:`take`, which a branch calls as well,
    whenever it asks the token
    (``core.cancellation.CancellationToken.is_set``). Whoever comes first
    reads the signal and requests the cancellation under one lock: a branch
    that finds the pipe empty while it holds that lock knows that no other
    thread has read a signal and not said so yet.

    What isn't in the pipe yet can still be there. The kernel gives a signal
    to one thread, ordinarily the main one, and the handler that writes to the
    pipe runs only once that thread is on a CPU, which can take milliseconds.
    So :meth:`take` asks the kernel first (:meth:`_look_in_the_kernel`).

    Confirmed with a real test before relying on this (not just
    asyncio's own docs): a plain ``asyncio.run()`` with no signal handler
    of its own registered — exactly what ``plugins.mcp_client`` does for
    every MCP call — never touches ``signal.set_wakeup_fd`` at all, so
    this watcher keeps working unaffected across one. Only code that
    explicitly calls ``loop.add_signal_handler`` (asyncio's own opt-in
    signal mechanism — unused anywhere in this package, directly or via
    the ``mcp``/``anyio`` libraries the MCP client plugin depends on)
    would replace the wakeup fd out from under this watcher; nothing
    here does.
    """

    def __init__(self) -> None:
        self._watched = _watched_signals()
        read_fd, write_fd = os.pipe()
        # `signal.set_wakeup_fd` requires its fd to be non-blocking: the
        # write it does from inside a signal handler must never block. Nor
        # must a branch that only looks whether there is something to read.
        os.set_blocking(write_fd, False)
        os.set_blocking(read_fd, False)
        self._read_fd = read_fd
        self._write_fd = write_fd
        #: Held by :meth:`take`. No signal's handler takes it, and neither
        #: does the main thread while the handlers are installed.
        self._taking = threading.Lock()
        # Not `select`, which can't wait for an fd above 1023.
        self._selector: selectors.BaseSelector = getattr(
            selectors, "PollSelector", selectors.SelectSelector
        )()
        self._selector.register(read_fd, selectors.EVENT_READ)
        self._kernel_queue = _kernel_queue()
        self._previous_wakeup_fd = signal.set_wakeup_fd(write_fd)
        self._thread = threading.Thread(
            target=self._run, name="circuitry-signal-watcher", daemon=True
        )
        self._thread.start()
        # Read by `_reset_signal_state_in_fork_child`, below, in every
        # child this process forks from here on -- see that function's
        # own docstring for why a forked child needs to know this.
        global _active_watcher
        _active_watcher = self
        process_token().take_signals_with(self.take)

    def _wait(self) -> None:
        """Return once there is something to read, or nothing will come."""
        self._selector.select()

    def _run(self) -> None:
        self._wait()
        while self.take():
            self._wait()

    def _look_in_the_kernel(self) -> None:
        """Act on a signal that has reached the process, but whose handler
        waits for a thread that isn't on a CPU.

        macOS and the BSDs note it in a kqueue when it is sent. Its handler
        writes to the pipe later, and :meth:`take` requests the cancellation
        again then, which changes nothing.

        Elsewhere this thread handles it, before the second call here returns:
        ``pthread_sigmask`` delivers one that it unblocks and that is pending
        for the process (POSIX). What it can't see is a handler that has begun
        on another CPU and is a few instructions short of its write.
        """
        if self._kernel_queue is not None:
            # `select` first: macOS answers it many times as fast when there is
            # nothing. It can't be asked about an fd above 1023.
            fd = self._kernel_queue.fileno()
            if fd < 1024 and not select.select([fd], [], [], 0)[0]:
                return
            for sent in self._kernel_queue.control(None, len(self._watched), 0):
                process_token().request(signum=sent.ident)
            return
        mask = signal.pthread_sigmask(signal.SIG_BLOCK, self._watched)
        signal.pthread_sigmask(signal.SIG_SETMASK, mask)

    def take(self) -> bool:
        """Read the signals that have arrived and request the cancellation
        for them, without waiting for one. ``False`` once no more can come.

        On any thread but the main one, which a signal's handler could
        interrupt here (see ``CancellationToken.is_set``).
        """
        with self._taking:
            self._look_in_the_kernel()
            try:
                data = os.read(self._read_fd, 1024)
            except BlockingIOError:
                return True
            except OSError:
                return False
            for signum in data:
                if signum in self._watched:
                    process_token().request(signum=signum)
            # Empty: `close` has closed the write end.
            return bool(data)

    def close(self) -> None:
        """Restore the previous wakeup fd and stop the watcher thread.

        Order matters: the wakeup fd is restored *before* this closes
        its own write end, so a signal arriving in between writes to
        whatever the caller had registered before this watcher existed
        (or nowhere, if it was -1) rather than to an fd this is about to
        close. Closing the write end afterwards is what actually unblocks
        the watcher thread's own wait -- a closed write end on a
        pipe delivers EOF to the reader at once, *provided every copy of
        it is closed* -- a forked child inherits its own copy of both
        pipe fds (see ``_reset_signal_state_in_fork_child``), and a pipe
        reports EOF only once every writer has closed its own copy, not
        just this process's.

        A thread that asks the token meanwhile may be in :meth:`take`, or on
        its way there, so the read end is closed under the same lock and its
        number forgotten: another file may have that number next.
        """
        global _active_watcher
        signal.set_wakeup_fd(self._previous_wakeup_fd)
        _active_watcher = None
        process_token().take_signals_with(None)
        os.close(self._write_fd)
        self._thread.join(timeout=5.0)
        if not self._thread.is_alive():
            with self._taking:
                read_fd, self._read_fd = self._read_fd, -1
                os.close(read_fd)
                if self._kernel_queue is not None:
                    self._kernel_queue.close()
                    self._kernel_queue = None
        # else: something else still holds a copy of the write end open
        # (ordinarily `_reset_signal_state_in_fork_child` failing to run,
        # or running before this watcher was registered as active) and
        # the thread is still waiting for `_read_fd` --
        # closing it out from under that wait is unsafe (another
        # thread could reopen the same fd number in between), so this
        # leaves it open rather than risk that; it is reclaimed when the
        # process exits either way.


#: The one `_SignalWatcher` currently armed in this process, or `None` --
#: read by `_reset_signal_state_in_fork_child` in every child this
#: process ever forks (see that function's own docstring). Set by
#: `_SignalWatcher.__init__`, cleared by its own `close()`.
_active_watcher: _SignalWatcher | None = None


def _reset_signal_state_in_fork_child() -> None:
    """Undo a forked child's inherited wakeup-fd arming (issue #404).

    A forked child -- ``plugins.python_eval``'s sandboxed-code child is
    the one example in this codebase -- inherits both CPython's own
    process-global ``signal.set_wakeup_fd`` setting and the watcher's two
    pipe fds: ``fork``, unlike ``exec``, duplicates the whole fd table,
    and close-on-exec only takes effect on an actual ``exec``, which a
    plugin that never execs (python_eval runs Python in the child, not a
    new program) never reaches. Left alone, while a watcher is armed,
    that has two consequences for a signal landing in the child before
    its own code gets a chance to reset its handlers (``python_eval``
    does, but only after this hook has already run):

      (a) the child's own low-level signal trampoline would still write
          into the *parent*'s wakeup pipe -- a SIGTERM delivered to the
          child (the same process group as the parent) would cancel the
          parent's run, not just end the child.
      (b) the child keeps its own copy of both pipe fds open for as long
          as it lives. A pipe only reports EOF once every copy of its
          write end, across every process, is closed -- so
          :meth:`_SignalWatcher.close` closing the parent's own write end
          is not enough while such a child survives, and its
          ``join(timeout=5.0)`` would wait out the full five seconds
          every time.

    A branch could also be in :meth:`_SignalWatcher.take` when another one
    forks. The child has the lock then as that branch held it, and nobody
    who gives it back, so its token must not call that any more.

    Registered once, at module import time, via
    ``os.register_at_fork(after_in_child=...)`` -- it runs in *every*
    child this process ever forks, armed watcher or not, but is a no-op
    (``_active_watcher`` is ``None``) whenever none is.
    """
    watcher = _active_watcher
    if watcher is None:
        return
    signal.set_wakeup_fd(-1)
    process_token().take_signals_with(None)
    for fd in (watcher._read_fd, watcher._write_fd):
        try:
            os.close(fd)
        except OSError:
            pass


if os.name == "posix" and hasattr(os, "register_at_fork"):
    os.register_at_fork(after_in_child=_reset_signal_state_in_fork_child)


def _terminals() -> set[int]:
    """Which of stdout and stderr are the terminal that a hangup would come from,
    if it is still there."""
    found = set()
    for fd in (1, 2) if os.name == "posix" else ():
        with suppress(OSError):
            # Fails for a file, and for any other terminal.
            os.tcgetpgrp(fd)
            # Fails for a terminal that has closed, which macOS says of nothing else.
            os.write(fd, b"")
            found.add(fd)
    return found


def _write_to_nowhere(fds: set[int]) -> None:
    """For *fds* whose terminal has closed. What is still to be written there would
    fail, and Python itself would end with exit code 120 for it."""
    if fds:
        nowhere = os.open(os.devnull, os.O_WRONLY)
        for fd in fds:
            os.dup2(nowhere, fd)
        os.close(nowhere)


@contextmanager
def main_thread_waker() -> Iterator[Callable[[], None] | None]:
    """A call with which another thread interrupts a step of the main thread
    when the run's limit on its time is reached
    (``core.cancellation.CancellationToken.interruptible``).

    ``None`` where there is nothing to interrupt it with: off the main thread,
    on Windows, and in a program that uses this package, whose signals are its
    own. A step there that no program runs for ends by itself.

    SIGURG, because a process that has no handler for it ignores it.
    """
    if (
        threading.current_thread() is not threading.main_thread()
        or not process_token().armed
        or not hasattr(signal, "SIGURG")
    ):
        yield None
        return
    main = threading.get_ident()
    previous = signal.signal(
        signal.SIGURG, lambda _signum, _frame: get_token().interrupt_main_for_limit()
    )
    try:
        yield lambda: signal.pthread_kill(main, signal.SIGURG)
    finally:
        signal.signal(signal.SIGURG, previous)


@contextmanager
def sigterm_as_interrupt() -> Iterator[None]:
    """Make SIGINT/SIGTERM/SIGHUP cancel the ``with`` body's run promptly (#356).

    A no-op off the main thread, so it is always safe to wrap a CLI command
    body in this regardless of how that command happens to be invoked.
    """
    if threading.current_thread() is not threading.main_thread():
        yield
        return

    token = process_token()
    token.reset()
    token.arm()
    terminals = _terminals()
    signal_count = _SignalCount()
    # POSIX only: `signal.set_wakeup_fd` requires a *socket* handle on
    # Windows, not a plain `os.pipe()` fd -- an unarmed watcher there
    # leaves this exactly as it was before #404 (the main-thread handler
    # alone), not worse.
    watcher = _SignalWatcher() if os.name == "posix" else None
    previous_sigint = signal.signal(
        signal.SIGINT, _make_handler(KeyboardInterrupt, signal_count)
    )
    previous_sigterm = signal.signal(
        signal.SIGTERM, _make_handler(SigTermInterrupt, signal_count)
    )
    # SIGHUP is installed only when the platform has one (not Windows) and
    # it isn't already ignored on entry -- a caller that ran `cof` under
    # `nohup` (or otherwise set SIG_IGN) means it, and a hangup can't reach
    # an ignored handler anyway, so leave it exactly as found and never
    # touch it again on the way out either.
    install_sighup = (
        hasattr(signal, "SIGHUP")
        and signal.getsignal(signal.SIGHUP) is not signal.SIG_IGN
    )
    previous_sighup = (
        signal.signal(signal.SIGHUP, _make_handler(SigHupInterrupt, signal_count))
        if install_sighup
        else None
    )
    try:
        yield
    finally:
        # Read before `token.reset()` clears it below: whether *this* run
        # was cancelled by any signal, not just SIGHUP, decides whether
        # SIGHUP is left ignored past this point (#357 follow-up).
        cancelled = token.is_set() or token.has_outlived_hangup
        signal.signal(signal.SIGINT, previous_sigint)
        signal.signal(signal.SIGTERM, previous_sigterm)
        if install_sighup:
            # A cancelled run still has `--out` and the `--last` stash to
            # write after this scope exits (`cli.app`, outside this
            # `with`) — `runtime.persistence` is already written by this
            # point, inside `run()` while these handlers were still
            # installed. A SIGHUP landing in that window must not revert
            # to whatever handler was here before (SIG_DFL would kill the
            # process outright) and undo that write. Set SIG_IGN only now,
            # once no step can start a new child to inherit it — never
            # inside the handler itself, see the module docstring. The same for
            # a run that has outlived a hangup, which may tell of itself again.
            # Any other run restores exactly what it found, as always.
            signal.signal(
                signal.SIGHUP, signal.SIG_IGN if cancelled else previous_sighup
            )
        if watcher is not None:
            watcher.close()
        _write_to_nowhere(terminals - _terminals())
        token.disarm()
        token.reset()
