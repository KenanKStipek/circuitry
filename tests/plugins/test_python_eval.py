"""Tests for the ``python_eval`` sandboxed evaluation plugin.

Covers AC C.5 (compile-time rejection of sandbox escapes) plus the
``_write_``/``_inplacevar_`` guards added for subscript and augmented
assignment (issue #208), and the comprehension-scope fix for ``inputs``.
"""

from __future__ import annotations

import os
import threading
import time
import types
from dataclasses import dataclass

import pytest

pytest.importorskip("RestrictedPython")

import circuitry.plugins.python_eval as python_eval_mod
from circuitry.core.cancellation import get_token
from circuitry.plugins.python_eval import PythonEvalPlugin


def _run(code: str, *, mode: str = "eval", inputs: dict | None = None, timeout_seconds: int = 300):
    plugin = PythonEvalPlugin()
    params: dict = {"code": code, "mode": mode}
    if inputs is not None:
        params["inputs"] = inputs
    return plugin.execute(params=params, timeout_seconds=timeout_seconds)


class TestWriteGuard:
    def test_dict_item_assignment(self):
        result = _run('d = {}\nd["k"] = 1\nresult = d', mode="exec")
        assert result.value == {"k": 1}

    def test_list_item_assignment(self):
        result = _run("xs = [0]\nxs[0] = 5\nresult = xs", mode="exec")
        assert result.value == [5]

    def test_augmented_assignment_name(self):
        result = _run("n = 1\nn += 1\nresult = n", mode="exec")
        assert result.value == 2

    @pytest.mark.parametrize(
        ("code", "expected"),
        [
            ("n = 10\nn -= 3\nresult = n", 7),
            ("n = 3\nn *= 4\nresult = n", 12),
            ("n = 10\nn //= 3\nresult = n", 3),
            ("n = 10\nn %= 3\nresult = n", 1),
            ("n = 2\nn **= 5\nresult = n", 32),
            ("n = [1]\nn += [2]\nresult = n", [1, 2]),
        ],
    )
    def test_augmented_assignment_operators(self, code, expected):
        result = _run(code, mode="exec")
        assert result.value == expected

    def test_write_to_string_rejected(self):
        with pytest.raises(TypeError):
            _run("s[0] = 'x'", mode="exec", inputs={"s": "hello"})

    def test_write_to_frozen_dataclass_rejected(self):
        @dataclass(frozen=True)
        class Point:
            x: int

        with pytest.raises(TypeError):
            _run("p.x = 5\nresult = p", mode="exec", inputs={"p": Point(1)})

    def test_write_to_plain_object_attribute_rejected(self):
        # Unlike a `str`, this is a genuinely mutable object — asserting
        # on the wrapper's own error text (not just "some TypeError")
        # tells apart the guard actually running from a do-nothing guard
        # that would let Python's normal attribute assignment through.
        ns = types.SimpleNamespace()
        with pytest.raises(TypeError, match="attribute-less object"):
            _run("ns.x = 1\nresult = ns", mode="exec", inputs={"ns": ns})

    def test_write_to_plain_object_subscript_rejected(self):
        ns = types.SimpleNamespace()
        with pytest.raises(TypeError, match="item or slice assignment"):
            _run("ns[0] = 1\nresult = ns", mode="exec", inputs={"ns": ns})

    def test_augmented_assignment_does_not_bypass_write_guard(self):
        # `a += 99` must not fall back to `a.__iadd__(99)`: that would
        # mutate `a` in place through a dunder RestrictedPython's
        # attribute guard would otherwise keep out of reach, bypassing
        # `_write_` entirely (issue #208 follow-up).
        class Accumulator:
            def __init__(self) -> None:
                self.total = 0

            def __iadd__(self, other):
                self.total += other
                return self

        acc = Accumulator()
        with pytest.raises(TypeError):
            _run("a += 99", mode="exec", inputs={"a": acc})
        # Not `assert acc.total == 0`: `a` runs in the forked child's copy
        # of memory, so the parent's `acc` is untouched regardless of what
        # happens in the child -- that would pass even with no guard at
        # all. The `pytest.raises(TypeError)` above is what actually
        # proves the bypass is blocked.

    def test_subscript_augmented_assignment_rejected_at_compile_time(self):
        # RestrictedPython forbids augmented assignment of subscripts
        # outright (not routed through _inplacevar_ at all).
        with pytest.raises(PermissionError):
            _run("xs = [1]\nxs[0] += 1\nresult = xs", mode="exec")


