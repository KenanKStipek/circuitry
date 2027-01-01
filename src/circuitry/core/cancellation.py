"""Run-wide cancellation: SIGINT/SIGTERM/SIGHUP stop a run promptly (#356).

A real SIGINT/SIGTERM only ever raises ``KeyboardInterrupt``/
``SigTermInterrupt`` (see ``cli.interrupts``) in the *main* thread — that is
how CPython signal delivery works. A tree-flow ``dynamic``/``loop`` branch
running on a ``ThreadPoolExecutor`` worker thread never sees that exception,
so without this module a cancelled run's queued branches would still all
start and its running branches would run to completion before the process
could exit (#356's "leaving the `with` block waits for every submitted
branch").

:class:`CancellationToken` is the shared, run-wide answer: one instance per
`cof run`/`run-library` invocation, installed by
``cli.interrupts.sigterm_as_interrupt``. Its ``_SignalWatcher`` thread
calls :meth:`request` first, directly off the raw SIGINT/SIGTERM/SIGHUP
itself (#404), or a branch that asks the token before that thread gets its
turn does (#1152) — the main-thread handler also calls it, idempotently, but
no longer relies on its return value to tell a first signal from a
second (``cli.interrupts._SignalCount`` does that instead). Worker-thread
code that would otherwise block
indefinitely without ever checking back in with the main thread — a retry
backoff sleep, a concurrency-slot wait, the next loop iteration — polls it
instead:

  - :meth:`check` / :meth:`sleep_or_raise` raise :class:`RunCancelledBySignal`, a
    ``BaseException`` (not ``Exception``) so it propagates through
    ``dynamic``/``loop``/``use``'s own ``except Exception`` the same way a
    real ``KeyboardInterrupt`` already does, and is recognized as a
    cancellation (not an ordinary failure) by their shared
    ``is_cancellation = not isinstance(exc, Exception)`` check.
  - :meth:`track` registers a subprocess so that :meth:`request` can kill
    it the moment cancellation is requested, regardless of which thread
    started it — its whole process group, via :func:`kill_process_group`,
    when it was started with ``start_new_session=True`` and so is its own
    process-group leader (:func:`run_tracked`, whenever a SIGINT/SIGTERM
    handler is actually installed — see :attr:`CancellationToken.armed`);
    just the process itself otherwise, since ``killpg`` on a process still
    sharing this interpreter's own process group would take this process
    down with it (#357).

A queued-but-not-yet-started ``ThreadPoolExecutor`` future is handled
separately, by ``executor.shutdown(cancel_futures=True)`` at each tree-flow
call site — stdlib concurrent.futures already refuses to start a cancelled
future, which is simpler and more precise than anything this module could
add on top.
"""

from __future__ import annotations

import codecs
import contextvars
import io
import logging
import os
import queue
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable, Iterable, Iterator, Sequence
from concurrent.futures import Executor, Future
from contextlib import contextmanager, suppress
from dataclasses import dataclass, field
from multiprocessing.process import BaseProcess
from pathlib import Path
from typing import Any, TypeVar

from .. import output
from .output_limit import OutputLimit, OutputLimitExceeded, step_output_limit
from .programs_of_run import program_env, program_stdin

logger = logging.getLogger(__name__)

_T = TypeVar("_T")

#: Set (to a count, so nested cleanup scopes compose) while the current
#: context is inside :meth:`CancellationToken.cleanup` — a module-level
#: ``ContextVar``, not an attribute on the token, so it can suppress
#: cancellation for exactly the thread(s) running a ``finally:`` block
#: without affecting any other branch still running concurrently. See
#: :func:`submit_with_context` for how it reaches a worker thread at all.
_cleanup_depth: contextvars.ContextVar[int] = contextvars.ContextVar(
    "circuitry_cancellation_cleanup_depth", default=0
)


class RunCancelledBySignal(BaseException):
    """A run was cancelled (SIGINT/SIGTERM) while this code was waiting.

    Deliberately a direct ``BaseException`` subclass, not ``Exception``
    (nor ``KeyboardInterrupt`` — that is reserved for what a real signal
    raises in the main thread; this is raised by worker-thread code
    polling :class:`CancellationToken` instead) — see the module
    docstring for why that distinction matters to every container's own
    cancellation check.
    """


class RunLimitInterrupt(KeyboardInterrupt):
    """Raised in the main thread when the run's limit on its time is reached
    in the middle of a step there (:meth:`CancellationToken.interruptible`).

    A ``KeyboardInterrupt``, like ``cli.interrupts.SigTermInterrupt``: it can
    come anywhere in a step, and nothing there may take it for a failure."""


#: Attribute name set on an exception a ``dynamic``'s own ``on_error:
#: fail`` (the default) deliberately let win over a signal detected at
#: the very same point — a signal that arrived during that dynamic's own
#: ``finally:``, right after its body already failed (#799). See
#: :func:`mark_signal_outranked_by_failure`.
_SIGNAL_OUTRANKED_ATTR = "_circuitry_signal_outranked_by_failure"


def mark_signal_outranked_by_failure(exc: BaseException) -> None:
    """Tag *exc* as an ordinary failure a ``dynamic``'s own ``on_error:
    fail`` chose over a signal detected at the same point (#799's own
    row 3: the existing rule that a failure isn't masked by a later
    signal) — checked by :func:`signal_outranked_by_failure`.

    Mutates *exc* in place (a plain attribute, not a wrapt) so the same
    exception instance re-raised unchanged by every ancestor in between
    (``except BaseException as e: ... raise e`` — the common shape
    every container's own cancellation handling uses) carries the tag
    all the way up without each one needing to re-apply it.
    """
    setattr(exc, _SIGNAL_OUTRANKED_ATTR, True)


def signal_outranked_by_failure(exc: BaseException) -> bool:
    """True once :func:`mark_signal_outranked_by_failure` tagged *exc*.

    An ancestor's own ``CancellationToken.is_set()`` fallback (`use.py`'s
    own tree-branch case, #796: a killed subprocess surfaces as an
    ordinary ``Exception``, not the ``BaseException`` a real signal
    raises, so that fallback re-detects it from the token directly) must
    not re-convert a *tagged* exception back into a cancellation: the
    decision that this exact failure outranks the very signal the token
    still reports as set was already made where *exc* was raised, and
    has to stick all the way to the root (#799) — re-detecting it here
    too would mask that decision exactly the way issue #799 itself was
    filed on.
    """
    return bool(getattr(exc, _SIGNAL_OUTRANKED_ATTR, False))


def copy_signal_outranked_tag(src: BaseException, dst: BaseException) -> None:
    """Copy :func:`mark_signal_outranked_by_failure`'s own tag from *src*
    onto *dst*, if present — every ``raise RuntimeError(f"{path}: {e}")
    from e`` a chain/tree/loop/named ``if`` container wraps a child's
    own failure in (so its own `meta.error` names the child's path) would
    otherwise create a brand-new exception that silently drops the tag,
    even though it is the *same* already-settled "failure outranks the
    signal" decision travelling one level further up (#799).
    """
    if signal_outranked_by_failure(src):
        mark_signal_outranked_by_failure(dst)


