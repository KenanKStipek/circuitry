"""A stop signal counts for a branch from the moment it arrives (#1152).

Python hands a signal to the main thread, and `cli.interrupts._SignalWatcher`
has a thread of its own that hears of it earlier. Both need their turn first,
and a branch that runs on meanwhile must not start anything more. Here neither
of the two gets its turn before the branch is done, so nothing depends on how
busy the computer is:

- The main thread sleeps for as long as the branches run. The signal goes to the
  branch's own thread (`pthread_kill`), so it doesn't wake the main one.
- The watcher's thread doesn't come back from its wait.
"""

from __future__ import annotations

import concurrent.futures
import os
import select
import signal
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest

from circuitry.adapters.base import GenerateResult
from circuitry.adapters.factory import ADAPTER_REGISTRY
from circuitry.cli import interrupts
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.interrupts import sigterm_as_interrupt
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core import dynamic, loop
from circuitry.core.cancellation import (
    RunCancelledBySignal,
    as_completed_promptly,
    get_token,
    run_tracked,
)
from circuitry.plugins.base import ToolResult
from circuitry.plugins.factory import PLUGIN_REGISTRY
from circuitry.preflight import CheckResult

pytestmark = pytest.mark.skipif(
    os.name != "posix", reason="`_SignalWatcher` is POSIX only"
)

#: Longer than any test here takes.
_LONG = 60.0


def _signal_this_thread() -> None:
    """The kernel runs the signal's handler before this returns."""
    signal.pthread_kill(threading.get_ident(), signal.SIGTERM)


def _wait_until(ready: Callable[[], bool]) -> None:
    deadline = time.monotonic() + _LONG
    while not ready():
        assert time.monotonic() < deadline
        time.sleep(0.001)


def _main_thread_sleeps() -> bool:
    """Whether it is in the wait of `_wait_for_every_branch`."""
    main = threading.main_thread().ident
    assert main is not None
    codes = []
    frame = sys._current_frames().get(main)
    while frame is not None:
        codes.append(frame.f_code)
        frame = frame.f_back
    return (
        codes[0] is threading.Condition.wait.__code__
        and concurrent.futures.wait.__code__ in codes
    )


def _wait_for_every_branch(futures: Iterable[Any]) -> Iterator[Any]:
    """`as_completed_promptly`, but the main thread sleeps until the last
    branch is done, not for 0.2 s at most."""
    every = list(futures)
    concurrent.futures.wait(every)
    yield from as_completed_promptly(every)


@dataclass
class _Run:
    result: RunResult
    #: What has run, in the order in which it began.
    ran: list[str]
    #: The names of the steps that have an `effect_start`.
    started: list[str]


@dataclass(frozen=True)
class _StepPlugin:
    """Notes that it ran, and does what its params say. In place of a real one,
    `uuid`: a plan can only use a tool that exists."""

    ran: list[str]
    another_waits: threading.Event
    name: str = "uuid"

    def execute(self, *, params: dict[str, Any], timeout_seconds: int = 300) -> ToolResult:
        del timeout_seconds
        self.ran.append(str(params["as"]))
        if params.get("until_another_waits"):
            assert self.another_waits.wait(_LONG)
        if params.get("signal"):
            _wait_until(_main_thread_sleeps)
            _signal_this_thread()
        return ToolResult(value="x", raw={}, stderr="no", ok=not params.get("fail"))

    def check(self) -> CheckResult:
        return CheckResult(ok=True)


@dataclass(frozen=True)
class _Adapter:
    """Has a plan if it is asked for one, and no answer to any other question.
    One that says "signal" sends it."""

    ran: list[str]
    name: str

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> Any:
        del model, timeout_seconds
        self.ran.append(f"question to {self.name}")
        if "signal" in prompt:
            _wait_until(_main_thread_sleeps)
            _signal_this_thread()
        if "make a plan" in prompt:
            step = _STOP if "to stop" in prompt else _NEXT
            return GenerateResult(text=f"effects: [{step}]", raw={})
        raise TimeoutError("no answer")


_RunHeldBack = Callable[[str], _Run]