class TestComprehensionScope:
    def test_nested_comprehension_sees_inputs(self):
        code = "result = [x for y in range(int(h)) for x in range(int(w))]"
        result = _run(code, mode="exec", inputs={"w": 2, "h": 2})
        assert result.value == [0, 1, 0, 1]

    def test_simple_comprehension_sees_inputs(self):
        result = _run(
            'result = [c for c in palette.split(",")]',
            mode="exec",
            inputs={"palette": "a,b,c"},
        )
        assert result.value == ["a", "b", "c"]


class TestSandboxRejections:
    """AC C.5 — unchanged: sandbox escapes are rejected at compile time."""

    def test_import_rejected(self):
        # `import` syntax itself compiles; it's rejected because
        # `__import__` isn't exposed in the sandboxed builtins.
        with pytest.raises(ImportError):
            _run("import os", mode="exec")

    def test_dunder_import_rejected(self):
        with pytest.raises(PermissionError):
            _run("__import__('os')")

    def test_dunder_attribute_access_rejected(self):
        with pytest.raises(PermissionError):
            _run("x.__class__", inputs={"x": 1})


class TestTimeout:
    def test_infinite_loop_is_killed_on_overrun(self):
        start = time.monotonic()
        with pytest.raises(RuntimeError, match="exceeded timeout of 1s"):
            _run("while True:\n    pass", mode="exec", timeout_seconds=1)
        assert time.monotonic() - start < 30

    def test_sleep_past_budget_is_killed(self):
        # The sandbox blocks `import`, so pass the sleep call in as an
        # input instead — this isn't CPU-bound, so only the wall-clock
        # join+terminate (not RLIMIT_CPU) can catch it.
        start = time.monotonic()
        with pytest.raises(RuntimeError, match="exceeded timeout of 1s"):
            _run(
                "sleep_fn(90)",
                mode="exec",
                inputs={"sleep_fn": time.sleep},
                timeout_seconds=1,
            )
        assert time.monotonic() - start < 30

    def test_fast_code_within_budget_still_succeeds(self):
        result = _run("1 + 1", timeout_seconds=1)
        assert result.value == 2

    def test_child_exit_without_result_raises_instead_of_hanging(self):
        # A child that dies without ever sending a result (crash, killed,
        # or `os._exit`) must not hang the parent's read forever: the
        # parent closes its own copy of the pipe's write end right after
        # start(), so EOF is reachable once the child's copy closes too.
        start = time.monotonic()
        with pytest.raises(RuntimeError, match="exited unexpectedly"):
            _run(
                "die(1)",
                mode="exec",
                inputs={"die": os._exit},
                timeout_seconds=90,
            )
        assert time.monotonic() - start < 30

    def test_result_larger_than_pipe_buffer_does_not_deadlock(self):
        # Regression: reading only after join() let a child's write block
        # on a full OS pipe buffer (tens of KiB) for the whole budget,
        # turning a real result into a false timeout.
        start = time.monotonic()
        result = _run("'x' * 2_000_000", timeout_seconds=90)
        assert result.value == "x" * 2_000_000
        assert time.monotonic() - start < 30