def kill_process_group(proc: subprocess.Popen[str] | subprocess.Popen[bytes]) -> None:
    """Best-effort SIGKILL of *proc*'s whole process group.

    No-op once the process has already exited. POSIX only — Windows gets
    no process-group isolation here (``start_new_session`` is a POSIX
    concept), so a cancelled run on Windows falls back to killing just the
    immediate child, the same as before this module existed.

    Public: ``plugins._subprocess.run_binary`` reuses this same helper for
    its own (pre-existing) per-call timeout kill, so a timed-out subprocess
    and a cancelled one are torn down identically.

    A child only ever gets its own process group when it was started with
    ``start_new_session=True`` — :func:`run_tracked` only does that while
    :attr:`CancellationToken.armed` is set (#357). Otherwise the
    child's ``pgid`` *is* this interpreter's own ``getpgrp()``, so
    ``killpg`` on it would SIGKILL this process and its whole group along
    with the child — e.g. an unarmed timeout under the SDK, the MCP
    server, or any embedder that never installs ``cof run``'s signal
    handler. Guard against that case and kill just the child instead.

    ``PermissionError`` is ignored the same as ``ProcessLookupError``
    (#385): once
    this call's own ``killpg`` has killed the group's last live member,
    that member is a zombie until something actually ``wait()``s on it
    (:func:`_communicate_promptly`/``run_tracked``'s own cleanup, which
    can run later than this) — on macOS, a further ``killpg`` at that
    pgid before the reap raises ``EPERM``, not ``ESRCH``, even sending
    the exact same signal to the exact same, still-correctly-owned pgid
    (confirmed directly: ``killpg(pgid, SIGKILL)`` a second time on a
    pgid whose one member a first ``SIGKILL`` already killed but nothing
    has reaped yet reliably raises ``PermissionError``, every time, on
    this platform). Not pgid reuse by some unrelated process: a reused
    pgid would belong to this same user on an ordinary dev machine, and
    ``killpg`` to a group you own does not raise ``EPERM`` — best-effort,
    same as the rest of this function.
    """
    if proc.poll() is not None:
        return
    if os.name != "posix":
        try:
            proc.kill()
        except OSError:
            pass
        return
    try:
        pgid = os.getpgid(proc.pid)
    except ProcessLookupError:
        return
    if pgid == os.getpgrp():
        try:
            proc.kill()
        except (ProcessLookupError, PermissionError):
            pass
        return
    try:
        os.killpg(pgid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass


def _isolated_pgid(
    proc: subprocess.Popen[str] | subprocess.Popen[bytes],
) -> int | None:
    """*proc*'s own process-group id, only when it is isolated in one of
    its own -- i.e. exactly the case :func:`kill_process_group` itself
    already treats as safe to ``killpg`` -- else ``None`` (#385).

    Captured once, right after ``Popen``, by :func:`run_tracked`: a pgid
    can never be reused while any process in it is still alive, so this
    stays valid for repeat kills for as long as the group has a single
    member left, including one born from a fork after the first kill
    (see :func:`_repeat_group_kill`).
    """
    if os.name != "posix":
        return None
    pid = getattr(proc, "pid", None)
    if pid is None:
        return None
    try:
        pgid = os.getpgid(pid)
    except ProcessLookupError:
        return None
    return None if pgid == os.getpgrp() else pgid


def _repeat_group_kill(pgid: int | None) -> bool:
    """``os.killpg(pgid, SIGKILL)`` again, ignoring ``ProcessLookupError``
    (the whole group is already gone) and ``PermissionError`` (the
    group's last live member is now a zombie nothing has reaped yet --
    see :func:`kill_process_group`'s own docstring for why that, not
    pgid reuse, is what actually raises it here) (#385).

    A real production race, not just a quirk of this suite's own test
    scripts: ``bash -c "a; b"`` forks a *child* process to run a non-tail
    command like ``b`` rather than exec'ing into it (macOS's /bin/bash
    3.2 always does this; other shells can too for a background job, a
    subshell, a pipeline stage). If a cancellation's own
    :func:`kill_process_group` call (a single ``killpg``) lands in the
    narrow window between that ``fork()`` and the new child actually
    joining its parent's process group at the kernel level, the new
    child is not yet a member of the group the signal was multicast to
    and survives it, invisibly: it keeps running, and because it
    inherited the same stdout/stderr pipes, ``_communicate_promptly``
    never sees EOF until it does. Calling this again on every slice
    while cancellation stays set (:func:`_communicate_promptly`) closes
    that window within one poll interval regardless of when exactly the
    fork lost the first race -- a pgid can never be reused while any
    member of it is still alive, so repeating the same ``killpg`` is
    always safe, never reaches a different, unrelated process.

    Returns whether this call found the group already gone
    (``ProcessLookupError``, i.e. ``ESRCH``) -- the one outcome that
    actually means the pgid is now free for the kernel to reuse; a live
    member or an unreaped zombie (``PermissionError``, see
    :func:`kill_process_group`'s own docstring) both still own it.
    :func:`_communicate_promptly`'s own retry loop stops calling this
    again for the same pgid once it returns ``True`` (#411): the leader
    that could fork the escaping child this function exists to keep
    chasing is itself gone the moment ``killpg`` reports ``ESRCH``, so
    there is nothing left in this group for a further call to reach,
    and continuing to call it for as long as something outside the
    group still holds the step's own pipe open would otherwise leave a
    window for that now-free pgid to be reused.
    """
    if pgid is None:
        return True
    try:
        os.killpg(pgid, signal.SIGKILL)
    except ProcessLookupError:
        return True
    except PermissionError:
        pass
    return False


def kill_tracked_process(proc: BaseProcess) -> None:
    """Best-effort SIGKILL of *proc*'s own pid only -- never a process group
    (#357 follow-up).

    Unlike :func:`kill_process_group`, which kills a ``subprocess.Popen``
    started with ``start_new_session=True`` (its own session leader) via
    ``killpg``, ``plugins.python_eval``'s sandboxed child is a
    ``multiprocessing.Process`` started in cof's own process group, not its
    own session -- ``killpg`` would SIGKILL this interpreter and its whole
    process group right along with the child. ``Process.kill()`` already
    targets only the child's own pid, so there is no group-vs-pid branch to
    make here, unlike :func:`kill_process_group`.
    """
    if proc.is_alive():
        try:
            proc.kill()
        except (OSError, ValueError):
            pass


#: Bound at import time, not read off `threading.Event` fresh inside
#: :meth:`CancellationToken.reset`: a test that monkeypatches
#: `threading.Event` itself for its own duration (e.g.
#: `test_as_completed_promptly_no_longer_uses_a_private_threading_event`)
#: must not also break every *other* test's own autouse teardown calling
#: `reset()` -- this name was already bound to the real class long before
#: any such patch could apply.
_Event = threading.Event

#: How long a second signal waits for processes that other threads are just
#: starting. A start is over in milliseconds, unless its program is on a disk
#: that doesn't answer.
_START_WAIT_SECONDS = 5.0

#: SIGKILL and SIGTERM, and how long one program can get its own before another one does.
_SIGNALS_OF_A_SHUTDOWN = (9, 15)
_SHUTDOWN_SECONDS = 1.0

#: How long it goes on killing what a process group still has.
_GROUP_END_SECONDS = 1.0


@dataclass(frozen=True)
class _Tracked:
    """What a second signal, and mostly the first one already, kills."""

    #: Only a second signal does: a `finally:` started it (#796), or it is a
    #: service on its way into its record.
    spared: bool
    #: The group of its own that it is in, which can outlive it.
    pgid: int | None = None


class CancellationToken:
    """Run-wide cancellation flag plus the subprocess registry it kills.

    One instance backs an entire `cof run`/`run-library` invocation — see
    the module docstring. Not thread-local: the whole point is that a
    signal, delivered to the main thread only, must be visible to every
    worker thread a tree-flow branch is running on.
    """

    def __init__(self, parent: CancellationToken | None = None) -> None:
        self._event = _Event()
        #: The token of the process, for that of a run with a limit
        #: (:func:`limited_run`). What stops the process stops the run, too.
        self._parent = parent
        #: The runs with a limit that are going on. Their processes are theirs.
        self._runs: dict[CancellationToken, None] = {}
        #: Says why the run's limit stops it, or ``None`` while it doesn't.
        self._limit_reached: Callable[[], str | None] | None = None
        #: Whether the main thread is inside :meth:`interruptible`.
        self._main_interruptible = False
        # No lock around any of what follows. A signal's handler reads it on
        # the main thread, wherever that was interrupted, and for a second
        # signal waits there for what other threads are starting: one that
        # needed a lock which the main thread had just taken would never get
        # there (#1083). Instead each side says what it does before it looks
        # at what the other said (`track` and `request`, `starting` and
        # `end_process`), and each step is a single operation on a dict, a set
        # or an attribute, which no other thread sees the half of.
        #: Every process that :meth:`track` has.
        self._processes: dict[
            subprocess.Popen[str] | subprocess.Popen[bytes], _Tracked
        ] = {}
        #: python_eval's own sandboxed child (#357 follow-up) -- tracked
        #: separately from `_processes`, not folded into the same dict,
        #: because it is killed differently: `kill_tracked_process` (pid
        #: only, never `killpg`) rather than `kill_process_group`.
        self._mp_processes: dict[BaseProcess, _Tracked] = {}
        #: Every folder of :func:`temporary_folder` that is there now.
        self._folders: set[str] = set()
        self._signum: int | None = None
        self._armed = False
        #: See :meth:`take_signals_with`.
        self._take_signals: Callable[[], object] | None = None
        #: There once a second signal is ending this process; what
        #: :meth:`_wait_for_the_end` waits for, which only :meth:`reset` sets.
        self._ending: threading.Event | None = None
        #: One for each time that a thread is inside :meth:`starting`.
        self._others_starting: set[object] = set()
        self._main_starting = 0
        #: The exit code of a second signal that found the main thread there.
        self._exit_code_after_start: int | None = None
        #: What that signal has to say.
        self._last_words = ""
        #: One for each time that a thread is inside :meth:`waiting_for_a_person`.
        self._questions: set[object] = set()
        #: See :meth:`puts_aside`. What to say then, for each open question.
        self._outliving: dict[object, str] = {}
        #: Held from where the run is put aside: no question closes any more then. The
        #: main thread can come to its own question in the handler.
        self._closing = threading.RLock()
        #: While the main thread is inside :meth:`opening_a_question`.
        self._main_opens = False
        #: Whether a signal that puts the run aside has found it there.
        self._was_put_aside_too_early = False
        #: See :meth:`outlives_hangup`. Has at most one entry.
        self._hangup: dict[str, bool] = {}
        #: Set while somebody writes an answer in an editor on this terminal
        #: (``ask.drawn_terminal``). See :meth:`leaves_alone`.
        self.has_editor = False

    def reset(self) -> None:
        """Clear cancellation state for a fresh run.

        Called when `cof run`'s own signal-handling scope is entered and
        exited (``cli.interrupts.sigterm_as_interrupt``) — this token is a
        module-level singleton (:func:`get_token`), so a test harness or an
        embedder running several orchestrations in one process must not see
        an earlier run's cancellation leak into the next one.

        Builds a fresh :class:`threading.Event` rather than calling
        ``clear()`` on the existing one: ``sigterm_as_interrupt`` only
        ever calls this before its own handlers are installed or after
        they've been restored, but that does not mean a signal landing
        on either call can't reach a handler that could leak this lock.
        The *default* SIGINT handler installed at either of those
        points still raises ``KeyboardInterrupt`` asynchronously,
        same as always, and :meth:`request`'s own ``Event.set()`` (the
        one call on this object that *does* still touch its lock, since
        :meth:`sleep_or_raise` is lock-free on the main thread) could
        already have left that lock owned by the time this runs -- in
        which case the old ``clear()`` call would try to take the same
        non-reentrant lock on the same thread and deadlock this method,
        and every later run in the same process, forever. Replacing the
        object outright instead of touching its lock makes that leak (if
        one ever happened) irrelevant: nothing ever touches the old
        ``Event`` again. Safe because no worker thread ever waits on
        :attr:`_event` at either call site this runs from -- entry, before
        any branch exists; exit, after every one has already been joined.
        """
        self._event = _Event()
        self._processes.clear()
        self._mp_processes.clear()
        self._folders.clear()
        self._signum = None
        self._exit_code_after_start = None
        self._hangup = {}
        self.has_editor = False
        ending, self._ending = self._ending, None
        if ending is not None:
            ending.set()

    def request(self, signum: int | None = None) -> bool:
        """Request cancellation, killing every tracked process group now --
        except one a `finally:` already has running (#796; see
        :meth:`end_process` for how that one still goes down on a genuine
        second signal).

        *signum*, when given, names the signal that caused this (SIGINT vs
        SIGTERM) — see :attr:`signum`; a :class:`RunCancelledBySignal` raised by a
        worker-thread poll carries no signal of its own, so ``runtime_shim``
        reads it from here instead to still pick exit code 143 over 130
        when it is this token's own ``RunCancelledBySignal`` (not the main thread's
        ``SigTermInterrupt``) that happens to reach the top first.

        A process :meth:`track`/:meth:`track_process` registered while
        ``in_cleanup()`` was true -- a `finally:` block's own running step
        -- always survives this call: the docs promise a `finally:` a
        best-effort run in full, and killing its own process group out
        from under it the instant a signal lands would cut it short
        exactly as before #796. Not gated on whether this is literally
        the first call: :class:`_SignalWatcher` and the main-thread
        handler both call this for the very same first signal (one
        ordinarily racing the other, see below), so a flag read fresh
        from :attr:`_event` on every call can't tell that apart from a
        second, genuine signal arriving later -- it would read exactly
        the same ``False`` either way, and ``cli.interrupts``'s own
        handler -- the one place that *does* know the difference, via its
        own ``_SignalCount`` -- never calls this a second time at all
        (#404/#555: a repeated call risks the same stuck-``Condition``
        exposure this method's own ``Event.set()`` call already guards
        against below). It calls :meth:`end_process`
        instead, which never touches :attr:`_event`.

        Returns ``True`` the first time this is called (this call is the
        one that triggered cancellation); ``False`` if a prior call already
        did. Nothing uses that return value for the first/second-signal
        decision any more (#404): ``cli.interrupts``' watcher thread
        ordinarily calls this before the main-thread handler gets a
        chance to, so by the time the handler's own call happens, even
        for a genuinely first signal, it would already read ``False`` --
        ``cli.interrupts._SignalCount`` tracks that instead, independent
        of this call's own return value.

        A signal that isn't for the run requests nothing (:meth:`leaves_alone`), nor
        does one that puts it aside: no ``finally:`` may begin then.
        """
        if signum is not None and (self.leaves_alone(signum) or self.puts_aside(signum)):
            return False
        first = not self._event.is_set()
        if first:
            if signum is not None:
                self._signum = signum
            # Only ever set once: a repeat call -- the watcher thread's
            # own, racing the main thread's handler, or a second
            # signal's handler that reaches here regardless -- skips
            # `Event.set()`'s own `Condition`-backed call outright
            # rather than taking its lock again for no reason, the same
            # #555 exposure against this token's own `Event` instead of
            # a `Future`'s.
            self._event.set()
        procs = [p for p, known in self._processes.copy().items() if not known.spared]
        mp_procs = [
            p for p, known in self._mp_processes.copy().items() if not known.spared
        ]
        for proc in procs:
            kill_process_group(proc)
        for mp_proc in mp_procs:
            kill_tracked_process(mp_proc)
        for run in self._runs.copy():
            run.request(signum)
        return first

    def end_process(self, exit_code: int, last_words: str = "") -> None:
        """Kill every process of the run, remove what :func:`temporary_folder`
        has made, and end this process with *exit_code*: what
        ``cli.interrupts``'s handler does for a genuine *second* SIGINT/SIGTERM
        (#796, #1083). Main thread only.

        Every process, not just the ones that :meth:`request` spares: this
        can come before the first signal's own ``request()`` has killed the
        others, or in the middle of it.

        One that is being started isn't in the list yet, and ending now would
        leave it running. For one that another thread starts, this waits until
        it is; no other start begins meanwhile (see :meth:`starting`). When
        the main thread itself is starting one, which this handler has
        interrupted, it returns, and the end of that start calls this again.
        One more signal waits for no start any more.

        *last_words* go to stderr, when the terminal is as it was.

        A step on another thread whose process dies here gets no further than
        :meth:`track`, so nothing records its end, or goes on after it.

        Never another call to :meth:`request`: that call's own docstring
        explains why ``cli.interrupts`` must not call it a second time at all
        (#404/#555 -- a repeat touches :attr:`_event`'s own
        ``Condition``-backed lock, which a first signal's handler raising
        mid-release of could leave stuck forever).
        """
        if self._main_starting and self._exit_code_after_start is None:
            self._last_words = last_words
            self._exit_code_after_start = exit_code
            return
        if self._ending is None:
            self._ending = _Event()
            if output.put_terminal_back is not None:
                output.put_terminal_back()
            deadline = time.monotonic() + _START_WAIT_SECONDS
            while self._others_starting and time.monotonic() < deadline:
                time.sleep(0.001)
        self._kill_every_process()
        for token in (self, *self._every_run()):
            for folder in token._folders.copy():
                shutil.rmtree(folder, ignore_errors=True)
        if last_words:
            with suppress(OSError):
                os.write(2, last_words.encode())
        os._exit(exit_code)

    def _kill_every_process(self) -> None:
        procs = self._processes.copy()
        mp_procs = self._mp_processes.copy()
        for run in self._every_run():
            procs.update(run._processes.copy())
            mp_procs.update(run._mp_processes.copy())
        for proc in procs:
            kill_process_group(proc)
        for mp_proc in mp_procs:
            kill_tracked_process(mp_proc)
        # One kill can miss what a member of a group is just forking (see
        # `_repeat_group_kill`), and there is no later slice here to try
        # again in. A group is only gone once its leader has been waited on;
        # nobody needs that one's exit code any more.
        groups = {known.pgid for known in procs.values() if known.pgid is not None}
        deadline = time.monotonic() + _GROUP_END_SECONDS
        while True:
            for pgid in groups:
                try:
                    os.waitpid(pgid, os.WNOHANG)
                except ChildProcessError:
                    pass
            groups = {pgid for pgid in groups if not _repeat_group_kill(pgid)}
            if not groups or time.monotonic() >= deadline:
                return
            time.sleep(0.001)

    def _every_run(self) -> Iterator[CancellationToken]:
        for run in self._runs.copy():
            yield run
            yield from run._every_run()

    @contextmanager
    def starting(self) -> Iterator[None]:
        """Around the start of a process, until :meth:`track` or
        :meth:`track_process` has it: a second signal doesn't end this
        process in between, and leave the new one running (#1083).

        On the main thread the signal's handler can't wait for this to be
        over, since it runs in the middle of it, so it only leaves word here.
        Another thread starts nothing any more once a second signal has come.

        Raises as :meth:`check` does, right before the start: a first signal
        may have come since the step began, while it waited for a lock, say.
        """
        if self._parent is not None:
            with self._parent.starting():
                self.check()
                yield
            return
        if threading.current_thread() is threading.main_thread():
            self.check()
            self._main_starting += 1
            try:
                yield
            finally:
                self._main_starting -= 1
                exit_code = self._exit_code_after_start
                if exit_code is not None and not self._main_starting:
                    self.end_process(exit_code, self._last_words)
            return
        this_start = object()
        self._others_starting.add(this_start)
        while (ending := self._ending) is not None:
            self._others_starting.discard(this_start)
            ending.wait()
            self._others_starting.add(this_start)
        try:
            self.check()
            yield
        finally:
            self._others_starting.discard(this_start)

    @contextmanager
    def waiting_for_a_person(self) -> Iterator[None]:
        """While a question is open: whoever closes the terminal meanwhile can still
        answer it from another one, so a hangup doesn't stop the run."""
        this_question = object()
        self._questions.add(this_question)
        try:
            yield
        finally:
            self._questions.discard(this_question)

    def leaves_alone(self, signum: int) -> bool:
        """Whether *signum* changes nothing for the run: a hangup that it outlives,
        or a Ctrl-C while an editor has the terminal. That is for the editor, and the
        terminal sends it to every program in front. Once the run is being stopped,
        it is a second signal, as always."""
        if signum == getattr(signal, "SIGHUP", None):
            return self.outlives_hangup()
        return signum == signal.SIGINT and self.has_editor and not self._event.is_set()

    def can_be_put_aside(self, last_words: str) -> Callable[[], None]:
        """An open question from now on outlives this process, because the state of the
        run is saved beside it. Returns what ends that."""
        this_question = object()
        self._outliving[this_question] = last_words

        def end() -> None:
            with self._closing:
                self._outliving.pop(this_question, None)

        return end

    @contextmanager
    def opening_a_question(self, last_words: str) -> Iterator[Callable[[], None]]:
        """As :meth:`can_be_put_aside`, around the moment in which others begin to see the
        question: whoever does finds a run that can be put aside. A signal that comes in
        here waits until the question is there. So nothing in here may wait for another
        thread. On the main thread, this is inside a :func:`deferred_signal_region`."""
        is_main = threading.current_thread() is threading.main_thread()
        try:
            with self._closing:
                self._main_opens = is_main
                end = self.can_be_put_aside(last_words)
                try:
                    yield end
                except BaseException:
                    end()
                    raise
                finally:
                    self._main_opens = False
        finally:
            if is_main and self._was_put_aside_too_early:
                self._was_put_aside_too_early = False
                signal.raise_signal(signal.SIGTERM)

    def puts_aside(self, signum: int) -> bool:
        """Whether *signum* ends this process, and not the run: the computer shuts down
        while a question is open that can be answered later (#1052). The handler on the
        main thread does it, and nobody acts on the signal before. It asks this again,
        and if the question has got its answer since, the signal stops the run."""
        return signum == signal.SIGTERM and bool(self._outliving) and not self._event.is_set()

    def wait_for_shutdown(self, exit_code: int) -> None:
        """A step's program has ended with *exit_code*. A computer that shuts down ends every
        program, and that one can have got its signal before this process does. Then its step
        was cut off, and hasn't failed: a run that goes on begins it again. So as long as a
        SIGTERM would put the run aside, wait a moment for it."""
        ended_by = -exit_code if exit_code < 0 else exit_code - 128  # The latter is from a shell.
        if ended_by in _SIGNALS_OF_A_SHUTDOWN and self.puts_aside(signal.SIGTERM):
            time.sleep(_SHUTDOWN_SECONDS)

    def put_aside(self, exit_code: int) -> bool:
        """End this process, and leave the run to whoever answers it. Main thread only.
        False if the last question has just got its answer: then the signal is for the
        run. Else it returns only as :meth:`end_process` does, or because it has interrupted
        :meth:`opening_a_question`: then the signal comes again at the end of that."""
        with self._closing:
            if self._main_opens:
                self._was_put_aside_too_early = True
                return True
            last_words = "".join(self._outliving.copy().values())
            if last_words:
                self.end_process(exit_code, last_words)
        return bool(last_words)

    def outlives_hangup(self) -> bool:
        """Whether a SIGHUP leaves the run alone, which the first one decides. A
        terminal closes once, but can tell so twice, and two threads act on each
        time: the question can have its answer in between."""
        # A single operation, as everything here.
        return self._hangup.setdefault("is_outlived", bool(self._questions))

    @property
    def has_outlived_hangup(self) -> bool:
        """Whether the terminal has closed and the run went on."""
        return self._hangup.get("is_outlived", False)

    @property
    def signum(self) -> int | None:
        """The signal that triggered cancellation, or ``None`` if none has."""
        if self._signum is None and self._parent is not None:
            return self._parent.signum
        return self._signum

    def limit_error(self) -> str | None:
        """What the run says that its limit has stopped (``core.run_limits``),
        or ``None``: no limit is reached, or a signal came as well, which is
        what the run then ends with."""
        if self._limit_reached is None or self.signum is not None:
            return None
        return self._limit_reached()

    def raise_if_limit_stopped(self, failure: BaseException | None = None) -> None:
        """Raise :class:`RunCancelledBySignal` for a step that has failed once
        the run's limit was reached: its program was ended, or its request.
        Never inside :meth:`cleanup`, which no limit ends."""
        if not self.in_cleanup() and self.limit_error() is not None:
            raise RunCancelledBySignal() from failure

    @contextmanager
    def interruptible(self) -> Iterator[None]:
        """Around the call that a step makes. On the main thread, a limit on
        the run's time that is reached in here raises
        :class:`RunLimitInterrupt`, as a signal would, wherever that thread
        waits. Between two steps nothing is raised: the next one asks the
        token, and after the last one the run has done its work."""
        if (
            self._limit_reached is None
            or self.in_cleanup()
            or threading.current_thread() is not threading.main_thread()
        ):
            yield
            return
        before, self._main_interruptible = self._main_interruptible, True
        try:
            self.check()
            yield
        finally:
            self._main_interruptible = before

    def interrupt_main_for_limit(self) -> None:
        """What the handler of the limit's wake-up does (``cli.interrupts``),
        on the main thread."""
        if not self._main_interruptible or self.in_cleanup() or self.limit_error() is None:
            return
        self._main_interruptible = False
        if is_deferring_first_signal():
            defer_first_signal_exception(RunLimitInterrupt())
            return
        raise RunLimitInterrupt()

    def take_signals_with(self, take: Callable[[], object] | None) -> None:
        """Have a thread that asks this token call *take* first, or nothing
        any more (``None``).

        *take* calls :meth:`request` for a signal that has reached the process
        and that no thread has acted on yet
        (``cli.interrupts._SignalWatcher.take``). Without one -- the SDK, the
        MCP server, the REST host, Windows -- the token knows only what
        somebody has requested.
        """
        self._take_signals = take

    def is_set(self) -> bool:
        """Whether cancellation has been requested, or a signal is there that
        requests it.

        A signal counts from the moment it arrives, not from the moment the
        thread that waits for it gets its turn: a branch that runs on until
        then would start its next step (#1152). So the one that asks looks for
        itself.

        Never on the main thread. A signal's own handler runs there before
        anything that comes after it, this call included, and has requested
        the cancellation by then. It could also interrupt the look, which holds
        a lock that a handler must never wait for.
        """
        if self._event.is_set():
            return True
        if self._limit_reached is not None and self._limit_reached() is not None:
            return True
        if self._parent is not None:
            return self._parent.is_set()
        take = self._take_signals
        if take is None or threading.current_thread() is threading.main_thread():
            return False
        take()
        return self._event.is_set()

    @property
    def armed(self) -> bool:
        """Whether a SIGINT/SIGTERM handler is currently installed for this
        process (``cli.interrupts.sigterm_as_interrupt``'s own scope).

        :func:`run_tracked` only starts a tracked child in its own process
        group (``start_new_session``) while this is true (#356)
        — unarmed (an embedder: the SDK, the MCP server, the REST host, or
        a direct unit test of this module), a shell step keeps its normal
        controlling-terminal access (``ssh``/``sudo``/a credential prompt
        on ``/dev/tty``) and stays in this process's own group, so an
        external SIGKILL sent to that group still reaches it — at the
        cost of ``request()`` having no process group of its own to kill
        if that embedder is cancelled some other way.

        Always true for a run with a limit, which ends its programs itself.
        """
        return self._armed

    def arm(self) -> None:
        self._armed = True

    def disarm(self) -> None:
        self._armed = False

    def check(self, *, done: bool = False) -> None:
        """Raise :class:`RunCancelledBySignal` if cancellation has been
        requested — unless the current context is inside :meth:`cleanup`.

        *done* says that the run has come to the step that it ends after
        (``--until``): no limit counts then.
        """
        if done and self.limit_error() is not None:
            return
        if not self.in_cleanup() and self.is_set():
            raise RunCancelledBySignal("run cancelled")

    def sleep_or_raise(self, seconds: float) -> None:
        """Sleep up to *seconds*, raising :class:`RunCancelledBySignal` instead if
        cancellation is (or becomes) set before the sleep elapses.

        A cancellation-aware drop-in for ``time.sleep`` on any code path
        that might run on a worker thread — a real signal only ever
        interrupts a blocking ``time.sleep`` in the *main* thread. Inside
        :meth:`cleanup`, sleeps the full duration like plain ``time.sleep``
        instead — a retry backoff in a ``finally:`` must not abort early
        just because the run it's cleaning up from was already cancelled.

        Polls in short slices rather than one single wait for the whole
        backoff (#385 follow-up, same reasoning as
        :func:`as_completed_promptly`): a retry backoff can run on the
        *main* thread too (a sequential chain's own retry, not just a
        tree-flow worker's), and a single long wait there is exactly the
        kind of blocking call that defers a signal delivered to some
        *other* thread (a ``Live`` refresh thread, the MCP client's own
        pool thread) until it returns on its own — this thread never gets
        to execute the bytecode that would run the pending handler until
        then. Slicing the wait means this thread returns to bytecode at
        least every poll interval regardless of which thread the signal
        reached.

        On the *main* thread, each slice is a plain ``time.sleep`` plus
        :attr:`_event`'s lock-free :meth:`~threading.Event.is_set` --
        never :meth:`~threading.Event.wait` there: ``Event.wait`` sits on
        a ``threading.Condition``, whose pure-Python ``__exit__`` a first
        signal's own handler raising mid-release would leak, the same
        #555 mechanism found against a ``Future``'s lock, just against
        this token's ``Event`` instead -- and the main thread is exactly
        where that handler runs. A worker thread never runs a signal
        handler directly (CPython only ever raises one on the main
        thread), so it keeps the lower-latency ``Event.wait`` -- there
        is nothing for it to leak.
        """
        if self.in_cleanup():
            time.sleep(max(0.0, seconds))
            return
        remaining = max(0.0, seconds)
        # Lock-free on the main thread: `Event.wait` sits on a
        # `Condition`, whose own pure-Python `__exit__` a first signal's
        # handler raising mid-release would leak (the same #555
        # mechanism, against this token's own `Event` instead of a
        # `Future`'s) -- and the main thread is exactly where that
        # handler runs. `time.sleep` plus `Event.is_set()` (a plain
        # attribute read with no lock at all) has no such exposure: a
        # signal interrupts the sleep itself, the same way it always
        # interrupted a bare `time.sleep` before this module existed.
        # Worker threads never run a signal handler
        # directly (CPython only ever raises one on the main thread), so
        # they keep the lower-latency `Event.wait` -- it has nothing to
        # leak there.
        on_main_thread = threading.current_thread() is threading.main_thread()
        while True:
            slice_seconds = min(remaining, _SIGNAL_POLL_SECONDS)
            if on_main_thread:
                time.sleep(slice_seconds)
            else:
                self._event.wait(timeout=slice_seconds)
            # Asked after the last slice too: what follows it is an attempt.
            if self.is_set():
                raise RunCancelledBySignal("run cancelled during backoff")
            remaining -= _SIGNAL_POLL_SECONDS
            if remaining <= 0:
                break

    def in_cleanup(self) -> bool:
        """Whether the current context is inside this token's own
        :meth:`cleanup` scope — see :meth:`check`/:meth:`sleep_or_raise`."""
        return _cleanup_depth.get() > 0

    @contextmanager
    def cleanup(self) -> Iterator[None]:
        """Suppress :meth:`check`/:meth:`sleep_or_raise` for the current
        context (and any worker thread started inside it via
        :func:`submit_with_context`) while a ``finally:`` block runs.

        A run's ``finally:`` must still run to completion after the run it
        is cleaning up from was cancelled (#356) — without this, the first
        signal's own ``is_set()`` would make every nested
        dynamic/loop/use/conditional inside that ``finally:`` immediately
        raise :class:`RunCancelledBySignal` the moment it next polls the
        token, abandoning the rest of the ``finally:`` list. A *second*
        signal arriving during cleanup is unaffected by this: the signal
        handler (``cli.interrupts``) kills every tracked process and calls
        ``os._exit`` directly, without going through :meth:`check` at all.

        A *first* signal landing while this scope is active (#796) is
        parked the same way, but by ``cli.interrupts``'s own handler, not
        this method: :meth:`in_cleanup` makes it defer the real
        ``SigTermInterrupt``/``KeyboardInterrupt``/``SigHupInterrupt`` it
        would otherwise raise straight into whatever bytecode a `finally:`
        step's own blocking wait happens to be running, exactly like
        :func:`deferred_signal_region` already does for a lock a worker
        thread also holds. This method's own exit is what lets that
        parked exception go once the *outermost* ``cleanup()`` scope is
        done -- :func:`check_deferred_signal`, called below only once
        ``_cleanup_depth`` has unwound to 0, so a `finally:` nested inside
        another one (a dynamic's own `finally:` that itself contains a
        dynamic with its own `finally:`) only raises once the outer one
        has finished too.

        A ``contextvars.ContextVar``, not a plain counter on ``self``: it
        must suppress cancellation only for the thread(s) actually running
        this ``finally:``, never for an unrelated branch still running
        concurrently elsewhere in the same cancelled run.
        """
        token = _cleanup_depth.set(_cleanup_depth.get() + 1)
        try:
            yield
        finally:
            _cleanup_depth.reset(token)
            if _cleanup_depth.get() == 0:
                check_deferred_signal()

    @contextmanager
    def track(
        self,
        proc: subprocess.Popen[str] | subprocess.Popen[bytes],
        *,
        spared: bool = False,
    ) -> Iterator[None]:
        """Register *proc* so :meth:`request` kills it too, or, when it is
        *spared*, only :meth:`end_process`. Enter it inside
        :meth:`starting`, together with what starts *proc*.

        Killed via :func:`kill_process_group`, which only ``killpg``'s
        *proc*'s whole process group when it is that group's own leader
        (POSIX, started with ``start_new_session=True``) — otherwise it
        falls back to killing just *proc* itself, since *proc* sharing this
        interpreter's own process group would mean a group-kill took this
        process down with it too (#357).

        :meth:`starting` already calls :meth:`check` before ``Popen``,
        but cancellation can still be requested in the gap between that
        check and this registration -- :meth:`request` only kills the
        processes it can already see, so a process added right after it
        took its snapshot would otherwise run to completion unseen (#357).
        Close that race here: if cancellation is already set
        the moment *proc* is registered, kill it immediately.

        Registered with whether :meth:`in_cleanup` is true *right now*
        (#796) -- this is what lets :meth:`request` spare a `finally:`
        step's own process from a first signal that lands once it is
        already running. A process a `finally:` starts *after* an earlier
        signal already cancelled the run takes the ``already_cancelled``
        branch above instead (`in_cleanup()` is also checked there, for
        the same reason), so this flag only ever matters for a signal that
        arrives *while* this process is already tracked.
        """
        spared = spared or self.in_cleanup()
        self._processes[proc] = _Tracked(spared, _isolated_pgid(proc))
        already_cancelled = self._event.is_set() and not spared
        if already_cancelled:
            kill_process_group(proc)
        try:
            yield
        finally:
            self._processes.pop(proc, None)
            self._wait_for_the_end()

    @contextmanager
    def track_process(self, proc: BaseProcess) -> Iterator[None]:
        """Register a ``multiprocessing`` child (``plugins.python_eval``'s
        sandboxed process) so :meth:`request` kills it too (#357 follow-up).

        Unlike :meth:`track`, this never calls ``killpg``: the child isn't
        a session leader of its own, so :meth:`request` kills it via
        :func:`kill_tracked_process` (pid only) instead. Mirrors
        :meth:`track`'s own already-cancelled race close: if cancellation
        is set the moment *proc* is registered, kill it immediately rather
        than leaving it to run unseen. Also mirrors its own `in_cleanup()`
        flag (#796), for the same reason.
        """
        in_cleanup = self.in_cleanup()
        self._mp_processes[proc] = _Tracked(in_cleanup)
        already_cancelled = self._event.is_set() and not in_cleanup
        if already_cancelled:
            kill_tracked_process(proc)
        try:
            yield
        finally:
            self._mp_processes.pop(proc, None)
            self._wait_for_the_end()

    def _wait_for_the_end(self) -> None:
        """Go no further once a second signal is ending this process. (The
        main thread is the one that ends it, in the signal's handler.)"""
        if self._parent is not None:
            self._parent._wait_for_the_end()
            return
        ending = self._ending
        if ending is not None and threading.current_thread() is not threading.main_thread():
            ending.wait()


_token = CancellationToken()

#: The token of the run that this context belongs to, if that run has a limit.
_run_token: contextvars.ContextVar[CancellationToken | None] = contextvars.ContextVar(
    "circuitry_run_cancellation_token", default=None
)


@contextmanager
def limited_run(limit_reached: Callable[[], str | None]) -> Iterator[CancellationToken]:
    """Give the run in the ``with`` body a token of its own, which
    :func:`get_token` then returns here and in the run's branches.

    *limit_reached* is asked whenever the token is, and says what the run ends
    with once its limit is reached. A server has several runs at once, and the
    limit of one must not stop the others. A signal stops this one as well.
    """
    parent = get_token()
    token = CancellationToken(parent)
    token._limit_reached = limit_reached
    token.arm()
    parent._runs[token] = None
    if parent._event.is_set():
        token.request(parent.signum)
    context = _run_token.set(token)
    try:
        yield token
    finally:
        _run_token.reset(context)
        del parent._runs[token]


def get_token() -> CancellationToken:
    """The token that says whether the run around the caller has been stopped:
    :func:`process_token`, or the run's own if it has a limit."""
    return _run_token.get() or _token


def process_token() -> CancellationToken:
    """Return the one :class:`CancellationToken` that signals request.

    A bare module-level singleton, not threaded through ``runtime_config``
    like :class:`core.concurrency.RunConcurrencyLimiter`: cancellation is a
    process-wide, signal-driven concern (the signal handler that calls
    :meth:`CancellationToken.request` has no ``runtime_config`` of its own
    to read it from), not a per-run configuration value. Safe for tests
    that never install a signal handler: :meth:`CancellationToken.is_set`
    stays ``False`` and every poll below is a no-op unless something
    actually calls :meth:`CancellationToken.request`.
    """
    return _token


def raise_if_interrupted_outside_cleanup() -> None:
    """Re-raise this run's own interrupt in place of a failure an
    ``on_error: skip``/``continue``/``break`` is about to absorb (#799).

    Every such absorption site must call this right before it would
    otherwise swallow a failure and move on: once the token is set, the
    run has to end interrupted no matter which failure an ``on_error``
    happened to be the one degrading at the time. Inert inside a
    ``finally:``'s own :meth:`CancellationToken.cleanup` scope, exactly
    like :meth:`CancellationToken.check` -- a signal there is parked, not
    yet live, until the outermost cleanup scope is done.

    Not for a limit of the run: a step that it stopped has said so itself, and
    the failure of any other is over. If there is more to do, the next step
    asks the token; if not, the run has done its work.
    """
    token = get_token()
    if token.is_set() and not token.in_cleanup() and token.limit_error() is None:
        raise RunCancelledBySignal()


#: Main-thread-only (never touched off it, and never locked -- see
#: `deferred_signal_region`'s own docstring): how many nested deferral
#: regions are currently active.
_defer_depth = 0

#: Main-thread-only: a first signal's own exception, parked here instead
#: of raised immediately, for as long as `_defer_depth` is nonzero. At
#: most one at a time -- a second signal still ends the process at once
#: (`cli.interrupts`'s own handler), region or not, so there is never a
#: second one to park.
_deferred_signal_exception: BaseException | None = None


def is_deferring_first_signal() -> bool:
    """Whether the main thread is currently inside a
    :func:`deferred_signal_region` (#555) -- read only by
    ``cli.interrupts``'s own signal handler, to decide whether a first
    signal's exception can be raised immediately (as before #555) or must
    be parked with :func:`defer_first_signal_exception` until every
    region the main thread is nested in has exited.
    """
    return _defer_depth > 0


def defer_first_signal_exception(exc: BaseException) -> None:
    """Park *exc* instead of letting the signal handler raise it now
    (#555). Called only by ``cli.interrupts``'s own handler, only for a
    first signal, only while :func:`is_deferring_first_signal` is true.
    """
    global _deferred_signal_exception
    _deferred_signal_exception = exc


def _take_deferred_signal_exception() -> BaseException | None:
    global _deferred_signal_exception
    exc = _deferred_signal_exception
    _deferred_signal_exception = None
    return exc


def check_deferred_signal() -> None:
    """Raise a signal's exception parked by
    :func:`defer_first_signal_exception`, if one is waiting (#555) --
    unless the main thread is still nested inside a
    :func:`deferred_signal_region` (checked here too, not just by callers:
    a cancel path's own wait -- :func:`wait_for_cancelled_branches` via
    :func:`as_completed_promptly`'s poll -- runs *inside* the same region
    that wraps the ``executor.shutdown(cancel_futures=True)`` ahead of it,
    specifically so a first signal landing during that wait doesn't cut it
    short (#555): the exception stays parked until every
    already-running branch has actually finished and the outermost region
    exits, exactly as it would if it had landed anywhere else inside one)
    or inside :meth:`CancellationToken.cleanup` (#796 -- a `finally:` must
    run in full too; :meth:`CancellationToken.cleanup`'s own exit calls
    this again once it's the one leaving, the same way a
    :func:`deferred_signal_region` does below).

    Call this from a coordination loop's own poll, outside any lock --
    the whole point of parking the exception in the first place was to
    never raise it while the main thread owns a lock a worker thread also
    needs, so a call site that isn't sure it qualifies should rely on
    :func:`deferred_signal_region` exiting instead, which raises
    automatically (below), rather than call this itself from inside one.
    """
    if threading.current_thread() is not threading.main_thread():
        # The parked exception is the main thread's own: a coordination
        # loop on a worker thread (a tree nested inside a tree branch) must
        # never take it and raise it there instead.
        return
    if _defer_depth > 0 or get_token().in_cleanup():
        return
    exc = _take_deferred_signal_exception()
    if exc is not None:
        raise exc


@contextmanager
def deferred_signal_region() -> Iterator[None]:
    """Mark a region where the main thread is about to touch a lock a
    worker thread also takes -- an ``add_done_callback``/``cancel`` call
    on a :class:`concurrent.futures.Future` that isn't finished yet,
    ``executor.submit`` (which can call ``Thread.start``, itself a wait on
    an ``Event``), or ``executor.shutdown(cancel_futures=True)`` (which
    calls ``Future.cancel()`` on every not-yet-started one) (#555).

    A first SIGINT/SIGTERM/SIGHUP's own handler ordinarily raises
    straight into whatever bytecode the main thread happens to be running
    (that's the entire point of #404's watcher closing the window before
    it). Unlike a C-level ``threading.Lock``, whose ``__enter__``/
    ``__exit__`` are single, uninterruptible C calls, a
    ``threading.Condition`` (what every ``Future``'s own ``_condition``
    is, and what ``Event``/``Semaphore`` are built on) has a *pure-Python*
    ``__exit__`` -- a signal's registered handler can run, and raise,
    between that frame being entered and the line inside it that actually
    releases the lock, leaking it held forever. A worker thread that then
    tries to take the same lock (``set_result``/``set_exception`` on the
    same future, another ``executor.submit``, ...) blocks forever on it:
    the exact deadlock #555 found (confirmed deterministically with
    ``sys.settrace`` raising ``KeyboardInterrupt`` from a 'call' event on
    ``Condition.__exit__``).

    Nesting composes via the depth counter: entering again while already
    inside one more region just counts; the exception (if a first signal
    arrives at all while any region is active) is only actually raised
    once the outermost one exits, by which point the main thread holds
    none of these locks. A second signal is unaffected -- ``cli.
    interrupts``'s own handler still takes the immediate ``os._exit``
    path for one (or the SIGHUP no-op), region or not; there would be
    nothing to defer a second time regardless, since only ever one
    exception is parked.
    """
    if threading.current_thread() is not threading.main_thread():
        # A Python-level signal handler only ever runs on the main thread,
        # so nothing is raised asynchronously on this one and there is
        # nothing to defer. Counting this region would also make the main
        # thread's own handler defer a signal it should raise, and hand
        # that exception to this thread at the region's exit.
        yield
        return
    global _defer_depth
    _defer_depth += 1
    try:
        yield
    finally:
        _defer_depth -= 1
        if _defer_depth == 0:
            check_deferred_signal()


@contextmanager
def temporary_folder(fill: Callable[[Path], None]) -> Iterator[Path]:
    """A new folder that only its user can open, with what *fill* writes into
    it. It is gone after the ``with`` block, and also when a second signal ends
    this process, which runs no ``finally``.

    :meth:`CancellationToken.starting` makes such a signal wait until *fill* is
    done: a file that another thread writes just then would stay. A first
    signal raises nothing while the folder is made or removed, which would
    leave it, or a part of it.
    """
    token = get_token()
    folder: tempfile.TemporaryDirectory[str] | None = None
    try:
        with deferred_signal_region(), token.starting():
            folder = tempfile.TemporaryDirectory()
            token._folders.add(folder.name)
            fill(Path(folder.name))
        yield Path(folder.name)
    finally:
        with deferred_signal_region():
            if folder is not None:
                folder.cleanup()
                token._folders.discard(folder.name)


def submit_with_context(
    executor: Executor, fn: Callable[..., _T], /, *args: Any, **kwargs: Any
) -> Future[_T]:
    """``executor.submit(fn, *args, **kwargs)``, carrying the submitting
    thread's ``contextvars`` into the worker thread.

    A bare ``ThreadPoolExecutor.submit`` does not do this on its own (only
    asyncio's executor glue does) — so without this, a nested tree-flow
    ``dynamic``/parallel ``loop`` started from inside a ``finally:`` block
    would lose :meth:`CancellationToken.in_cleanup`'s suppression the
    moment it hit its own worker thread, and immediately abort with
    ``RunCancelledBySignal`` instead of running (#356). Every tree-flow /
    parallel-loop submit site in this package goes through this instead of
    calling ``executor.submit`` directly.

    The *caller* must already be inside its own :func:`deferred_signal_region`
    that also covers recording the future this returns somewhere the
    cancellation path will see it (e.g. ``futures[future] = idx`` right
    after this call, in the same region) (#555 follow-up). The actual lock
    this call itself risks leaking isn't ``Thread.start``'s own startup
    ``Event`` -- by the time ``submit`` returns from waiting on that, the
    new thread has already called ``Event.set()`` and never touches that
    lock again, so a signal leaking it there wedges nothing. It's
    ``ThreadPoolExecutor._adjust_thread_count``'s own ``_idle_semaphore``,
    which ``submit`` tries to acquire (``timeout=0``, still a
    ``Condition``-backed call) every time, and which every worker thread
    releases after each work item it finishes -- a first signal's handler
    raising mid-release of *that* lock wedges the next worker to call
    ``_idle_semaphore.release()``. So this call itself needs the same
    protection :func:`deferred_signal_region` gives any other call in
    #555's audit. It does not open one of its own, though: nesting a
    region here that closes before returning would raise the moment *this*
    call's own region exits, before the future it just got back is ever
    recorded by the caller -- silently losing track of a branch the pool
    already started running, with nothing left to wait for it, cancel it,
    or even notice it exists (confirmed: this exact bug, #555 follow-up).
    Asserting the caller already holds one, rather than silently reusing
    its own narrower one, is what makes forgetting that loud instead of a
    rare, signal-timing-dependent lost branch.
    """
    assert threading.current_thread() is not threading.main_thread() or (
        is_deferring_first_signal()
    ), (
        "submit_with_context must be called inside the caller's own "
        "deferred_signal_region, covering both this call and recording "
        "its returned future -- see this function's own docstring"
    )
    ctx = contextvars.copy_context()
    return executor.submit(ctx.run, fn, *args, **kwargs)


#: How often :func:`as_completed_promptly` wakes the main thread up to
#: check for a pending signal — see that function's own docstring for why
#: this can't just be ``concurrent.futures.as_completed``'s own unbounded
#: wait.
_SIGNAL_POLL_SECONDS = 0.2


def as_completed_promptly(
    futures: Iterable[Future[Any]], *, poll_seconds: float = _SIGNAL_POLL_SECONDS
) -> Iterator[Future[Any]]:
    """``concurrent.futures.as_completed``, but never blocks the main
    thread in one single, unbounded wait (#385 follow-up).

    POSIX delivers a process-directed signal (SIGINT/SIGTERM/SIGHUP) to
    *any* thread that doesn't have it blocked — not necessarily the main
    thread, and not necessarily every thread. CPython only ever runs the
    registered Python-level handler on the main thread, so when a signal
    lands on a tree-flow/parallel-loop worker thread instead, the C-level
    handler just records that the signal is pending; the main thread still
    has to notice and actually call it. It does that either by executing
    bytecode (checking the eval-loop's own "pending calls" flag) or by its
    own blocking call being interrupted and retrying. Plain
    ``as_completed(futures)`` with no timeout sits in exactly one such
    blocking call the whole time — a ``threading.Condition.wait()`` with
    no timeout, underneath a ``lock.acquire()`` that blocks in the kernel
    (``pthread_cond_wait``) until some *other* thread notifies it. If the
    signal never reaches the main thread's own blocking call, nothing
    wakes it: it just keeps waiting, oblivious, until whichever branch
    it's waiting on happens to finish on its own. In production that
    silently delays Ctrl-C/`kill`/a hangup for as long as the running
    branch takes; a repro that force-delivers a signal to a worker thread
    (``signal.pthread_kill``) while the main thread sits in
    ``as_completed`` confirms the handler then only runs once the future
    completes, however long that takes.

    The fix is the same one a blocking ``lock.acquire()`` already gets for
    free when the signal *does* land on the main thread: never wait
    unboundedly. ``add_done_callback`` (not ``concurrent.futures.wait``,
    which this deliberately avoids calling in a loop — see below) plus a
    bounded ``queue.SimpleQueue.get(timeout=poll_seconds)`` means the main
    thread returns from its own blocking call every *poll_seconds*
    regardless of which thread the signal landed on, executes a few
    bytecodes, and so picks up a pending signal within *poll_seconds*
    instead of only when a future happens to complete.

    Deliberately not ``concurrent.futures.wait(pending, timeout=...)`` in
    a loop (an earlier draft of this, and the shape ``as_completed``
    itself polls with when given a ``timeout``): both route every call
    through ``_AcquireFutures``, which acquires *every* pending future's
    own ``_condition`` lock in one Python-level loop, with no
    ``try/finally`` of its own, before doing anything else — if a signal
    is handled (raises) partway through that loop, the futures already
    locked in earlier iterations are never released, wedging any worker
    thread that later calls ``set_result``/``set_exception`` on one of
    them. ``as_completed`` only risks that once per call; calling
    ``wait()`` every *poll_seconds* would re-enter it continuously for as
    long as this run keeps going, for every still-pending future each
    time. Registering a callback up front instead touches each future's
    own lock at most once (the same single-lock exposure any ordinary
    ``Future.result()``/``add_done_callback`` call already has, signal or
    not) -- wrapped in :func:`deferred_signal_region` (#555), since that
    one touch is still a main-thread ``with future._condition:`` a worker
    thread's own ``set_result``/``set_exception`` also takes, and a first
    signal's handler raising mid-release of it would leak the lock and
    deadlock that worker (confirmed deterministically, not just in
    theory — see that function's own docstring).

    The repeating part of this loop used a private ``threading.Event``
    before #555: ``Event.wait``/``.set()`` are themselves built on a
    ``threading.Condition``, so a signal landing on the main thread
    *inside* ``wake.wait(poll_seconds)`` -- not registering the
    callback, the wait itself -- had exactly the same lock-leak exposure,
    just against this loop's own private lock instead of a future's.
    ``queue.SimpleQueue`` is a plain ``get``/``put`` with no Python-level
    ``Condition`` anywhere in either: the worker's callback calling
    ``put`` and this loop's own ``get(timeout=poll_seconds)`` are both
    single, uninterruptible C calls, the same way a bare ``threading.
    Lock`` is -- removing the lock entirely removes the exposure, rather
    than needing its own ``deferred_signal_region``.
    """
    fs = list(futures)
    done: queue.SimpleQueue[Future[Any]] = queue.SimpleQueue()

    def _on_done(f: Future[Any]) -> None:
        done.put(f)

    with deferred_signal_region():
        for f in fs:
            f.add_done_callback(_on_done)

    remaining = len(fs)
    while remaining:
        # Outside any lock -- see `check_deferred_signal`'s own
        # docstring -- so a signal parked by a nested
        # `deferred_signal_region` elsewhere (not this function's own,
        # which already raised at its exit above if it had one) still
        # surfaces within one `poll_seconds` rather than only once this
        # whole wait finally ends.
        check_deferred_signal()
        try:
            f = done.get(timeout=poll_seconds)
        except queue.Empty:
            continue
        remaining -= 1
        yield f


def wait_for_cancelled_branches(futures: Iterable[Future[Any]]) -> None:
    """Wait for every already-running branch to actually finish, before a
    tree-flow dynamic/parallel loop's own cancellation path re-raises past
    them — with no total time limit, only :func:`as_completed_promptly`'s
    own polled wait (#385 follow-up).

    Call this right after ``executor.shutdown(wait=False,
    cancel_futures=True)`` in that path. An earlier draft of this bounded
    the wait to a fixed grace period instead: once it elapsed, this
    function returned with a branch still running, the dynamic/loop
    re-raised past it, and ``cli.interrupts.sigterm_as_interrupt`` went on
    to call ``token.reset()`` on its way out of the run. A branch still
    running at that point then found the cancellation flag already
    cleared at its own next ``get_token().check()`` and started its next
    effect with nothing left to track or kill it — silently undoing the
    very cancellation this function exists to wait out. There is no safe
    bound to pick instead: the flag must stay set until every branch's own
    worker thread has actually returned. A second SIGINT/SIGTERM is still
    handled within one poll interval no matter which thread it reaches,
    exactly as :func:`as_completed_promptly` already guarantees for the
    main loop — the only further cost a branch the kill cannot reach adds
    here is delaying process exit until it returns, same as it already
    does on an uncancelled run.

    No :func:`deferred_signal_region` of its own (#555 audit): every lock
    this function's own body could touch is already inside
    :func:`as_completed_promptly`'s -- this is a thin ``for _ in ...:
    pass`` over it and touches nothing else.
    """
    for _ in as_completed_promptly(futures):
        pass


def acquire_promptly(
    sem: threading.Semaphore, *, poll_seconds: float = _SIGNAL_POLL_SECONDS
) -> None:
    """``sem.acquire()``, but in short polled slices rather than one
    unbounded C-level wait (#385 follow-up).

    Same reasoning as :func:`as_completed_promptly`/
    :meth:`CancellationToken.sleep_or_raise`: a thread blocked here for an
    adapter's own concurrency slot (e.g. ``adapters.cyberdiner``'s
    ``max_in_flight``) must keep returning to bytecode, or a signal
    delivered to some *other* thread goes unnoticed until whoever holds
    the slot releases it, however long that takes.

    Each ``sem.acquire(...)`` call is wrapped in its own
    ``deferred_signal_region``: a plain ``threading.Semaphore`` is
    ``Condition``-backed, the same #555-style exposure the dispatch
    sites and :class:`core.concurrency.RunConcurrencyLimiter` are
    audited for, and this is called on the
    main thread whenever a chain runs sequentially (``adapters.
    cyberdiner``'s own ``max_in_flight`` gate). Unlike
    ``RunConcurrencyLimiter.acquire()``, this function's own caller has
    no ``held`` list and no ``try`` block active yet when it calls this
    -- its ``finally: sem.release()`` is written *after* this call
    returns, so a deferred exception raised at this function's own
    region exit, right after a successful acquire, would otherwise
    escape before that ``finally`` is ever registered, leaking the slot
    with nothing left to release it. Caught here instead: if the region
    raises after the semaphore was actually acquired, this releases it
    again itself before re-raising, so the caller never has to.
    """
    while True:
        acquired = False
        try:
            with deferred_signal_region():
                acquired = sem.acquire(timeout=poll_seconds)
        except BaseException:
            if acquired:
                sem.release()
            raise
        if acquired:
            return


def poll_promptly(
    conn: Any, timeout: float, *, poll_seconds: float = _SIGNAL_POLL_SECONDS
) -> bool:
    """``multiprocessing.connection.Connection.poll(timeout)``, but in
    short polled slices rather than one single wait (#385 follow-up).

    Same reasoning as :func:`as_completed_promptly`: ``plugins.python_eval``
    calls this from whichever thread is running that step — a tree-flow
    worker, or the main thread in a plain sequential chain — to wait for
    its sandboxed child's result. A single ``poll(wall_seconds)`` is
    bounded by the step's own timeout already, but that can still be
    minutes long, during which this thread never returns to bytecode to
    notice a signal delivered to some *other* thread. *timeout* is kept
    exactly via a wall-clock deadline computed up front.
    """
    deadline = time.monotonic() + timeout
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False
        if conn.poll(min(poll_seconds, remaining)):
            return True


def _feed_stdin(stdin: Any, data: bytes) -> None:
    """Write the whole of *data* (already encoded to bytes by the caller)
    to *stdin* and close it, from a thread of its own (#385 follow-up,
    see ``_communicate_promptly``).

    Always bytes, never ``str``: encoding happens in the calling thread,
    before this thread starts, specifically so a ``UnicodeEncodeError``
    (a lone surrogate, or a character the locale's own encoding can't
    represent) raises synchronously there and fails the step the same
    way it always has, rather than surfacing only as a traceback from
    this thread's own excepthook while the child just sees EOF (#385).

    ``BrokenPipeError`` means the reader (the child, or whatever still
    held its read end) is gone — nothing left to write to, so this just
    stops, the same as ``subprocess``'s own ``_stdin_write`` does.
    """
    try:
        stdin.write(data)
    except BrokenPipeError:
        pass
    finally:
        try:
            stdin.close()
        except (BrokenPipeError, OSError):
            pass


#: How long, once the process has exited, an ``on_line`` reader may spend
#: waiting for more output before :func:`run_tracked` stops waiting for it.
#: Time the reader spends inside ``on_line`` itself is not counted.
_ON_LINE_WAIT_BUDGET_S = 5.0

#: How often :func:`_wait_for_line_reader` looks at what the reader is doing.
_ON_LINE_SAMPLE_S = 0.05


class OutputNotHandedOver(subprocess.TimeoutExpired):
    """Raised by :func:`run_tracked` when the process exited within its
    timeout, but its output lines had not all been handed to ``on_line``
    when the timeout ran out. The process is gone by then, so nothing is
    killed; whatever it left running is left as after any other exit.
    """


@dataclass(frozen=True)
class SilenceLimit:
    """How long the stdout of a :func:`run_tracked` child may stay silent, in
    seconds: until its first byte, and after any later one."""

    first_byte: float
    between: float


class OutputSilent(subprocess.TimeoutExpired):
    """Raised by :func:`run_tracked` when nothing came on stdout for as long
    as its :class:`SilenceLimit` allows. ``before_first_byte`` says which of
    the two it was."""

    def __init__(self, cmd: Any, timeout: float, *, before_first_byte: bool) -> None:
        super().__init__(cmd, timeout)
        self.before_first_byte = before_first_byte


def _pending_bytes(fd: int) -> int | None:
    """How many bytes are waiting unread in the pipe behind *fd*, or ``None``
    where that can't be asked (no ``FIONREAD``, as on Windows)."""
    try:
        import fcntl
        import termios
    except ImportError:
        return None
    try:
        raw = fcntl.ioctl(fd, termios.FIONREAD, b"\0\0\0\0")
    except OSError:
        return None
    return int(struct.unpack("i", raw)[0])


class _CountingPipe(io.FileIO):
    """The read end of a tracked process's stdout pipe, for the wait that
    follows the process's exit in :func:`run_tracked`: it can say when
    the process's own output has been read and handed on, and what keeps
    arriving is somebody else's.

    The ``on_line`` reader thread reads through it. A raw read starts only
    when the buffered layers above it hold no complete line, which means
    that every complete line read so far has been handed to ``on_line``
    and ``on_line`` has returned. The waiting thread sets ``exit_seen``
    once the process has exited (nothing more of its own can arrive then),
    after noting in ``pending_at_exit`` how many bytes the pipe held at
    that moment. The reader's next raw read fixes ``own_total``, the
    count of bytes after which nothing in the stream can be the process's
    own: what it has read so far plus what is still unread of
    ``pending_at_exit`` (bytes that were in the pipe before the exit
    count as the process's own, whoever wrote them). ``drained`` is set
    when a raw read that started at or after ``own_total`` returns data:
    the stream goes on past the process's own output, so that output's
    complete lines have all been handed on. A read there that returns
    nothing is the end of the stream, and one that never returns is a
    pipe something else holds open in silence: neither sets ``drained``,
    and the reader thread ending, or the wait's own budget, covers them.
    Everything but ``exit_seen`` and ``pending_at_exit`` is written on
    the reader thread only.
    """

    def __init__(self, fd: int) -> None:
        super().__init__(fd, "rb", closefd=True)
        self.bytes_read = 0
        #: When the last bytes came, for a :class:`SilenceLimit`.
        self.last_read_at: float | None = None
        self.pending_at_exit: int | None = None
        self.exit_seen = False
        self.own_total: int | None = None
        self.drained = False

    def readinto(self, buffer: Any) -> int | None:
        past_own = False
        if self.exit_seen and not self.drained:
            if self.own_total is None:
                pending = _pending_bytes(self.fileno())
                if pending is not None:
                    at_exit = self.pending_at_exit
                    self.own_total = self.bytes_read + (
                        pending if at_exit is None else min(pending, at_exit)
                    )
            past_own = self.own_total is not None and self.bytes_read >= self.own_total
        count = super().readinto(buffer)
        if count:
            self.last_read_at = time.monotonic()
            self.bytes_read += count
            if past_own:
                self.drained = True
        return count

    def readall(self) -> bytes:
        data = super().readall()
        self.bytes_read += len(data)
        return data


def _counting_stdout(stream: Any) -> tuple[Any, _CountingPipe | None]:
    """*stream* -- a ``Popen``'s own stdout, nothing read from it yet --
    rebuilt on a :class:`_CountingPipe`, with the same buffer size,
    encoding, error handling and newline translation. ``(stream, None)``,
    unchanged, when it isn't one of the two shapes ``Popen`` makes, when
    the rebuild fails, or off POSIX, where the pipe can't be asked how
    much it holds."""
    if os.name != "posix":
        return stream, None
    text = isinstance(stream, io.TextIOWrapper)
    buffered = stream.buffer if text else stream
    if not isinstance(buffered, io.BufferedReader) or not isinstance(buffered.raw, io.FileIO):
        return stream, None
    # The new stream is built in full before the old one is touched: if
    # any step fails, nothing has changed.
    try:
        fd = os.dup(buffered.raw.fileno())
    except OSError:
        return stream, None
    try:
        pipe = _CountingPipe(fd)
    except Exception:
        os.close(fd)
        return stream, None
    try:
        # The size `io.open` itself picks for a buffered binary stream,
        # which is how `Popen` opened the original.
        block = getattr(os.fstat(fd), "st_blksize", 0)
        rebuilt: Any = io.BufferedReader(pipe, block if block > 1 else io.DEFAULT_BUFFER_SIZE)
        if text:
            rebuilt = io.TextIOWrapper(rebuilt, encoding=stream.encoding, errors=stream.errors)
    except Exception:
        pipe.close()
        return stream, None
    if text:
        stream.detach()
    buffered.detach().close()
    return rebuilt, pipe


class _ReaderActivity:
    """What an ``on_line`` reader thread is doing, for the wait that follows
    the process's exit in :func:`run_tracked`: ``in_callback``, whether it
    is inside ``on_line`` right now (written by the reader thread only),
    and ``pipe``, the :class:`_CountingPipe` it reads through, when there
    is one. ``last_line_at`` is when ``on_line`` was last done with a line.
    """

    __slots__ = ("in_callback", "last_line_at", "pipe")

    def __init__(self) -> None:
        self.in_callback = False
        self.last_line_at: float | None = None
        self.pipe: _CountingPipe | None = None

    def last_output_at(self) -> float | None:
        """When output last came, or ``None`` before the first byte. Without
        a pipe that counts, only a whole line is seen."""
        last_read_at = None if self.pipe is None else self.pipe.last_read_at
        return max((at for at in (last_read_at, self.last_line_at) if at is not None), default=None)


def _check_silence(
    cmd: Any, limit: SilenceLimit, started_at: float, activity: _ReaderActivity
) -> None:
    """Raise :class:`OutputSilent` when *limit* has passed. While the reader
    is inside ``on_line`` it reads nothing, which is no silence."""
    if activity.in_callback:
        return
    last = activity.last_output_at()
    allowed = limit.first_byte if last is None else limit.between
    if time.monotonic() - (started_at if last is None else last) >= allowed:
        raise OutputSilent(cmd, allowed, before_first_byte=last is None)


def _wait_for_line_reader(
    thread: threading.Thread,
    activity: _ReaderActivity,
    token: CancellationToken,
    deadline: float | None,
) -> bool:
    """Wait for an ``on_line`` reader thread once its process has exited.
    Returns ``True`` only when the call's own *deadline* passed with the
    reader still handing the process's own output to ``on_line``, which
    the caller reports as :class:`OutputNotHandedOver`.

    A reader that outlives its process is doing one of two things. It is
    still working through output the process already wrote, because
    ``on_line`` is slow (a synchronous ``--events`` write, say): then the
    wait goes on, so the output is never cut short. Or something else
    still holds the pipe open (a background process the command started),
    silent or still writing to it: then nothing the caller needs is still
    to come, and the wait ends ``_ON_LINE_WAIT_BUDGET_S`` after the exit,
    or as soon after that as the lines that were already in the pipe at
    the exit have been handed on.

    Where the reader reads through a :class:`_CountingPipe`, the pipe says
    when a writer other than the process is feeding it: ``drained`` means
    the stream has gone on past the process's own output, whose complete
    lines have therefore all been handed on. Where it can't (off POSIX;
    a pipe held open in silence), time tells the two apart: time inside
    ``on_line`` is not counted, time spent waiting for output is, and
    ``_ON_LINE_WAIT_BUDGET_S`` of it in total ends the wait.

    For the first ``_ON_LINE_WAIT_BUDGET_S`` only that budget ends the
    wait: a reader gets that long to reach EOF on every path, a
    cancellation that killed the process included, and output a command
    leaves a child of its own to finish writing is still collected. After
    that a drained pipe ends it, a cancellation ends it (not inside a
    ``finally:`` block's own cleanup, which runs to completion), and so
    does *deadline* for a reader that is inside ``on_line`` when it passes.
    """
    pipe = activity.pipe
    if pipe is not None:
        # In this order: the reader takes `pending_at_exit` into account
        # only once it sees `exit_seen`.
        try:
            pipe.pending_at_exit = _pending_bytes(pipe.fileno())
        except ValueError:
            # The reader has reached the end of the stream and closed it.
            pass
        pipe.exit_seen = True
    started = time.monotonic()
    previous = started
    waited = 0.0
    while thread.is_alive():
        thread.join(timeout=_ON_LINE_SAMPLE_S)
        now = time.monotonic()
        working = activity.in_callback
        if not working:
            waited += now - previous
        previous = now
        if waited >= _ON_LINE_WAIT_BUDGET_S:
            return False
        if now - started < _ON_LINE_WAIT_BUDGET_S:
            continue
        if pipe is not None and pipe.drained:
            return False
        if token.is_set() and not token.in_cleanup():
            return False
        if working and deadline is not None and now >= deadline:
            return thread.is_alive()
    return False


def _read_lines_promptly(
    stdout: Any,
    on_line: Callable[[str], None],
    lines: list[str],
    decode_errors: list[BaseException],
    activity: _ReaderActivity | None = None,
) -> None:
    """Read *stdout* line by line, append each raw line to *lines* and call
    *on_line* with it (trailing newline stripped), until EOF (#636 follow-up
    to the stdin-feeder thread below).

    Runs on a thread of its own, started right after ``Popen`` and joined
    once the tracked process has been waited on, so it never changes
    ``run_tracked``'s own poll cadence or timeout/cancellation behaviour --
    it only gives a caller (today, the ``agent`` tool) each line as it
    arrives instead of only once the whole call finishes. EOF arrives on
    its own once the child's write end closes, whether that is because the
    child exited normally or because its process group was killed -- the
    same reasoning :func:`_feed_stdin` already relies on for the opposite
    direction.

    *on_line* itself is never allowed to stop this loop: a failure inside
    it (a disk-full transcript append, say) would otherwise leave stdout
    undrained and unclosed, so the child either blocks on a full pipe
    until its own timeout or sees EPIPE/SIGPIPE mid-session -- either way
    corrupting the output ``run_tracked``'s own end-of-call parse still
    needs to be authoritative. So any exception it raises is logged once
    and *on_line* is never called again for the rest of this stream, while
    reading into *lines* continues exactly as if ``on_line`` were never
    passed at all (#636 follow-up).

    With ``text=True``, invalid bytes mid-stream raise a
    ``UnicodeDecodeError`` (a ``ValueError``) out of the ``for`` loop below
    instead of just skipping the bad line -- ``communicate()`` itself raises
    exactly the same error, loudly, which is what a step that hits one must
    still do (#636 follow-up). Stopping here instead, the way a bare
    ``except (ValueError, OSError): pass`` once did, closed ``stdout`` while
    the child could still be writing to it, so the child saw EPIPE/SIGPIPE
    mid-session and ``run_tracked`` returned truncated output with no error
    at all. Instead, the decode error is recorded into *decode_errors* for
    ``run_tracked`` to re-raise once this thread is joined, and the rest of
    the child's output is drained from the raw byte stream underneath --
    ``errors="replace"``, since by then nothing reads these lines for
    anything but keeping the pipe open to EOF.
    """
    on_line_failed = False
    decode_error: BaseException | None = None
    try:
        for raw_line in stdout:
            lines.append(raw_line)
            if on_line_failed:
                continue
            try:
                if activity is not None:
                    activity.in_callback = True
                on_line(raw_line.rstrip("\n"))
            except Exception:
                on_line_failed = True
                logger.exception("run_tracked on_line callback failed; no longer calling it")
            finally:
                if activity is not None:
                    # In this order: whoever sees that the call is over must
                    # not take the time inside it for silence.
                    activity.last_line_at = time.monotonic()
                    activity.in_callback = False
    except ValueError as exc:
        decode_error = exc
        buffer = getattr(stdout, "buffer", None)
        if buffer is not None:
            try:
                lines.extend(raw_bytes.decode(stdout.encoding, errors="replace") for raw_bytes in buffer)
            except OSError:
                pass
    except OSError:
        pass
    finally:
        try:
            stdout.close()
        except OSError:
            pass
        if decode_error is not None:
            decode_errors.append(decode_error)


#: How much :func:`_read_raw_for_live_promptly` reads at a time -- small
#: enough to stay prompt for a live tail, large enough not to make a
#: syscall per byte for a chatty child (#741).
_LIVE_READ_CHUNK_BYTES = 65536


def _read_raw_for_live_promptly(
    raw: _RawPipe,
    stream_name: str,
    on_chunk: Callable[[str, bytes], None] | None,
    max_bytes: int | None = None,
) -> None:
    """Read *raw*'s own raw ``BufferedReader`` (``proc.stdout.
    buffer``/``proc.stderr.buffer`` of a ``text=True`` ``Popen``) in
    whatever chunks arrive, appending each raw chunk to its ``data`` and
    calling *on_chunk*, when given, with ``(stream_name, chunk)`` as it arrives (#741's
    live tail). No decoding happens here at all: ``run_tracked`` decodes
    the full accumulated bytes once, after every reader thread has reached
    EOF, the exact same way ``Popen.communicate()``'s own internal
    ``_translate_newlines`` does for a plain run -- so the final text, and
    any ``UnicodeDecodeError`` it raises, are identical to a run with no
    live wiring at all (#741). The live tail (:class:`~circuitry.
    subprocess_live.SubprocessLiveTracker`) decodes this same raw chunk a
    second time, on its own and lossily, independent of this one.

    Takes the :class:`_RawPipe`, not the buffer in it: a thread left behind
    by a timeout has to keep the pipe itself alive. Collected with
    ``run_tracked``'s frame, it would close the descriptor under this
    thread's ``os.read``, whose next call could then take the output of a
    later step whose pipe has the same number (#1093).

    Reads the buffer's own raw file descriptor directly, with ``os.read``,
    never ``BufferedReader.read1``: ``read1`` takes the buffer's internal
    lock for the duration of its own blocking read, and a daemon thread
    parked there when the interpreter starts shutting down aborts the
    process outright (``Fatal Python error: _enter_buffered_busy``) the
    moment some other shutdown-time cleanup needs that same lock --
    exactly the case a background grandchild holding this pipe open past
    a timed-out or cancelled step leaves behind (#741 follow-up). Reading
    the fd directly takes no Python-level lock at all, so a thread still
    blocked here when the interpreter exits is simply abandoned, the way
    any other daemon thread is.

    Reads until EOF, the only bound being the process group being killed
    (a timeout or cancellation) or the pipe's write end actually closing
    -- the same as a plain ``communicate()`` would wait for. ``raw.done`` is
    set in every case, including an ``OSError`` partway through, so a
    caller (:func:`_communicate_promptly`) waiting on it against the
    step's own deadline is never left waiting on a thread that has
    already stopped reading.

    *on_chunk* is never allowed to stop this loop, for the same reason
    ``on_line`` isn't (see :func:`_read_lines_promptly`): a failing
    publish must not leave the child's pipe undrained.

    Stops as soon as ``raw.data`` holds more than *max_bytes* (#1093), with the
    pipe left open: a child that goes on printing waits on it until
    ``run_tracked`` has killed it, instead of failing on a closed one.
    """
    callback_failed = on_chunk is None
    over = False
    fd = raw.buffer.fileno()
    try:
        while not over:
            try:
                chunk = os.read(fd, _LIVE_READ_CHUNK_BYTES)
            except OSError:
                break
            if not chunk:
                break
            raw.data += chunk
            over = max_bytes is not None and len(raw.data) > max_bytes
            if callback_failed:
                continue
            try:
                assert on_chunk is not None
                on_chunk(stream_name, chunk)
            except Exception:
                callback_failed = True
                logger.exception(
                    "run_tracked on_live_chunk callback failed; no longer calling it"
                )
    finally:
        if not over:
            try:
                raw.buffer.close()
            except OSError:
                pass
        raw.done.set()


def _translate_newlines(data: bytes | bytearray, encoding: str, errors: str) -> str:
    """*data* decoded with *encoding*/*errors* and CRLF/CR normalized to
    LF -- exactly CPython's own ``subprocess.Popen._translate_newlines``,
    which is what ``communicate()`` applies to a text-mode pipe's full,
    accumulated bytes. Reproduced here (rather than reached through
    ``communicate()`` itself) because :func:`run_tracked`'s own
    live-chunk reader threads (#741) read ``proc.stdout``/``proc.stderr``'s
    raw buffer directly, bypassing the ``TextIOWrapper`` that would
    otherwise apply this on ``communicate()``'s behalf.
    """
    text = data.decode(encoding, errors)
    return text.replace("\r\n", "\n").replace("\r", "\n")


#: How long :func:`_wait_after_kill` waits (``Popen.wait`` with a timeout) for a process
#: `kill_process_group` already sent SIGKILL to before giving up on that
#: and reaping it directly instead (#838).
_KILL_WAIT_DEADLINE_SECONDS = 5.0


def _wait_after_kill(
    proc: subprocess.Popen[Any],
    pgid: int | None,
    pgid_seen_gone: list[bool],
    *,
    deadline_seconds: float | None = None,
    poll_seconds: float = _SIGNAL_POLL_SECONDS,
) -> None:
    """Wait for *proc*, whose group :func:`kill_process_group` has already
    sent SIGKILL, with a deadline -- never ``Popen.wait()``'s own
    unbounded wait (#838: a `cof` was found blocked right there, in the
    untimed branch of ``Popen._wait``, taking ``Popen``'s own
    ``_waitpid_lock`` -- a plain ``threading.Lock`` that had been left
    held).

    Waits in slices with ``proc.wait(timeout=...)``, never a plain
    ``poll()`` plus ``sleep()``: unlike ``poll()``'s own ``_internal_poll``,
    which gives up the instant a non-blocking ``acquire(False)`` on that
    same lock fails and returns ``None`` right away regardless, a timed
    ``wait()`` keeps retrying that same non-blocking acquire with its own
    backoff for the whole slice, reaping the process the moment it can
    rather than only at the next slice's edge -- so an uncancelled step
    that merely timed out, which also reaches this function, waits no
    longer than it would have waited for ``communicate()`` to notice on
    its own. Re-sends SIGKILL to *pgid* on the same cadence
    :func:`_communicate_promptly` already uses, for the same reason a
    single ``killpg`` from the signal handler can still race a child the
    group's own leader forked right at that instant.

    Falls back to :func:`_reap_with_waitpid` -- a direct, lock-free
    ``os.waitpid`` -- once *deadline_seconds* passes with ``wait()``
    never once reporting the process gone: at that point something has
    held ``_waitpid_lock`` for far longer than a killed child could ever
    take to become a zombie, so waiting on it any further, through any
    call that still goes anywhere near it, would only repeat the bug
    this function exists to end. *deadline_seconds*, left at its default
    of ``None``, reads module-level :data:`_KILL_WAIT_DEADLINE_SECONDS`
    at call time rather than once at import time.
    """
    if deadline_seconds is None:
        deadline_seconds = _KILL_WAIT_DEADLINE_SECONDS
    deadline = time.monotonic() + deadline_seconds
    while proc.returncode is None:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        if pgid is not None and not pgid_seen_gone and _repeat_group_kill(pgid):
            pgid_seen_gone.append(True)
        try:
            proc.wait(timeout=min(poll_seconds, remaining))
        except subprocess.TimeoutExpired:
            continue
    if proc.returncode is None:
        _reap_with_waitpid(proc)


def _kill_and_wait_after_cancellation(
    proc: subprocess.Popen[Any], pgid: int | None, pgid_seen_gone: list[bool]
) -> None:
    """``kill_process_group(proc)`` plus a bounded, reaping wait -- shared
    by every exception path in :func:`run_tracked` that must end *proc*
    rather than let it (or a wait for it) outlive the exception unwinding
    past it (#838, #893).

    One more ``killpg`` after the wait, unless :func:`_wait_after_kill`
    (via `_communicate_promptly`'s own repeat-kill cadence) already
    confirmed *pgid* empty: a child the group's own leader forked at the
    exact instant of the first kill must not be left running past this
    call either, the same reasoning as :func:`_repeat_group_kill`'s own
    docstring.
    """
    kill_process_group(proc)
    _wait_after_kill(proc, pgid, pgid_seen_gone)
    if not pgid_seen_gone:
        _repeat_group_kill(pgid)


def _reap_with_waitpid(proc: subprocess.Popen[Any], *, deadline_seconds: float = 2.0) -> None:
    """Set *proc*'s own ``returncode`` via a direct ``os.waitpid`` call,
    bypassing ``Popen``'s own ``_waitpid_lock`` entirely (#838) -- called
    only once :func:`_wait_after_kill`'s own deadline has already passed
    with ``wait()`` never once seeing the process reaped through it.

    POSIX only, like the rest of this module's own process-group handling
    -- falls back to a plain, unbounded ``proc.wait()`` on any other
    platform, exactly as before this function existed: *proc* there was
    never put in its own process group either (see
    :func:`kill_process_group`'s own docstring), and nothing has
    established the same stuck-lock hazard off this platform.

    ``os.waitpid(pid, os.WNOHANG)`` touches none of ``Popen``'s own
    locking -- it is the same raw syscall ``Popen._try_wait`` wraps, used
    directly here instead of through any ``Popen`` method that would take
    that lock first. A process already sent SIGKILL should already be a
    zombie by the time this runs (:func:`_wait_after_kill` already waited
    several seconds and repeated the kill); this still polls a short
    while rather than assuming so on the very first call, and always sets
    ``returncode`` to something before returning, never leaves it unset
    -- so a later ``Popen.__exit__``/``wait()`` call on the same object
    (its own ``if self.returncode is not None: return self.returncode``
    check, the very first thing either one does) never reaches that lock
    either.
    """
    if proc.returncode is not None:
        return
    if os.name != "posix":
        proc.wait()
        return
    deadline = time.monotonic() + deadline_seconds
    while proc.returncode is None:
        try:
            pid, sts = os.waitpid(proc.pid, os.WNOHANG)
        except ChildProcessError:
            proc.returncode = 0
            break
        if pid == proc.pid:
            try:
                proc.returncode = os.waitstatus_to_exitcode(sts)
            except ValueError:
                proc.returncode = -signal.SIGKILL
            break
        if time.monotonic() >= deadline:
            # Never leave this unset: a later `Popen.__exit__`/`wait()`
            # call would otherwise reach `Popen`'s own lock again (#838).
            proc.returncode = -signal.SIGKILL
            break
        time.sleep(0.05)


def _communicate_promptly(
    proc: subprocess.Popen[Any],
    *,
    input: str | bytes | None,
    timeout: float | None,
    pgid: int | None = None,
    poll_seconds: float = _SIGNAL_POLL_SECONDS,
    pgid_seen_gone: list[bool] | None = None,
    reader_done_events: Sequence[threading.Event] = (),
    over_limit: Callable[[], OutputLimitExceeded | None] | None = None,
    check_silence: Callable[[], None] | None = None,
) -> tuple[Any, Any]:
    """``proc.communicate()``, but never in one single wait as long as
    *timeout* itself (#385 follow-up).

    A plain ``proc.communicate(timeout=timeout)`` sits in one ``select()``
    bounded only by *timeout*, which can be minutes long for a slow curl/
    ffmpeg step — exactly the kind of single blocking call that defers a
    signal delivered to some *other* thread (ordinarily the main thread
    here, in a plain sequential chain, with a Rich ``Live`` refresh thread
    alive alongside it for the duration of the step) until it returns on
    its own. Calling ``communicate`` repeatedly with a short *poll_seconds*
    timeout instead returns this thread to bytecode that often, while
    *timeout* — the step's own deadline — is kept exactly via a wall-clock
    deadline computed up front, not reset by each retry.

    *input* is never handed to ``communicate()`` itself (a regression:
    CPython 3.11's POSIX ``Popen._communicate`` only ever registers
    ``stdin`` for writing, and only ever closes it, on the *first* call —
    ``self.stdin and input`` gates the selector registration, ``not
    self._communication_started`` gates the close. Passing *input* again
    on a retry raises ``ValueError: Cannot send input after starting
    communication``. Passing it only on the first call and ``None``
    after would leave any input not fully written inside that first
    short slice never resumed or closed, and a child that hadn't yet
    finished reading stdin would wait for EOF until *timeout* itself,
    or forever with no timeout). Instead,
    if there is input to send *and* ``proc.stdin`` is a real pipe (a
    ``subprocess.Popen`` always has one whenever ``run_tracked`` passed
    ``input``; a bare duck-typed test double usually does not), a helper
    thread (the same shape CPython's own Windows ``communicate`` uses for
    stdin) writes and closes it on its own, and ``proc.stdin`` is set to
    ``None`` first so ``communicate`` — now only ever called with
    ``input=None`` — never touches it itself: stdout/stderr are its only
    job here. The thread isn't joined: once the deadline is hit or the
    process is killed, the reader going away unblocks a pending write
    with ``BrokenPipeError`` on its own almost at once, and joining
    unconditionally would reintroduce the exact unbounded-wait bug class
    this module exists to close, this time inside the one place meant to
    guarantee *timeout* itself. Without a real ``proc.stdin`` to hand to a
    thread, this falls back to passing *input* on the first call and
    ``None`` after — safe there only because none of this catalog's own
    ``Popen`` test doubles actually model a retry losing unwritten input.

    *pgid*, when given (an isolated child -- see its own helper
    ``_isolated_pgid``), is repeat-killed (``_repeat_group_kill``) after
    every slice in which cancellation is still set outside
    ``CancellationToken.cleanup``: the single ``killpg`` call
    ``kill_process_group`` already sent from the signal handler can race
    a child the tracked process forks right at that instant (see that
    helper's own docstring), so this keeps retrying it, at the same
    cadence as everything else here, until ``communicate`` actually sees
    EOF. Stops calling it again, for the rest of this call, the first
    time it reports the group already gone (#411) -- the leader can
    exit on its own right before the signal, in which case
    ``CancellationToken.request()``'s own ``kill_process_group`` finds
    it already reaped and sends no ``killpg`` at all, leaving this loop
    to send the first one; once that confirms the group is empty, the
    pgid is free for the kernel to reuse, and a further ``killpg`` here
    could then reach an unrelated process that happened to get it,
    rather than this one's own already-gone group.

    *pgid_seen_gone*, when given, records that same outcome for
    ``run_tracked`` to see even when this call raises instead of
    returning: a plain local variable here would be lost the moment an
    exception unwinds through this function, and ``run_tracked``'s own
    ``except`` blocks need to know not to send one more ``killpg`` to a
    pgid this call already confirmed empty (#411 follow-up).

    *reader_done_events*, when given (``run_tracked``'s own live-chunk
    readers -- #741), must also all be set before this returns: the
    step's own deadline covers process exit and EOF on every pipe, the
    single wait a plain ``communicate()`` itself makes. Each slice waits on
    the first of these events that isn't set yet, bounded by *poll_seconds*
    against the same deadline and repeat-killing *pgid* on the same cadence,
    and only then on the process itself -- a background
    child that inherited the pipe and kept its write end open is exactly
    what this keeps waiting for, and what blows the deadline and raises
    ``TimeoutExpired`` here, the same as a slow process itself would.

    *over_limit*, when given, is asked before every slice and before this
    returns: an error it gives is raised (#1093).

    *check_silence*, when given, is called after a slice in which the
    process hasn't ended, and raises when its output has been silent for too
    long (#1164).
    """
    # getattr, not proc.stdin: a Popen-like test double that never
    # models a `stdin` attribute at all (most of this catalog's own
    # subprocess.Popen fakes) must keep working exactly as before --
    # for those, falling back to passing *input* to `communicate()` on
    # the first call only is safe, since none of them actually exercise
    # a retry that would lose it.
    stdin = getattr(proc, "stdin", None)
    threaded_stdin = input is not None and stdin is not None
    if threaded_stdin:
        # Encoded here, on the calling thread -- not inside `_feed_stdin`'s
        # own thread -- so a `UnicodeEncodeError` surfaces synchronously
        # and fails this step the same way it always has, instead of
        # only ever printing from the writer thread's own excepthook
        # while the child just sees EOF (#385). `text=True`
        # gives a `TextIOWrapper` with its own `.buffer`, the raw byte
        # stream `communicate()` itself writes/reads through -- the same
        # invariant `subprocess.Popen.communicate` itself enforces (text
        # mode takes `str` input, binary mode takes `bytes`) means *input*
        # matches whichever of these two branches applies.
        assert stdin is not None
        is_text_mode = hasattr(stdin, "buffer")
        if is_text_mode:
            assert isinstance(input, str)
            data: bytes = input.encode(stdin.encoding, stdin.errors)
            # `detach()`, not a plain `.buffer` read (a regression in #385,
            # confirmed by direct measurement): once this
            # function returns, `stdin` -- the local name for the
            # `TextIOWrapper` -- goes out of scope and is garbage
            # collected almost at once. Its own finalizer still calls
            # `close()`, which flushes *and closes the buffer it wraps*
            # even though nothing was ever written through the wrapper
            # itself -- on *this*, the main thread. That flush blocks for
            # as long as the writer thread's own in-flight `write()` holds
            # the buffer's internal lock (a pipe nothing reads never
            # unblocks it), in C, where no pending signal is ever checked
            # (measured: ~0.03s before this regression, ~6s after, with a
            # SIGINT at 1.5s only surfacing at 6.08s). `detach()`
            # disconnects the wrapper from its buffer first, so its own
            # finalizer has nothing left to flush or close -- the writer
            # thread becomes the buffer's only owner.
            raw_stdin = stdin.detach()
        else:
            raw_stdin = stdin
            assert isinstance(input, bytes)
            data = input
        proc.stdin = None
        threading.Thread(
            target=_feed_stdin, args=(raw_stdin, data), daemon=True
        ).start()
    if timeout is None:
        deadline = None
    else:
        deadline = time.monotonic() + timeout
        full_timeout = timeout
    first = True
    pgid_gone = False
    while True:
        if deadline is None:
            slice_timeout = poll_seconds
        else:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise subprocess.TimeoutExpired(proc.args, full_timeout)
            slice_timeout = min(poll_seconds, remaining)
        # The readers first, the process after them: a program's pipes close
        # when it ends, and an event wakes this thread at once, where
        # `communicate()` with no pipe of its own to watch only polls for the
        # process's exit.
        token = get_token()
        pending = next((event for event in reader_done_events if not event.is_set()), None)
        # Asked after that, not before: a reader that goes over and stops in
        # between is seen now, or is still pending and seen in the next slice.
        if over_limit is not None:
            exceeded = over_limit()
            if exceeded is not None:
                raise exceeded
        if pending is not None:
            # Keep repeat-killing *pgid* on the same cadence as the
            # process-wait phase below; the `while` above re-checks the
            # deadline on every iteration either way. `Event.wait` is
            # `Condition`-backed, the same #555-style exposure
            # `acquire_promptly` wraps its own `Semaphore.acquire` in -- a
            # first signal's handler raising between `Condition.__exit__`'s
            # own frame being entered and the line inside it that releases
            # the lock would otherwise leak it held forever, wedging the
            # reader thread's own `done.set()` call against it next.
            with deferred_signal_region():
                pending.wait(slice_timeout)
        else:
            try:
                if threaded_stdin:
                    return proc.communicate(timeout=slice_timeout)
                return proc.communicate(input=input if first else None, timeout=slice_timeout)
            except subprocess.TimeoutExpired:
                first = False
                if check_silence is not None:
                    check_silence()
        if pgid is not None and not pgid_gone and token.is_set() and not token.in_cleanup():
            pgid_gone = _repeat_group_kill(pgid)
            if pgid_gone and pgid_seen_gone is not None:
                pgid_seen_gone.append(True)


@dataclass
class _RawPipe:
    """One stream of a :func:`run_tracked` child that a thread of its own
    reads through :func:`_read_raw_for_live_promptly`."""

    #: Has to live as long as the pipe is read: a text-mode one that is
    #: collected closes the buffer inside it.
    pipe: Any
    data: bytearray = field(default_factory=bytearray)
    done: threading.Event = field(default_factory=threading.Event)

    @property
    def buffer(self) -> Any:
        """A text-mode pipe is read through its own raw buffer."""
        return getattr(self.pipe, "buffer", self.pipe)

    @property
    def encoding(self) -> str | None:
        """``None`` for a pipe opened with ``text=False``."""
        return getattr(self.pipe, "encoding", None)

    def text(self) -> Any:
        """Everything read, as ``Popen.communicate()`` gives it."""
        if self.encoding is None:
            return bytes(self.data)
        return _translate_newlines(self.data, self.encoding, self.pipe.errors)

    def text_so_far(self, max_bytes: int) -> str:
        """What was read before the child was stopped: the first *max_bytes*,
        without the character the cut may have gone through."""
        data = bytes(self.data[:max_bytes])
        text = codecs.getincrementaldecoder(self.encoding or "utf-8")("replace").decode(data)
        return text.replace("\r\n", "\n").replace("\r", "\n")


def _output_over(
    binary: str, pipes: dict[str, _RawPipe], limit: OutputLimit
) -> OutputLimitExceeded | None:
    """The error for the first of *pipes* that holds more than *limit*."""
    for name, pipe in pipes.items():
        if len(pipe.data) <= limit.max_bytes:
            continue
        return OutputLimitExceeded(
            f"the {name} of {binary!r} has",
            limit,
            ending=", and it was stopped",
            printed={other: p.text_so_far(limit.max_bytes) for other, p in pipes.items()},
            cut=name,
        )
    return None


def run_tracked(
    cmd: Sequence[str],
    *,
    capture_output: bool = True,
    text: bool = True,
    timeout: float | None = None,
    input: str | bytes | None = None,
    cwd: str | None = None,
    env: dict[str, str] | None = None,
    pass_fds: Sequence[int] = (),
    new_session: bool = False,
    on_line: Callable[[str], None] | None = None,
    on_live_chunk: Callable[[str, bytes], None] | None = None,
    silence: SilenceLimit | None = None,
) -> subprocess.CompletedProcess[Any]:
    """``subprocess.run``, but tracked by :func:`get_token` for the whole
    time the child can block (#356).

    Every plugin/adapter in this catalog whose child can run for more
    than an instant (curl — so every model adapter and HTTP-backed
    plugin that goes through ``curl_support.run_curl``, plus ffmpeg,
    ComfyUI's own curl calls, a PDF renderer, gpg) goes through this
    instead of calling ``subprocess.run`` directly, so a cancelled run's
    signal handler can kill it the same way it already kills a
    ``run_binary`` child, rather than the main thread blocking on it
    until it finishes on its own. ``pass_fds`` exists for
    ``curl_support._run_curl_posix``, which hands curl its request
    config over an inherited pipe fd rather than argv or a temp file.

    Also refuses to even start a new child once cancellation has already
    been requested — :meth:`CancellationToken.starting` asks right before
    the ``Popen`` — unless called from inside :meth:`CancellationToken.cleanup` (a
    ``finally:`` block must still be able to run its own subprocess
    steps after the run it's cleaning up from was cancelled).

    ``new_session=True`` starts the child in its own process group even
    when the token is not armed, so a timeout or a cancellation kills
    everything the child started — for a headless child that never needs
    the controlling terminal (``agent_cli``'s coding-agent CLIs).

    ``on_line``, when given, is called with each line of stdout (trailing
    newline stripped) as it arrives, from a reader thread of its own — the
    poll cadence above, the stdin feeder thread, the repeat group kill and
    this function's timeout/cancellation behaviour are all unchanged either
    way (#636). The returned ``CompletedProcess.stdout`` is unaffected: the
    reader thread only observes the bytes, it doesn't consume them instead
    of ``communicate()``. Invalid bytes mid-stream (a ``UnicodeDecodeError``
    with ``text=True``) still fail this call once the child has fully exited
    and the reader thread has drained the rest of its output, the same as a
    plain ``communicate()`` always has for the same bytes (#636 follow-up).

    ``on_live_chunk``, when given, is called with ``("stdout" | "stderr",
    chunk)`` as raw bytes arrive on either stream, each from a reader
    thread of its own reading the pipe's own raw buffer directly (never
    through its ``TextIOWrapper``'s own line-by-line, universal-newline
    reads). The returned ``CompletedProcess.stdout``/``.stderr`` are
    decoded once, after both reader threads reach EOF, from the full
    accumulated bytes of each stream in turn (stdout before stderr) --
    the exact same decode ``communicate()`` itself applies to a text-mode
    pipe's full buffer, so they are byte-for-byte identical to a plain run
    with no live wiring at all, CRLF and any ``UnicodeDecodeError`` (text,
    position, and which stream's error wins when both have one) included
    (#741). Each reader thread reads until its pipe's write end actually
    closes -- a background grandchild that keeps a pipe open blocks this
    exactly as it would block a plain ``communicate()``, bounded only by
    this call's own *timeout*/cancellation, never by some shorter interval
    before truncating (#741 follow-up). Never combined with ``on_line`` —
    nothing in this catalog needs both at once.

    Inside a tool step both streams are held to the step's own limit
    (``core.output_limit``, #1093), counted while they are read: over it the
    process and everything it started is killed, as on a timeout, and
    :class:`OutputLimitExceeded` carries what had come. An ``on_line`` caller
    (a coding agent's session) is not: its lines are read, not brought back.

    *silence*, only together with ``on_line``, ends the process as a timeout
    does once its stdout has been silent for that long, with
    :class:`OutputSilent` (#1164).
    """
    assert silence is None or on_line is not None
    token = get_token()
    limit = None if on_line is not None else step_output_limit()
    # `None` when *timeout* is: the wait for an `on_line` reader in the
    # finally block below then has no deadline of its own.
    call_deadline = None if timeout is None else time.monotonic() + timeout
    cmd = list(cmd)
    popen_kwargs: dict[str, Any] = {"cwd": cwd, "env": program_env(env)}
    if capture_output:
        popen_kwargs["stdout"] = subprocess.PIPE
        popen_kwargs["stderr"] = subprocess.PIPE
    if input is not None:
        popen_kwargs["stdin"] = subprocess.PIPE
    else:
        popen_kwargs["stdin"] = program_stdin()
    if text:
        popen_kwargs["text"] = True
    if pass_fds:
        popen_kwargs["pass_fds"] = tuple(pass_fds)
    # #893: a first signal's handler must not raise anywhere between
    # creating this step's own process and this step being fully wired
    # and ready to run -- from `Popen()` through `track_cm.__enter__()`
    # registering it and the reader threads built below, ending inside
    # the `try` just below this comment, not at `track_cm.__enter__()`
    # itself. `CancellationToken.request` still runs off the raw signal
    # regardless (`cli.interrupts._SignalWatcher`), so a process already
    # tracked by the time a signal lands is still killed at once; this
    # region only defers the *exception* a first signal's own handler
    # would otherwise raise into `Popen()` itself (orphaning the child it
    # had just forked) or anywhere before this step is fully wired and
    # running. The region is exited explicitly below, inside one of the
    # `try` blocks whose own `except BaseException` kills and reaps this
    # same process -- never before it -- so a parked exception that
    # surfaces there is still caught by that cleanup rather than
    # escaping around it.
    region = deferred_signal_region()
    region.__enter__()
    try:
        with token.starting():
            proc = subprocess.Popen(
                cmd,
                start_new_session=(os.name == "posix" and (token.armed or new_session)),
                **popen_kwargs,
            )
            # Captured once, right after Popen, not re-derived later: a pgid
            # can never be reused while any member of it is still alive, so
            # this stays valid through every repeat kill below, including one
            # needed because of a process this same pgid's own leader forked
            # after this (#385, see _repeat_group_kill's own docstring).
            pgid = _isolated_pgid(proc)
            track_cm = token.track(proc)
            track_cm.__enter__()
    except BaseException:
        region.__exit__(*sys.exc_info())
        raise
    # A plain local in `_communicate_promptly` itself would be lost the
    # moment an exception unwinds through it -- this list is how it
    # tells the `except` blocks below not to repeat a `killpg` against a
    # pgid it already confirmed empty (#411 follow-up).
    pgid_seen_gone: list[bool] = []
    try:
        # `on_line`'s reader thread owns `proc.stdout` from here on -- the same
        # steal-the-attribute trick `_communicate_promptly` already plays with
        # `proc.stdin`, so `communicate()` below never touches it and `with
        # proc:`'s own `__exit__` never double-closes it.
        stdout_lines: list[str] | None = None
        decode_errors: list[BaseException] = []
        # `on_live_chunk` and a step's output limit steal both `proc.stdout` and
        # `proc.stderr` the same way, but read each one's raw `.buffer` directly
        # rather than the `TextIOWrapper` itself -- `_RawPipe.data` accumulates
        # the untouched bytes, decoded once below, after both reader threads
        # reach EOF, into `stdout`/`stderr` (#741, #1093).
        raw_pipes: dict[str, _RawPipe] = {}
        # Set by a live-chunk reader thread in its own `finally`, once it has
        # truly reached EOF (or stopped reading on an `OSError`) -- the step's
        # deadline, not an unbounded wait, is what `_communicate_promptly`
        # bounds waiting for these by (#741 follow-up).
        reader_done_events: list[threading.Event] = []
        # `(thread, join_timeout)`: a live-chunk reader's final join below is
        # only a brief bound, since `_communicate_promptly` already waited for
        # its EOF against the deadline (or an except block's own kill ended the
        # step without waiting for it); `on_line`'s reader has a 5s bound, and
        # once `_communicate_promptly` has returned `_wait_for_line_reader`
        # instead.
        reader_threads: list[tuple[threading.Thread, float | None]] = []
        # Kept so the finally block below can wait for this one thread — and
        # only this one, and only once `_communicate_promptly` has returned —
        # by what it is doing rather than for a fixed 5s (see the finally
        # block's own comment).
        on_line_thread: threading.Thread | None = None
        on_line_activity = _ReaderActivity()
        started_at = time.monotonic()
        # Set when the call's own deadline passed with that reader still
        # handing the process's own output to `on_line`.
        reader_overran = False
        if on_line is not None and proc.stdout is not None:
            stdout_lines = []
            raw_stdout, on_line_activity.pipe = _counting_stdout(proc.stdout)
            proc.stdout = None
            on_line_thread = threading.Thread(
                target=_read_lines_promptly,
                args=(raw_stdout, on_line, stdout_lines, decode_errors, on_line_activity),
                daemon=True,
            )
            reader_threads.append((on_line_thread, 5.0))
        if on_live_chunk is not None or limit is not None:
            for stream_name in ("stdout", "stderr"):
                pipe: Any = getattr(proc, stream_name, None)
                if pipe is None:
                    continue
                raw = _RawPipe(pipe)
                raw_pipes[stream_name] = raw
                setattr(proc, stream_name, None)
                reader_done_events.append(raw.done)
                reader_threads.append((
                    threading.Thread(
                        target=_read_raw_for_live_promptly,
                        args=(
                            raw,
                            stream_name,
                            on_live_chunk,
                            None if limit is None else limit.max_bytes,
                        ),
                        daemon=True,
                    ),
                    _SIGNAL_POLL_SECONDS,
                ))
        # Only threads whose own `.start()` actually succeeded land here --
        # joining one that never started raises `RuntimeError: cannot join
        # thread before it is started`, masking whatever `.start()` itself
        # raised (#636's `reader_started` flag, generalized from one thread
        # to this list).
        started_threads: list[tuple[threading.Thread, float | None]] = []
        # Set once `_communicate_promptly` returns without raising — the
        # finally block's own wait for `on_line_thread` is gated on this,
        # never on a timeout or other-exception path (see that block's own
        # comment). A cancellation that killed the process returns here too;
        # `_wait_for_line_reader` checks the token itself.
        success = False
    except BaseException:
        try:
            _kill_and_wait_after_cancellation(proc, pgid, pgid_seen_gone)
        finally:
            track_cm.__exit__(*sys.exc_info())
            region.__exit__(*sys.exc_info())
        raise
    try:
        with proc:
            try:
                # *proc* is already tracked (above) -- the deferred-signal
                # region opened before `Popen()` closes right here,
                # lexically inside this `try`, so a signal parked while
                # `Popen()`/`track_cm.__enter__()` ran is only ever raised
                # once this `except` is in a position to kill and reap
                # the very process it names (#893).
                region.__exit__(None, None, None)
            except BaseException:
                _kill_and_wait_after_cancellation(proc, pgid, pgid_seen_gone)
                raise
            try:
                # Started only once *proc* is already tracked -- not right
                # after `Popen` -- so a signal delivered between stealing
                # `proc.stdout`/`proc.stderr` above and getting here, or a
                # failed `Thread.start()` itself, can't orphan the child:
                # either way `proc` is already inside `token.track(proc)` and
                # this `with` block's own cleanup below still runs (#636
                # follow-up).
                for reader_thread, join_timeout in reader_threads:
                    reader_thread.start()
                    started_threads.append((reader_thread, join_timeout))
                try:
                    stdout, stderr = _communicate_promptly(
                        proc, input=input, timeout=timeout, pgid=pgid,
                        pgid_seen_gone=pgid_seen_gone,
                        reader_done_events=reader_done_events,
                        over_limit=(
                            None
                            if limit is None
                            else lambda: _output_over(cmd[0], raw_pipes, limit)
                        ),
                        check_silence=(
                            None
                            if silence is None
                            else lambda: _check_silence(cmd, silence, started_at, on_line_activity)
                        ),
                    )
                    success = True
                except subprocess.TimeoutExpired:
                    # Never waits for a reader's own EOF (#741 follow-up) --
                    # exactly like a plain `communicate()` timing out never
                    # does either. Killing the group closes the write end of
                    # a pipe a same-group background child was still holding
                    # open, which is what lets the reader thread actually
                    # finish during the brief join below; a child outside the
                    # group (a detached session) is left exactly as it would
                    # be left with no live wiring at all -- still running,
                    # its reader thread still blocked, abandoned as a daemon
                    # thread rather than waited on.
                    _kill_and_wait_after_cancellation(proc, pgid, pgid_seen_gone)
                    raise
                except BaseException:
                    # Cancellation already killed this process's group from the
                    # signal handler; this is the fallback for anything else
                    # that unwinds through here, the same as ``run_binary``.
                    # Never waits for a reader's own EOF either, for the same
                    # reason as the timeout path above.
                    _kill_and_wait_after_cancellation(proc, pgid, pgid_seen_gone)
                    raise
            finally:
                # The process has been waited on by now on every path above
                # (normally inside `communicate()`, or by the `except` blocks'
                # own `_wait_after_kill`). On the success path, `_communicate_promptly`
                # already waited for every live-chunk reader's own EOF against
                # the step's deadline (#741 follow-up), so this join is only
                # ever a brief formality there; on a timeout/cancellation/other
                # exception, a reader can still be blocked reading a pipe this
                # step's own kill never reached (a detached session) -- this
                # never waits for it either, leaving it running as an abandoned
                # daemon thread rather than joining it unboundedly.
                for reader_thread, join_timeout in started_threads:
                    if success and reader_thread is on_line_thread:
                        continue
                    reader_thread.join(timeout=join_timeout)
                if limit is not None:
                    # Left open by its reader, for a child that was still printing.
                    for raw in raw_pipes.values():
                        if len(raw.data) > limit.max_bytes:
                            raw.buffer.close()
                # Only when `_communicate_promptly` returned: the process has
                # exited (by itself, or killed by a cancellation), and what is
                # left of its output is whatever `on_line_thread` has not
                # handed on yet. `_wait_for_line_reader` waits for that and
                # for nothing else.
                if success and on_line_thread is not None:
                    reader_overran = _wait_for_line_reader(
                        on_line_thread, on_line_activity, token, call_deadline
                    )
    finally:
        track_cm.__exit__(None, None, None)

    if reader_overran and timeout is not None:
        # The process exited in time, but its output had not all been
        # handed to `on_line` when this call's own deadline passed: a
        # timeout, the same as a live-chunk reader still short of EOF at
        # the deadline is, never the lines read so far passed off as the
        # whole output. Nothing is killed here: the process was reaped
        # long ago, and a process group whose leader is gone is not safe
        # to signal this much later (see `_repeat_group_kill`).
        raise OutputNotHandedOver(proc.args, timeout)
    if stdout_lines is not None:
        stdout = "".join(stdout_lines)
    if decode_errors:
        # Re-raised loudly, the same as a plain `communicate()` always has
        # for the same bytes -- a decode error must fail this step, not
        # return it truncated with no error at all (#636 follow-up).
        raise decode_errors[0]
    # Decoded in the same order `Popen.communicate()` itself always
    # decodes a text-mode pipe's full buffer -- stdout before stderr -- so
    # a `UnicodeDecodeError` raised here matches a plain run's own exactly
    # (text, byte position, and which stream wins when both have one)
    # (#741).
    if "stdout" in raw_pipes:
        stdout = raw_pipes["stdout"].text()
    if "stderr" in raw_pipes:
        stderr = raw_pipes["stderr"].text()
    return subprocess.CompletedProcess(cmd, proc.returncode, stdout, stderr)