@pytest.fixture
def run_held_back(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> _RunHeldBack:
    """Runs a document as `cof run` does, with the two threads held back."""

    def go(document: str) -> _Run:
        ran: list[str] = []
        started: list[str] = []
        another_waits, over = threading.Event(), threading.Event()
        wait_for_a_signal = interrupts._SignalWatcher._wait

        def held_back(self: interrupts._SignalWatcher) -> None:
            over.wait(_LONG)
            wait_for_a_signal(self)

        monkeypatch.setattr(interrupts._SignalWatcher, "_wait", held_back)
        for module in (dynamic, loop):
            monkeypatch.setattr(module, "as_completed_promptly", _wait_for_every_branch)
        monkeypatch.setitem(
            PLUGIN_REGISTRY, "uuid", lambda cfg: _StepPlugin(ran, another_waits)
        )
        for name in ("one", "other"):
            monkeypatch.setitem(
                ADAPTER_REGISTRY, name, lambda cfg, name=name: _Adapter(ran, name)
            )

        def look_for_one_that_waits(state: dict[str, Any]) -> None:
            if "'waiting_for': 'gpu'" in str(state):
                another_waits.set()

        path = tmp_path / "doc.yml"
        path.write_text(document, encoding="utf-8")
        request = RunRequest(
            orchestration_path=path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={"input": {"items": [1, 2]}},
            config=CircuitryConfig(
                default_adapter="one",
                default_model="m",
                runtime={"concurrency_groups": {"gpu": 1}},
            ),
            skip_preflight=True,
            effect_start_observer=lambda path, node: started.append(path.split(".")[-1]),
            state_observer=look_for_one_that_waits,
        )
        with sigterm_as_interrupt():
            try:
                result = run(request)
            finally:
                over.set()
        return _Run(result, ran, started)

    return go


def _tool(name: str, more: str = "", **params: bool) -> str:
    does = "".join(f", {key}: true" for key in params)
    return f"{{type: tool, name: {name}, provider: uuid, params: {{as: {name}{does}}}{more}}}"


_STOP = _tool("stop", signal=True)
_NEXT = _tool("next")
_ALWAYS = "{mode: cel, expr: 'true'}"


def _tree(*branches: str, more: str = "") -> str:
    return "effects:\n  - type: dynamic\n    name: tree\n    flow: tree\n" + (
        f"{more}    effects:\n" + "".join(f"      - {branch}\n" for branch in branches)
    )


def _in_a_branch(*steps: str) -> str:
    """*steps*, one after the other, in a branch of a tree."""
    return _tree(f"{{type: dynamic, name: branch, effects: [{', '.join(steps)}]}}")


def _parallel_loop(*body: str, more: str = "") -> str:
    return (
        f"effects:\n  - type: loop\n    name: lp\n    flow: tree\n{more}"
        f"    each: {{in: input.items, as: x}}\n    body: [{', '.join(body)}]\n"
    )


_ONE_AT_A_TIME = "    max_concurrency: 1\n"

_THEN_ANOTHER_STEP = {
    "a tool": _in_a_branch(_STOP, _NEXT),
    "a yield": _in_a_branch(_STOP, "{type: yield, name: next, template: x}"),
    "a prompt": _in_a_branch(_STOP, "{type: prompt, name: next, template: x}"),
    "a use": _in_a_branch(
        _STOP,
        "{type: use, name: next, inline: 'effects: [{type: yield, name: y, template: x}]'}",
    ),
    "a reflector": _in_a_branch(
        _STOP,
        "{type: reflector, name: next, plan_from_step: plan, "
        "effects: [{type: prompt, name: plan, template: x}]}",
    ),
    "in an if": _in_a_branch(f"{{type: if, if: {_ALWAYS}, then: [{_STOP}, {_NEXT}]}}"),
    "in a pass of a parallel loop": _parallel_loop(_STOP, _NEXT, more=_ONE_AT_A_TIME),
    "a branch that waits for a worker": _tree(_STOP, _NEXT, more=_ONE_AT_A_TIME),
}


@pytest.mark.parametrize("document", _THEN_ANOTHER_STEP.values(), ids=_THEN_ANOTHER_STEP)
def test_no_other_step_starts(run_held_back: _RunHeldBack, document: str) -> None:
    done = run_held_back(document)
    assert done.result.sigterm, done.result.error
    assert done.ran == ["stop"]
    assert "stop" in done.started
    assert "next" not in done.started


def test_a_plan_does_not_run(run_held_back: _RunHeldBack) -> None:
    done = run_held_back(
        _in_a_branch(
            "{type: reflector, name: r, plan_from_step: plan, allow_tools: [uuid], effects: "
            f"[{{type: prompt, name: plan, template: make a plan}}, {_STOP}]}}"
        )
    )
    assert done.result.sigterm, done.result.error
    assert done.ran == ["question to one", "stop"]
    assert done.started[-1] == "stop"


def test_no_other_plan_is_made(run_held_back: _RunHeldBack) -> None:
    done = run_held_back(
        _in_a_branch(
            "{type: reflector, name: r, plan_from_step: plan, allow_tools: [uuid], "
            "max_iterations: 2, "
            "effects: [{type: prompt, name: plan, template: make a plan to stop}]}"
        )
    )
    assert done.result.sigterm, done.result.error
    assert done.ran == ["question to one", "stop"]
    assert done.started[-1] == "stop"


_THEN_ANOTHER_PASS = {
    "a parallel loop's": _parallel_loop(_STOP, more=_ONE_AT_A_TIME),
    "a loop's over a list": _in_a_branch(
        f"{{type: loop, name: lp, each: {{in: input.items, as: x}}, body: [{_STOP}]}}"
    ),
    "a loop's with a condition": _in_a_branch(
        f"{{type: loop, name: lp, max_iterations: 2, while: {_ALWAYS}, body: [{_STOP}]}}"
    ),
}


@pytest.mark.parametrize("document", _THEN_ANOTHER_PASS.values(), ids=_THEN_ANOTHER_PASS)
def test_no_other_pass_starts(run_held_back: _RunHeldBack, document: str) -> None:
    done = run_held_back(document)
    assert done.result.sigterm, done.result.error
    assert done.ran == ["stop"]


_RETRIES = "retries: {max_attempts: 3, backoff_ms: 1}"


def test_no_other_attempt_of_a_tool_starts(run_held_back: _RunHeldBack) -> None:
    done = run_held_back(_in_a_branch(_tool("stop", f", {_RETRIES}", signal=True, fail=True)))
    assert done.result.sigterm, done.result.error
    assert done.ran == ["stop"]


_PROMPT = "{type: prompt, name: ask, template: signal"


def test_no_other_attempt_of_a_prompt_starts(run_held_back: _RunHeldBack) -> None:
    done = run_held_back(_in_a_branch(f"{_PROMPT}, {_RETRIES}}}"))
    assert done.result.sigterm, done.result.error
    assert done.ran == ["question to one"]


def test_no_other_provider_is_asked(run_held_back: _RunHeldBack) -> None:
    done = run_held_back(
        _in_a_branch(f"{_PROMPT}, provider_fallbacks: [other]}}")
    )
    assert done.result.sigterm, done.result.error
    assert done.ran == ["question to one"]


def test_no_other_attempt_of_a_use_starts(run_held_back: _RunHeldBack) -> None:
    child = f"effects: [{_tool('stop', signal=True)}]"
    done = run_held_back(
        _in_a_branch(
            f"{{type: use, name: child, inline: '{child}', "
            f"expect: {{mode: cel, expr: 'false'}}, {_RETRIES}}}"
        )
    )
    assert done.result.sigterm, done.result.error
    assert done.ran == ["stop"]


@pytest.mark.parametrize("asks", ["expect", "while"])
def test_no_model_is_asked_whether_to_go_on(run_held_back: _RunHeldBack, asks: str) -> None:
    question = "{mode: model, template: well}"
    done = run_held_back(
        _in_a_branch(_tool("stop", f", expect: {question}", signal=True))
        if asks == "expect"
        else _in_a_branch(
            f"{{type: loop, name: lp, max_iterations: 2, min_iterations: 1, "
            f"while: {question}, body: [{_STOP}]}}"
        )
    )
    assert done.result.sigterm, done.result.error
    assert done.ran == ["stop"]


def test_a_step_that_waited_for_its_slot_does_not_run(run_held_back: _RunHeldBack) -> None:
    """It has started, but there is nothing yet that a signal could end."""
    gpu = ", group: gpu"
    done = run_held_back(
        _tree(
            _tool("stop", gpu, signal=True, until_another_waits=True),
            f"{{type: dynamic, name: b, effects: [{_tool('first')}, {_tool('next', gpu)}]}}",
        )
    )
    assert done.result.sigterm, done.result.error
    assert sorted(done.ran) == ["first", "stop"]


def test_a_finally_runs_whole_with_its_trees(run_held_back: _RunHeldBack) -> None:
    """A signal that comes in it counts after it."""
    tree = (
        "{type: dynamic, name: t, flow: tree, max_concurrency: 1, "
        f"effects: [{_tool('left')}, {_tool('right')}]}}"
    )
    done = run_held_back(
        _tree(
            "{type: dynamic, name: branch, effects: "
            f"[{{type: dynamic, name: inner, effects: [{_tool('body')}], "
            f"finally: [{_STOP}, {tree}, {_tool('last')}]}}, {_NEXT}]}}"
        )
    )
    assert done.result.sigterm, done.result.error
    assert done.ran == ["body", "stop", "left", "right", "last"]


# The token and the watcher themselves.


@pytest.fixture
def held_back_watcher(monkeypatch: pytest.MonkeyPatch) -> Iterator[interrupts._SignalWatcher]:
    """The one of a run whose watcher thread never gets its turn."""
    over = threading.Event()
    wait_for_a_signal = interrupts._SignalWatcher._wait

    def held_back(self: interrupts._SignalWatcher) -> None:
        over.wait(_LONG)
        wait_for_a_signal(self)

    monkeypatch.setattr(interrupts._SignalWatcher, "_wait", held_back)
    try:
        with sigterm_as_interrupt():
            watcher = interrupts._active_watcher
            assert watcher is not None
            try:
                yield watcher
            finally:
                over.set()
    except KeyboardInterrupt:
        pass


def _on_a_thread(work: Callable[[], Any]) -> tuple[threading.Thread, list[Any]]:
    answers: list[Any] = []
    thread = threading.Thread(target=lambda: answers.append(work()), daemon=True)
    thread.start()
    return thread, answers


def _arrive(signum: int) -> None:
    """What the signal's handler in C does, and nothing of what Python does
    on the main thread after it."""
    watcher = interrupts._active_watcher
    assert watcher is not None
    os.write(watcher._write_fd, bytes([signum]))


def test_a_branch_that_asks_sees_which_signal_has_arrived(
    held_back_watcher: interrupts._SignalWatcher,
) -> None:
    token = get_token()
    thread, answers = _on_a_thread(token.is_set)
    thread.join(_LONG)
    assert answers == [False]
    _arrive(signal.SIGHUP)
    thread, answers = _on_a_thread(token.is_set)
    thread.join(_LONG)
    assert answers == [True]
    assert token.signum == signal.SIGHUP


def test_a_branch_sees_a_signal_that_waits_for_another_thread(
    held_back_watcher: interrupts._SignalWatcher, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The kernel has chosen a thread that isn't on a CPU, so nothing is in the
    pipe. On Linux it hands the signal to one that unblocks it. No test can hold
    back a thread in the kernel, so that is made here."""
    set_mask = signal.pthread_sigmask
    asker: list[int] = []

    def deliver(how: int, mask: Any) -> Any:
        before = set_mask(how, mask)
        if threading.get_ident() in asker:
            if how == signal.SIG_BLOCK:
                assert signal.SIGTERM in mask
            elif signal.SIGTERM not in mask:
                asker.clear()
                _arrive(signal.SIGTERM)
        return before

    def ask() -> bool:
        asker.append(threading.get_ident())
        return get_token().is_set()

    monkeypatch.setattr(held_back_watcher, "_kernel_queue", None)
    monkeypatch.setattr(signal, "pthread_sigmask", deliver)
    thread, answers = _on_a_thread(ask)
    thread.join(_LONG)
    assert answers == [True]


needs_kqueue = pytest.mark.skipif(
    not hasattr(select, "kqueue"), reason="macOS and the BSDs have it"
)


def test_a_run_starts_where_there_is_neither_linux_nor_a_kqueue(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Android, Cygwin, Solaris and AIX. A branch sees a signal there too."""
    monkeypatch.setattr(sys, "platform", "android")
    monkeypatch.delattr(select, "kqueue", raising=False)
    answers: list[bool] = []
    with pytest.raises(KeyboardInterrupt), sigterm_as_interrupt():
        watcher = interrupts._active_watcher
        assert watcher is not None
        assert watcher._kernel_queue is None

        def send_and_ask() -> None:
            _signal_this_thread()
            answers.append(get_token().is_set())

        thread = threading.Thread(target=send_and_ask)
        try:
            thread.start()
            thread.join(_LONG)
        finally:
            # The signal's exception can come out of either wait.
            thread.join(_LONG)
    assert answers == [True]


_ASKS_AFTER_A_SIGNAL = """
import os, signal, sys, threading
from circuitry.cli import interrupts
from circuitry.core.cancellation import get_token

signum, how = signal.Signals[sys.argv[1]], sys.argv[2]
if how == "ignored":
    signal.signal(signum, signal.SIG_IGN)
if how == "blocked":
    signal.pthread_sigmask(signal.SIG_BLOCK, {signum})
answers = []

def send_and_ask():
    os.kill(os.getpid(), signum)
    answers.append(get_token().is_set())

try:
    with interrupts.sigterm_as_interrupt():
        watcher = interrupts._active_watcher
        its_own = watcher._read_fd
        if how == "handled":
            # Another pipe, so that what the handler writes tells nobody.
            watcher._read_fd = os.pipe()[0]
            os.set_blocking(watcher._read_fd, False)
        thread = threading.Thread(target=send_and_ask)
        try:
            thread.start()
            thread.join()
        finally:
            watcher._read_fd = its_own
except KeyboardInterrupt:
    thread.join()
print(answers)
"""


@pytest.mark.parametrize(
    ("signal_name", "how", "answer"),
    [
        pytest.param("SIGTERM", "handled", True, marks=needs_kqueue),
        # Whoever started `cof` has seen to that, as `nohup` does.
        ("SIGHUP", "ignored", False),
        ("SIGTERM", "blocked", False),
    ],
)
def test_a_branch_sees_a_signal_when_it_is_sent_if_it_has_an_effect(
    tmp_path: Path, signal_name: str, how: str, answer: bool
) -> None:
    done = subprocess.run(
        [sys.executable, "-c", _ASKS_AFTER_A_SIGNAL, signal_name, how],
        capture_output=True, text=True, timeout=_LONG, cwd=tmp_path, check=False,
        env={**os.environ, "HOME": str(tmp_path)},
    )
    assert (done.stdout, done.stderr) == (f"[{answer}]\n", "")


def test_a_look_leaves_the_threads_signals_as_they_were(
    held_back_watcher: interrupts._SignalWatcher,
) -> None:
    def look() -> set[Any]:
        signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
        get_token().is_set()
        return signal.pthread_sigmask(signal.SIG_BLOCK, set())

    thread, answers = _on_a_thread(look)
    thread.join(_LONG)
    assert answers == [{signal.SIGTERM}]


def test_a_branch_waits_for_one_that_has_read_the_signal_and_not_said_so(
    held_back_watcher: interrupts._SignalWatcher, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The pipe is empty then, and nothing is requested yet."""
    token = get_token()
    has_read, goes_on = threading.Event(), threading.Event()
    request = token.request

    def request_later(signum: int | None = None) -> bool:
        has_read.set()
        assert goes_on.wait(_LONG)
        return request(signum=signum)

    monkeypatch.setattr(token, "request", request_later)
    _arrive(signal.SIGTERM)
    first, _ = _on_a_thread(held_back_watcher.take)
    assert has_read.wait(_LONG)
    second, answers = _on_a_thread(token.is_set)
    second.join(0.2)
    assert answers == []
    goes_on.set()
    second.join(_LONG)
    first.join(_LONG)
    assert answers == [True]


def test_the_main_thread_never_looks(
    held_back_watcher: interrupts._SignalWatcher,
) -> None:
    """A signal's handler could interrupt it there, with the lock held."""
    looks: list[None] = []
    token = get_token()
    token.take_signals_with(lambda: looks.append(None))
    assert not token.is_set()
    assert looks == []


def test_the_wait_before_an_attempt_ends_with_a_look(
    held_back_watcher: interrupts._SignalWatcher,
) -> None:
    def wait() -> str:
        try:
            get_token().sleep_or_raise(0)
        except RunCancelledBySignal:
            return "cancelled"
        return "over"

    _arrive(signal.SIGTERM)
    thread, answers = _on_a_thread(wait)
    thread.join(_LONG)
    assert answers == ["cancelled"]


def test_no_process_starts_after_the_signal(
    held_back_watcher: interrupts._SignalWatcher, tmp_path: Path
) -> None:
    def step() -> str:
        try:
            run_tracked(["touch", str(tmp_path / "ran")])
        except RunCancelledBySignal:
            return "cancelled"
        return "ran"

    _arrive(signal.SIGTERM)
    thread, answers = _on_a_thread(step)
    thread.join(_LONG)
    assert answers == ["cancelled"]
    assert not (tmp_path / "ran").exists()


def test_a_process_that_is_about_to_start_waits_for_the_last_look(
    held_back_watcher: interrupts._SignalWatcher,
) -> None:
    """The signal comes after the step has begun, right before the start."""

    def step() -> str:
        token = get_token()
        token.check()
        _arrive(signal.SIGTERM)
        try:
            with token.starting():
                return "started"
        except RunCancelledBySignal:
            return "cancelled"

    thread, answers = _on_a_thread(step)
    thread.join(_LONG)
    assert answers == ["cancelled"]
    assert not get_token()._others_starting


@pytest.mark.skipif(not hasattr(os, "fork"), reason="needs a fork")
def test_a_forked_child_does_not_wait_for_a_branch_of_its_parent(
    held_back_watcher: interrupts._SignalWatcher,
) -> None:
    """A branch looks while another one forks, so the child gets a lock that
    nobody in it gives back. (`python_eval` forks.)"""
    with held_back_watcher._taking:
        pid = os.fork()
        if pid == 0:
            code = 1
            try:
                thread, answers = _on_a_thread(get_token().is_set)
                thread.join(5)
                code = 0 if answers == [False] else 1
            finally:
                os._exit(code)
        _, status = os.waitpid(pid, 0)
    assert os.waitstatus_to_exitcode(status) == 0


def test_a_look_after_the_end_reads_nobody_elses_file() -> None:
    """A branch can be on its way to the watcher when that is closed, and the
    number of its pipe is given to the next file that is opened."""
    with sigterm_as_interrupt():
        watcher = interrupts._active_watcher
        assert watcher is not None
        number = watcher._read_fd
    ours, theirs = os.pipe()
    try:
        os.write(theirs, bytes([signal.SIGTERM]))
        if ours != number:
            os.dup2(ours, number)
        assert watcher.take() is False
        assert os.read(number, 1) == bytes([signal.SIGTERM])
    finally:
        for fd in {ours, theirs, number}:
            os.close(fd)
    assert not get_token().is_set()


def test_the_end_waits_for_a_branch_that_looks(monkeypatch: pytest.MonkeyPatch) -> None:
    """One that began to when the watcher's own thread was over."""
    closed = threading.Event()
    looks = threading.Event()
    thread, answers = None, []
    with sigterm_as_interrupt():
        watcher = interrupts._active_watcher
        assert watcher is not None
        number = watcher._read_fd
        join = watcher._thread.join

        def look() -> bool:
            with watcher._taking:
                looks.set()
                still_open = not closed.wait(0.3)
                os.fstat(number)
                return still_open

        def join_and_look(timeout: float | None = None) -> None:
            nonlocal thread, answers
            join(timeout)
            thread, answers = _on_a_thread(look)
            assert looks.wait(_LONG)

        monkeypatch.setattr(watcher._thread, "join", join_and_look)
    closed.set()
    assert thread is not None
    thread.join(_LONG)
    assert answers == [True]