class TestCancellation:
    def test_a_second_signal_kills_a_child_that_has_just_started(self, monkeypatch):
        # #1083: it was in no list between its start and the wait for it.
        this_process, real_exit = os.getpid(), os._exit
        children, alive_at_the_end = [], []

        class SecondSignalAsItStarts(python_eval_mod._FORK_CONTEXT.Process):
            def start(self):
                super().start()
                children.append(self)
                get_token().end_process(130)

        class Ended(BaseException):
            """In place of the end of this process."""

        def fake_exit(code):
            if os.getpid() != this_process:
                real_exit(code)
            children[0].join(5)
            alive_at_the_end.append(children[0].is_alive())
            raise Ended

        monkeypatch.setattr(
            python_eval_mod._FORK_CONTEXT, "Process", SecondSignalAsItStarts
        )
        monkeypatch.setattr(os, "_exit", fake_exit)
        try:
            with pytest.raises(Ended):
                _run("sleep_fn(60)", inputs={"sleep_fn": time.sleep}, timeout_seconds=60)
        finally:
            get_token().reset()
        assert alive_at_the_end == [False]

    def test_long_running_eval_stops_promptly_when_cancelled(self):
        # #357 follow-up: the sandboxed child is a multiprocessing.Process
        # the cancellation token didn't track, so a cancelled run used to
        # wait out its whole budget instead of stopping at once.
        from circuitry.core.cancellation import get_token

        token = get_token()
        token.reset()
        errors: list[BaseException] = []

        def worker() -> None:
            try:
                _run(
                    "sleep_fn(90)",
                    mode="exec",
                    inputs={"sleep_fn": time.sleep},
                    timeout_seconds=90,
                )
            except BaseException as exc:
                errors.append(exc)

        thread = threading.Thread(target=worker)
        start = time.monotonic()
        try:
            thread.start()
            # Generous: just needs the child to have forked and reached its
            # own sleep call before cancellation is requested.
            time.sleep(0.5)
            token.request()
            thread.join(timeout=30)
        finally:
            token.reset()

        assert not thread.is_alive()
        assert time.monotonic() - start < 30
        assert errors, "cancellation should have ended the sandboxed child, not timed out"


class TestAnInterruptIsLeftToTheRun:
    @pytest.mark.parametrize("is_armed", [True, False])
    def test_a_forked_child_ignores_it_while_the_run_listens_to_signals(self, monkeypatch, is_armed):
        """The child is in front of the terminal with the run, so it gets the
        Ctrl-C that is for an editor there, too (#1052). One that stops the run
        makes the run kill the child."""
        import signal

        from circuitry.plugins import python_eval as pe

        if pe._FORK_CONTEXT is None:
            pytest.skip("no fork start method on this platform")

        def _fake_inner(code, mode, inputs, cpu_seconds, result_conn):
            del code, mode, inputs, cpu_seconds
            does = signal.getsignal(signal.SIGINT)
            pe._put_result(result_conn, "ok", (does is signal.SIG_IGN, does is signal.SIG_DFL))

        monkeypatch.setattr(pe, "_run_sandboxed_inner", _fake_inner)
        token = get_token()
        if is_armed:
            token.arm()
        try:
            assert _run("1").value == (is_armed, not is_armed)
        finally:
            token.disarm()


class TestSignalResetSkipsAlreadyIgnored:
    def test_forked_child_leaves_an_inherited_sig_ign_ignored(self, monkeypatch):
        """Issue #357: under `nohup`, `cof`'s own SIGHUP is
        `SIG_IGN` on entry, and the sandboxed child shares its process
        group, so a hangup reaches the child too -- the child must leave
        an already-ignored signal ignored rather than resetting it to
        `SIG_DFL`, or the same hangup `nohup` is meant to survive kills
        this step instead of letting the run carry on."""
        import signal

        from circuitry.plugins import python_eval as pe

        if pe._FORK_CONTEXT is None:
            pytest.skip("no fork start method on this platform")

        def _fake_inner(code, mode, inputs, cpu_seconds, result_conn):
            del code, mode, inputs, cpu_seconds
            pe._put_result(
                result_conn,
                "ok",
                signal.getsignal(signal.SIGHUP) is signal.SIG_IGN,
            )

        monkeypatch.setattr(pe, "_run_sandboxed_inner", _fake_inner)

        read_conn, write_conn = pe._FORK_CONTEXT.Pipe(duplex=False)
        previous = signal.signal(signal.SIGHUP, signal.SIG_IGN)
        try:
            proc = pe._FORK_CONTEXT.Process(
                target=pe._run_sandboxed,
                args=("", "eval", {}, 5, write_conn),
                daemon=True,
            )
            proc.start()
        finally:
            signal.signal(signal.SIGHUP, previous)
        write_conn.close()
        try:
            assert read_conn.poll(5)
            status, payload = read_conn.recv()
        finally:
            read_conn.close()
            proc.join(2)

        assert status == "ok"
        assert payload is True
