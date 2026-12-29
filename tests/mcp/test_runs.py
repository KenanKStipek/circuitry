from __future__ import annotations

import textwrap
import time
from dataclasses import replace
from pathlib import Path
from typing import Any

import pytest

import circuitry.mcp.runs as runs_module
from circuitry.cli.runtime_shim import RunRequest
from circuitry.mcp.runs import RunManager, RunStatus

# Test orchestrations explicitly pin `model: claude-sonnet-4`, a name that the
# host takes and that shows up in the pending prompts.


def _write_yml(tmp_path: Path, name: str, body: str) -> Path:
    p = tmp_path / name
    p.write_text(textwrap.dedent(body), encoding="utf-8")
    return p


@pytest.fixture
def mgr() -> RunManager:
    m = RunManager(
        quiesce_max_wait_seconds=2.0,
        cancel_join_timeout=2.0,
        worker_poll_interval=0.05,
    )
    yield m
    # Cancel any runs still alive: their daemon worker thread is fine, but a
    # tree-flow orchestration leaves non-daemon ThreadPoolExecutor workers
    # blocked on response queues, which would hang interpreter shutdown.
    for run_id in list(m._runs):
        run = m._runs[run_id]
        if not run.status.is_terminal:
            try:
                m.cancel_run(run_id)
            except KeyError:
                pass


def _wait_until(predicate, timeout: float = 2.0, interval: float = 0.01) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(interval)
    return predicate()


def _single_pending_id(run, exclude: frozenset[str] = frozenset()) -> str:
    # After a submit, pending_prompts can be stably {answered_id} for a beat
    # before the worker pops it (runs.py's finally-block race, same family
    # as issue #191) — exclude lets callers wait past their own prior id.
    def _ready() -> bool:
        return (
            len(run.pending_prompts) == 1
            and next(iter(run.pending_prompts)) not in exclude
        )

    assert _wait_until(_ready), list(run.pending_prompts)
    return next(iter(run.pending_prompts))


# ---------------------------------------------------------------------------
# 1. Simple chain pause then completion
# ---------------------------------------------------------------------------


def test_simple_chain_pauses_then_completes(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "hello.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: greet
            template: "Say hi"
    """)
    run = mgr.start_run(orchestration_path=p)

    assert _wait_until(lambda: run.status == RunStatus.PAUSED)
    pid = _single_pending_id(run)
    assert run.pending_prompts[pid].prompt == "Say hi"

    mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="the answer")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["greet"]["value"] == "the answer"


def test_submit_response_never_returns_with_the_answered_prompt_still_pending(
    mgr: RunManager, tmp_path: Path
) -> None:
    """An artificial scheduling delay between the worker thread retrieving
    the response off its queue and actually popping the prompt from
    `pending_prompts` must not let `submit_response` return while that same
    prompt id is still listed as pending (#237) — the exact client-visible
    staleness the issue describes: "a client re-reading state sees an old
    prompt as current". The delay happens *before* the worker touches
    `run._lock` (exactly where a real scheduling delay would land), not
    while holding it — holding the lock during the delay would merely
    block the reader rather than let it observe a stale pre-pop snapshot.
    """
    import queue
    import time

    p = _write_yml(tmp_path, "hello.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: greet
            template: "Say hi"
    """)
    run = mgr.start_run(orchestration_path=p)
    assert _wait_until(lambda: run.status == RunStatus.PAUSED)
    pid = _single_pending_id(run)

    class _SlowQueue(queue.Queue):
        """Delays *after* the item is retrieved, before the worker thread
        reaches the `with run._lock:` pop — simulating the worker thread
        not yet being scheduled, not lock contention."""

        def get(self, *args, **kwargs):  # type: ignore[no-untyped-def]
            item = super().get(*args, **kwargs)
            time.sleep(0.3)
            return item

    slow_queue: _SlowQueue = _SlowQueue(maxsize=1)
    run.pending_prompts[pid].response_queue = slow_queue

    mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="the answer")

    assert pid not in run.pending_prompts


# ---------------------------------------------------------------------------
# 2. Three-prompt chain with substitution between effects
# ---------------------------------------------------------------------------


def test_three_prompt_chain(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "chain.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: a
            template: "first"
          - type: prompt
            name: b
            template: "saw a={{prime.a.value}}"
          - type: prompt
            name: c
            template: "saw b={{prime.b.value}}"
    """)
    run = mgr.start_run(orchestration_path=p)

    pid_a = _single_pending_id(run)
    assert run.pending_prompts[pid_a].prompt == "first"
    mgr.submit_response(run_id=run.run_id, prompt_id=pid_a, response_text="A-out")

    assert _wait_until(lambda: run.status == RunStatus.PAUSED)
    pid_b = _single_pending_id(run, exclude=frozenset({pid_a}))
    assert run.pending_prompts[pid_b].prompt == "saw a=A-out"
    mgr.submit_response(run_id=run.run_id, prompt_id=pid_b, response_text="B-out")

    pid_c = _single_pending_id(run, exclude=frozenset({pid_b}))
    assert run.pending_prompts[pid_c].prompt == "saw b=B-out"
    mgr.submit_response(run_id=run.run_id, prompt_id=pid_c, response_text="C-out")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["c"]["value"] == "C-out"


# ---------------------------------------------------------------------------
# 3. Sequential loop
# ---------------------------------------------------------------------------


def test_sequential_loop(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "seq_loop.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            name: greet_each
            each:
              in: input.names
              as: who
            body:
              - type: prompt
                name: greet
                template: "Greet {{who}}"
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"names": ["Ada", "Bob", "Cyd"]},
    )

    responses = []
    prev_pid: str | None = None
    for i in range(3):
        assert _wait_until(lambda: run.status == RunStatus.PAUSED), f"iter {i}: {run.status}"
        exclude = frozenset({prev_pid}) if prev_pid is not None else frozenset()
        pid = _single_pending_id(run, exclude=exclude)
        text = f"hi-{i}"
        responses.append(text)
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=text)
        prev_pid = pid

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    loop_state = run.state["prime"]["greet_each"]
    for i, text in enumerate(responses):
        assert loop_state[f"iter_{i}"]["greet"]["value"] == text


# ---------------------------------------------------------------------------
# 4. Tree-flow with two parallel branches via parallel loop
# ---------------------------------------------------------------------------


def test_tree_flow_two_branches(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "tree2.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            name: parallel
            flow: tree
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: ask
                template: "Q: {{it}}"
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["alpha", "beta"]},
    )

    assert _wait_until(lambda: run.status == RunStatus.PAUSED and len(run.pending_prompts) == 2)
    pids = list(run.pending_prompts)
    prompts = {pp.prompt for pp in run.pending_prompts.values()}
    assert prompts == {"Q: alpha", "Q: beta"}
    assert len(set(pids)) == 2

    # Submit in arbitrary order — order must not matter.
    for pid in reversed(pids):
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=f"R-{pid[:4]}")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    iter0 = run.state["prime"]["parallel"]["iter_0"]["ask"]["value"]
    iter1 = run.state["prime"]["parallel"]["iter_1"]["ask"]["value"]
    assert {iter0, iter1} == {f"R-{pids[0][:4]}", f"R-{pids[1][:4]}"}


def test_get_state_shows_a_tree_flow_branch_still_running(
    mgr: RunManager, tmp_path: Path
) -> None:
    """`RunManager.get_state` goes through the same `state_observer` path as
    `--live-state`'s mirror (#634) -- a tree-flow branch still pending its
    prompt response shows up there too, not only once it completes.
    """
    p = _write_yml(tmp_path, "tree2-running.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            name: parallel
            flow: tree
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: ask
                template: "Q: {{it}}"
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["alpha", "beta"]},
    )

    assert _wait_until(
        lambda: run.status == RunStatus.PAUSED and len(run.pending_prompts) == 2
    )

    snapshot = mgr.get_state(run.run_id)
    parallel = snapshot["prime"]["parallel"]
    for key in ("iter_0", "iter_1"):
        meta = parallel[key]["ask"]["meta"]
        assert meta["created_at"] is not None
        assert meta["completed_at"] is None

    for pid in list(run.pending_prompts):
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="ok")
    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)


# ---------------------------------------------------------------------------
# 5. Parallel loop with 4 iterations
# ---------------------------------------------------------------------------


def test_parallel_loop_iterations(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "parloop4.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            name: par
            flow: tree
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: ans
                template: "for {{it}}"
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["w", "x", "y", "z"]},
    )

    assert _wait_until(lambda: len(run.pending_prompts) == 4, timeout=2.0)
    pids = list(run.pending_prompts)
    for pid in pids:
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=f"resp-{pid[:4]}")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    for i in range(4):
        v = run.state["prime"]["par"][f"iter_{i}"]["ans"]["value"]
        assert v.startswith("resp-")


# ---------------------------------------------------------------------------
# 6. Nested parallel: chain → tree → chain
# ---------------------------------------------------------------------------


def test_nested_parallel_tree_in_chain(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "nested.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: pre
            template: "pre"
          - type: loop
            name: middle
            flow: tree
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: branch
                template: "{{it}}"
          - type: prompt
            name: post
            template: "post"
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["a", "b", "c"]},
    )

    # Stage 1: single pre prompt
    pid = _single_pending_id(run)
    mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="pre-out")

    # Stage 2: 3 parallel branches
    assert _wait_until(lambda: len(run.pending_prompts) == 3, timeout=2.0)
    branch_pids = list(run.pending_prompts)
    for bp in branch_pids:
        mgr.submit_response(run_id=run.run_id, prompt_id=bp, response_text=f"b-{bp[:4]}")

    # Stage 3: single post prompt
    assert _wait_until(lambda: run.status == RunStatus.PAUSED and len(run.pending_prompts) == 1, timeout=2.0)
    post_pid = _single_pending_id(run, exclude=frozenset(branch_pids))
    assert run.pending_prompts[post_pid].prompt == "post"
    mgr.submit_response(run_id=run.run_id, prompt_id=post_pid, response_text="post-out")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["pre"]["value"] == "pre-out"
    assert run.state["prime"]["post"]["value"] == "post-out"
    for i in range(3):
        assert run.state["prime"]["middle"][f"iter_{i}"]["branch"]["value"].startswith("b-")


def test_submit_response_returns_with_next_prompt_already_pending(
    mgr: RunManager, tmp_path: Path
) -> None:
    """A three-prompt chain where each `submit_response` call's own return
    already carries the next prompt — asserted without any `_wait_until`
    polling, which would defeat the point. `submit_response` used to wake as
    soon as the answered prompt was popped, before the worker thread (an
    artificial delay simulates it not yet being scheduled) registered the
    next one, so a caller reading `run.pending_prompts` straight off the
    return would see it empty (#237)."""
    import time
    from unittest.mock import patch

    p = _write_yml(tmp_path, "chain3.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: a
            template: "first"
          - type: prompt
            name: b
            template: "second"
          - type: prompt
            name: c
            template: "third"
    """)

    real_handler_for = mgr._handler_for

    def _delayed_handler_for(run, host_req):  # type: ignore[no-untyped-def]
        time.sleep(0.3)
        return real_handler_for(run, host_req)

    with patch.object(mgr, "_handler_for", side_effect=_delayed_handler_for):
        run = mgr.start_run(orchestration_path=p)
        assert len(run.pending_prompts) == 1
        pid_a = next(iter(run.pending_prompts))
        assert run.pending_prompts[pid_a].prompt == "first"

        mgr.submit_response(run_id=run.run_id, prompt_id=pid_a, response_text="A")
        # Asserted immediately: submit_response's own wait must already have
        # blocked for the real next-prompt signal.
        assert len(run.pending_prompts) == 1, list(run.pending_prompts)
        pid_b = next(iter(run.pending_prompts))
        assert run.pending_prompts[pid_b].prompt == "second"

        mgr.submit_response(run_id=run.run_id, prompt_id=pid_b, response_text="B")
        assert len(run.pending_prompts) == 1, list(run.pending_prompts)
        pid_c = next(iter(run.pending_prompts))
        assert run.pending_prompts[pid_c].prompt == "third"

        mgr.submit_response(run_id=run.run_id, prompt_id=pid_c, response_text="C")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["c"]["value"] == "C"


def test_nested_tree_inside_a_use_child_reports_the_full_branch_count(
    mgr: RunManager, tmp_path: Path
) -> None:
    """A `flow: tree` dynamic nested inside a `use:` child, itself one
    branch of an outer `flow: tree` dynamic, must contribute its own branch
    count to what `start_run` waits for — not just the outer dispatch's,
    overwritten and lost (#237 part 3). Expects 1 (the outer's other, plain
    branch) + 2 (the nested tree's own branches) = 3 pending prompts."""
    p = _write_yml(tmp_path, "nested_use_tree.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: dynamic
            name: outer
            flow: tree
            effects:
              - type: prompt
                name: solo
                template: "solo"
              - type: use
                name: nested
                inline: |
                  effects:
                    - type: dynamic
                      name: inner
                      flow: tree
                      effects:
                        - type: prompt
                          name: x
                          template: "x"
                        - type: prompt
                          name: y
                          template: "y"
    """)
    run = mgr.start_run(orchestration_path=p)

    assert _wait_until(lambda: len(run.pending_prompts) == 3, timeout=2.0), (
        f"saw {len(run.pending_prompts)} of 3 expected branches"
    )
    prompts = {pp.prompt for pp in run.pending_prompts.values()}
    assert prompts == {"solo", "x", "y"}

    for pid in list(run.pending_prompts):
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="ok")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)


def test_max_concurrency_caps_expected_pending_not_total_branches(
    mgr: RunManager, tmp_path: Path
) -> None:
    """A `max_concurrency: 2` tree of 3 effects can never have more than 2
    concurrently pending — the pool itself won't start the 3rd until one of
    the first 2 finishes — so `start_run` must settle at 2, not stall out
    the full safety-net budget waiting for a 3rd that was never coming yet
    (#237 part 3)."""
    p = _write_yml(tmp_path, "capped.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: dynamic
            name: capped
            flow: tree
            max_concurrency: 2
            effects:
              - type: prompt
                name: a
                template: "a"
              - type: prompt
                name: b
                template: "b"
              - type: prompt
                name: c
                template: "c"
    """)
    run = mgr.start_run(orchestration_path=p)

    # Asserted immediately: a 3rd item would only ever show up after one of
    # the first 2 is answered, so this isn't racing a slow scheduler.
    assert len(run.pending_prompts) == 2, list(run.pending_prompts)

    first_pid = next(iter(run.pending_prompts))
    mgr.submit_response(run_id=run.run_id, prompt_id=first_pid, response_text="r1")
    assert _wait_until(lambda: len(run.pending_prompts) == 2, timeout=2.0)

    for pid in list(run.pending_prompts):
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="r")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)


# ---------------------------------------------------------------------------
# 7. Cancel while paused (parallel branches)
# ---------------------------------------------------------------------------


def test_cancel_while_paused(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "cancel.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            name: par
            flow: tree
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: ask
                template: "{{it}}"
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["a", "b"]},
    )
    assert _wait_until(lambda: len(run.pending_prompts) == 2, timeout=2.0)

    pids_before_cancel = list(run.pending_prompts)
    mgr.cancel_run(run.run_id)

    assert run.status == RunStatus.CANCELLED
    assert run.pending_prompts == {}
    assert run.thread is None or not run.thread.is_alive()

    # Subsequent submit_response is a structured error
    with pytest.raises(KeyError):
        mgr.submit_response(
            run_id=run.run_id,
            prompt_id=pids_before_cancel[0],
            response_text="late",
        )


# ---------------------------------------------------------------------------
# 8. Runtime error propagates to FAILED
# ---------------------------------------------------------------------------


def test_runtime_error_propagates_to_failed(mgr: RunManager, tmp_path: Path) -> None:
    # Unknown effect type fails at compile time inside the worker thread.
    p = _write_yml(tmp_path, "boom.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: this_effect_type_does_not_exist
            name: oops
    """)
    run = mgr.start_run(orchestration_path=p)

    assert _wait_until(lambda: run.status.is_terminal, timeout=3.0)
    assert run.status == RunStatus.FAILED
    assert run.error
    assert run.pending_prompts == {}


# ---------------------------------------------------------------------------
# 9. Concurrent runs are isolated
# ---------------------------------------------------------------------------


def test_concurrent_runs_isolated(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "iso.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: x
            template: "for {{input.tag}}"
    """)
    run_a = mgr.start_run(orchestration_path=p, initial_state={"tag": "A"})
    run_b = mgr.start_run(orchestration_path=p, initial_state={"tag": "B"})

    assert _wait_until(lambda: run_a.status == RunStatus.PAUSED)
    assert _wait_until(lambda: run_b.status == RunStatus.PAUSED)
    assert run_a.run_id != run_b.run_id

    pid_a = _single_pending_id(run_a)
    mgr.submit_response(run_id=run_a.run_id, prompt_id=pid_a, response_text="answer-A")

    assert _wait_until(lambda: run_a.status == RunStatus.COMPLETED)
    # Run B still paused, unaffected
    assert run_b.status == RunStatus.PAUSED
    assert len(run_b.pending_prompts) == 1

    pid_b = _single_pending_id(run_b)
    mgr.submit_response(run_id=run_b.run_id, prompt_id=pid_b, response_text="answer-B")
    assert _wait_until(lambda: run_b.status == RunStatus.COMPLETED)

    assert run_a.state["prime"]["x"]["value"] == "answer-A"
    assert run_b.state["prime"]["x"]["value"] == "answer-B"


# ---------------------------------------------------------------------------
# 10. get_state during pause returns a snapshot, doesn't disturb the run
# ---------------------------------------------------------------------------


def test_get_state_during_pause(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "snap.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: a
            template: "first"
          - type: prompt
            name: b
            template: "second"
    """)
    run = mgr.start_run(orchestration_path=p)
    pid_a = _single_pending_id(run)
    mgr.submit_response(run_id=run.run_id, prompt_id=pid_a, response_text="A-out")

    # _wait_for_quiesce isn't a guarantee the worker has already reached the
    # next prompt (a stable-but-empty pending_prompts set right after the
    # thread pops 'a' looks the same as settled) — poll rather than assert.
    assert _wait_until(lambda: run.status == RunStatus.PAUSED)
    pid_b = _single_pending_id(run, exclude=frozenset({pid_a}))
    assert pid_b != pid_a
    assert run.pending_prompts[pid_b].prompt == "second"

    snapshot = mgr.get_state(run.run_id)
    # State already contains 'a', not yet 'b'.
    assert snapshot["prime"]["a"]["value"] == "A-out"
    assert snapshot.get("prime", {}).get("b", {}).get("value") is None

    # Mutating the snapshot must not affect the live state.
    snapshot["prime"]["a"]["value"] = "MUTATED"
    mgr.submit_response(run_id=run.run_id, prompt_id=pid_b, response_text="B-out")
    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["a"]["value"] == "A-out"
    assert run.state["prime"]["b"]["value"] == "B-out"


# ---------------------------------------------------------------------------
# 11. Quiescence detection waits for slow-spawn parallel branches
# ---------------------------------------------------------------------------


def test_quiescence_returns_after_all_branches_settle(tmp_path: Path) -> None:
    """
    An artificial scheduling delay well beyond any fixed debounce window
    (500ms per branch, three branches) must still leave all three branches
    in `pending_prompts` on the initial `start_run()` return. A time-based
    quiescence window — however large — can always be raced by a long
    enough delay; event-based quiescence (#237) cannot, because it waits
    for the `flow: tree` loop's own `concurrent_dispatch` signal (the real
    branch count, known before any of them run) rather than guessing from
    "no change observed for N seconds". This is exactly the regression the
    old `_wait_for_quiesce` had: on main, this delay reliably makes
    `start_run()` return with 0-2 branches registered, not 3.
    """
    import time
    from unittest.mock import patch

    delay_mgr = RunManager(quiesce_max_wait_seconds=3.0, worker_poll_interval=0.05)
    p = _write_yml(tmp_path, "slow.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            name: par
            flow: tree
            max_concurrency: 3
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: ans
                template: "for {{it}}"
    """)

    real_handler_for = delay_mgr._handler_for

    def _delayed_handler_for(run, host_req):  # type: ignore[no-untyped-def]
        # Every branch's own thread sleeps before registering its prompt —
        # simulating exactly the "worker thread hasn't been scheduled yet"
        # race the issue describes, at a magnitude no fixed window survives.
        time.sleep(0.5)
        return real_handler_for(run, host_req)

    with patch.object(delay_mgr, "_handler_for", side_effect=_delayed_handler_for):
        run = delay_mgr.start_run(
            orchestration_path=p, initial_state={"items": ["a", "b", "c"]},
        )
        # Intentionally asserted immediately (not polled): this test exists
        # to prove start_run's own wait already blocked for the real signal,
        # so polling here would defeat the point.
        assert len(run.pending_prompts) == 3, (
            f"quiescence did not wait for the real signal; saw "
            f"{len(run.pending_prompts)} branches"
        )

    # Cleanup: cancel so daemon threads don't linger
    delay_mgr.cancel_run(run.run_id)


# ---------------------------------------------------------------------------
# 12. Unknown run/prompt IDs raise KeyError (structured at server layer)
# ---------------------------------------------------------------------------


def test_unknown_run_id_raises_keyerror(mgr: RunManager) -> None:
    with pytest.raises(KeyError, match="Unknown run_id"):
        mgr.submit_response(run_id="nope", prompt_id="x", response_text="y")
    with pytest.raises(KeyError, match="Unknown run_id"):
        mgr.get_state("nope")
    with pytest.raises(KeyError, match="Unknown run_id"):
        mgr.cancel_run("nope")


def test_unknown_prompt_id_raises_keyerror(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "one.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: x
            template: "hi"
    """)
    run = mgr.start_run(orchestration_path=p)
    valid_pid = _single_pending_id(run)

    with pytest.raises(KeyError, match="Unknown prompt_id"):
        mgr.submit_response(run_id=run.run_id, prompt_id="bogus", response_text="x")

    # Run still alive; valid pid still works.
    assert run.status == RunStatus.PAUSED
    assert valid_pid in run.pending_prompts
    mgr.submit_response(run_id=run.run_id, prompt_id=valid_pid, response_text="ok")
    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)


# ---------------------------------------------------------------------------
# 13. override_model wires through to the adapter
# ---------------------------------------------------------------------------


def test_override_model_runs_non_claude_orchestration(
    mgr: RunManager, tmp_path: Path
) -> None:
    p = _write_yml(tmp_path, "non_claude.yml", """
        model: gpt-4o
        adapter: host_claude
        effects:
          - type: prompt
            name: ask
            template: "hi"
    """)
    run = mgr.start_run(orchestration_path=p, override_model=True)
    assert _wait_until(lambda: run.status == RunStatus.PAUSED)
    pid = _single_pending_id(run)
    mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="resp")
    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["ask"]["value"] == "resp"


def test_a_run_without_a_model_leaves_it_to_the_host(
    mgr: RunManager, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Nobody chose a model: the host gets none, not Ollama's default, which
    `host_claude` would refuse (#1017)."""
    monkeypatch.delenv("CIRCUITRY_MODEL", raising=False)
    p = _write_yml(tmp_path, "no_model.yml", """
        effects:
          - type: prompt
            name: ask
            template: "hi"
    """)
    run = mgr.start_run(orchestration_path=p)
    pid = _single_pending_id(run)
    assert run.pending_prompts[pid].model == ""
    mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="resp")
    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["ask"]["value"] == "resp"


def _with_config(monkeypatch: pytest.MonkeyPatch, **settings: Any) -> None:
    config = replace(runs_module.resolve_config(), **settings)
    monkeypatch.setattr(runs_module, "resolve_config", lambda: config)


@pytest.mark.parametrize(
    "settings",
    [
        {"default_model": "gemma3:4b", "default_model_is_built_in": False},
        {"runtime": {"adapters": {"host_claude": {"default_model": "gemma3:4b"}}}},
        {
            "runtime": {
                "complexity": {
                    "scoring": {"enabled": True},
                    "routing": {"enabled": True, "bands": [{"model": "gemma3:4b"}]},
                }
            }
        },
    ],
    ids=["default_model", "adapter_default", "routing"],
)
def test_a_model_that_only_the_config_names_is_left_out_in_the_chat(
    mgr: RunManager, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, settings: dict[str, Any]
) -> None:
    """#1111: the config's model is for the other runs, the host is this one's."""
    monkeypatch.delenv("CIRCUITRY_MODEL", raising=False)
    _with_config(monkeypatch, **settings)
    p = _write_yml(tmp_path, "no_model.yml", """
        effects:
          - type: prompt
            name: ask
            template: "hi"
    """)
    run = mgr.start_run(orchestration_path=p)
    pid = _single_pending_id(run)
    assert run.pending_prompts[pid].model == ""
    mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="resp")
    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert run.state["prime"]["ask"]["meta"]["model"] == ""
    assert run.state["runtime"]["effective_settings"]["model"] == ""
    assert run.warnings == []


def test_a_step_that_names_its_model_still_gets_the_message(
    mgr: RunManager, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Even the very name that the config has: here a step chose it (#1111)."""
    _with_config(monkeypatch, default_model="gemma3:4b", default_model_is_built_in=False)
    p = _write_yml(tmp_path, "pinned.yml", """
        effects:
          - type: prompt
            name: ask
            model: gemma3:4b
            template: "hi"
    """)
    run = mgr.start_run(orchestration_path=p)
    assert _wait_until(lambda: run.status.is_terminal)
    assert run.status == RunStatus.FAILED
    assert "gemma3:4b" in (run.error or "")
    assert "override_model=True" in (run.error or "")


def test_a_step_with_its_own_provider_keeps_the_config_model(
    mgr: RunManager, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """That call isn't the host's, so the config's model is meant for it (#1111)."""
    replies = tmp_path / "replies.json"
    replies.write_text('{"prime.ask": [{"text": "scripted"}]}', encoding="utf-8")
    _with_config(
        monkeypatch,
        default_model="gemma3:4b",
        default_model_is_built_in=False,
        runtime={"adapters": {"scripted": {"replies_file": str(replies)}}},
    )
    p = _write_yml(tmp_path, "provider.yml", """
        effects:
          - type: prompt
            name: ask
            provider: scripted
            template: "hi"
    """)
    run = mgr.start_run(orchestration_path=p)
    assert _wait_until(lambda: run.status.is_terminal)
    assert run.status == RunStatus.COMPLETED, run.error
    assert run.state["prime"]["ask"]["meta"]["model"] == "gemma3:4b"


def test_default_strict_rejects_non_claude_pin(mgr: RunManager, tmp_path: Path) -> None:
    p = _write_yml(tmp_path, "rejected.yml", """
        model: gpt-4o
        adapter: host_claude
        effects:
          - type: prompt
            name: ask
            template: "hi"
    """)
    run = mgr.start_run(orchestration_path=p)  # override_model=False default
    assert _wait_until(lambda: run.status.is_terminal, timeout=2.0)
    assert run.status == RunStatus.FAILED
    assert "Claude-family" in (run.error or "")


# ---------------------------------------------------------------------------
# 14. An untrusted project config in cwd surfaces its skip warning (#278)
# ---------------------------------------------------------------------------


def test_untrusted_project_config_warning_reaches_the_run(
    mgr: RunManager, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (tmp_path / "circuitry.config.json").write_text(
        '{"default_model": "project-model"}', encoding="utf-8"
    )
    monkeypatch.chdir(tmp_path)
    p = _write_yml(tmp_path, "hello.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: prompt
            name: greet
            template: "Say hi"
    """)
    run = mgr.start_run(orchestration_path=p)

    pid = _single_pending_id(run)
    mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="the answer")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
    assert any("Skipped project config" in w for w in run.warnings)


# ---------------------------------------------------------------------------
# 15. Bounded retention — no unbounded run/thread growth (#269 item 8)
# ---------------------------------------------------------------------------


def test_start_run_refuses_past_the_concurrent_cap(tmp_path: Path) -> None:
    mgr = RunManager(
        quiesce_max_wait_seconds=2.0,
        cancel_join_timeout=2.0,
        worker_poll_interval=0.05,
        max_concurrent_runs=2,
    )
    try:
        p = _write_yml(tmp_path, "hello.yml", """
            model: claude-sonnet-4
            adapter: host_claude
            effects:
              - type: prompt
                name: greet
                template: "Say hi"
        """)
        run_a = mgr.start_run(orchestration_path=p)
        run_b = mgr.start_run(orchestration_path=p)
        assert _wait_until(lambda: run_a.status == RunStatus.PAUSED)
        assert _wait_until(lambda: run_b.status == RunStatus.PAUSED)

        with pytest.raises(RuntimeError, match="already in flight"):
            mgr.start_run(orchestration_path=p)
    finally:
        for run_id in list(mgr._runs):
            run = mgr._runs[run_id]
            if not run.status.is_terminal:
                try:
                    mgr.cancel_run(run_id)
                except KeyError:
                    pass


def test_retention_cap_evicts_the_oldest_terminal_run_not_a_live_one(
    tmp_path: Path,
) -> None:
    """A completed run older than the cap is dropped; an in-flight run never
    is, regardless of age — RunManager used to keep every run forever."""
    mgr = RunManager(
        quiesce_max_wait_seconds=2.0,
        cancel_join_timeout=2.0,
        worker_poll_interval=0.05,
        max_concurrent_runs=10,
        max_retained_runs=2,
    )
    try:
        p = _write_yml(tmp_path, "hello.yml", """
            model: claude-sonnet-4
            adapter: host_claude
            effects:
              - type: prompt
                name: greet
                template: "Say hi"
        """)

        def _run_to_completion() -> str:
            run = mgr.start_run(orchestration_path=p)
            assert _wait_until(lambda: run.status == RunStatus.PAUSED)
            pid = _single_pending_id(run)
            mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text="ok")
            assert _wait_until(lambda: run.status == RunStatus.COMPLETED)
            return run.run_id

        first_id = _run_to_completion()
        _run_to_completion()
        third_id = _run_to_completion()

        # The cap is 2: starting the third completed run evicts the first.
        assert first_id not in mgr._runs
        assert third_id in mgr._runs
        with pytest.raises(KeyError):
            mgr.get_run(first_id)

        # A still-running (non-terminal) run is never evicted to make room,
        # even once the cap would otherwise be exceeded.
        live_run = mgr.start_run(orchestration_path=p)
        assert _wait_until(lambda: live_run.status == RunStatus.PAUSED)
        for _ in range(3):
            _run_to_completion()
        assert mgr.get_run(live_run.run_id) is live_run
    finally:
        for run_id in list(mgr._runs):
            run = mgr._runs[run_id]
            if not run.status.is_terminal:
                try:
                    mgr.cancel_run(run_id)
                except KeyError:
                    pass


# ---------------------------------------------------------------------------
# 16. Unnamed tree loops settle without a None path (#470, #475)
# ---------------------------------------------------------------------------


def test_two_unnamed_tree_loops_in_a_row_complete_through_run_manager(
    mgr: RunManager, tmp_path: Path
) -> None:
    """An unnamed `flow: tree` `each` loop's `self.defn.name` is `None` —
    its tree-each branch calls `store.fire_branch_settled(None)` after
    every pass. `RunManager` is the only caller that ever sets
    `branch_settled` (`_on_branch_settled` above), so this is the one path
    that reaches `Store.fire_branch_settled` with a `None` name for real.
    Before the `own_path` fallback, `effect_path(None)` raised inside the
    loop's own `finally`, which cancelled the remaining passes and failed
    the whole run (issue #475). Two such loops back to back
    must not confuse `RunManager`'s settle-point accounting either."""
    p = _write_yml(tmp_path, "two_unnamed_trees.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            flow: tree
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: ask1
                template: "Q1: {{it}}"
          - type: loop
            flow: tree
            each:
              in: input.items
              as: it
            body:
              - type: prompt
                name: ask2
                template: "Q2: {{it}}"
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["a", "b"]},
    )

    assert _wait_until(lambda: len(run.pending_prompts) == 2, timeout=2.0)
    first_pids = list(run.pending_prompts)
    for pid in first_pids:
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=f"r1-{pid[:4]}")

    assert _wait_until(
        lambda: len(run.pending_prompts) == 2
        and not run.pending_prompts.keys() & set(first_pids),
        timeout=2.0,
    )
    second_pids = list(run.pending_prompts)
    for pid in second_pids:
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=f"r2-{pid[:4]}")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED), run.status


def test_unnamed_tree_loop_nested_inside_a_named_tree_loop_completes(
    mgr: RunManager, tmp_path: Path
) -> None:
    """A nested case the single-loop test above doesn't cover: the inner
    unnamed loop's `store.fire_concurrent_dispatch(None, ...)`/
    `fire_branch_settled(None)` now run on an isolated branch store of the
    *outer* loop (`Store.parallel_branches`, #475 R5's `own_path`/prefix
    fix), not the root store `test_two_unnamed_tree_loops_in_a_row...`
    exercises — a different call site reaching the same `None`-name
    fallback. `RunManager` ignores the path either way, so this only
    guards against the crash, not the path value itself (covered instead
    by the `loop-nested-tree-dispatch-paths` conformance case)."""
    p = _write_yml(tmp_path, "nested_unnamed_tree.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: loop
            name: outer
            flow: tree
            each:
              in: input.items
              as: x
            body:
              - type: loop
                flow: tree
                each:
                  in: input.sub
                  as: y
                body:
                  - type: prompt
                    name: ask
                    template: "Q: {{x}}-{{y}}"
    """)
    run = mgr.start_run(
        orchestration_path=p,
        initial_state={"items": ["a", "b"], "sub": ["1", "2"]},
    )

    assert _wait_until(lambda: len(run.pending_prompts) == 4, timeout=2.0)
    for pid in list(run.pending_prompts):
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=f"r-{pid[:4]}")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED), run.status


def _recording_run_orchestration(
    monkeypatch: pytest.MonkeyPatch,
) -> tuple[list[str], list[str]]:
    """Patch `runs.run_orchestration` -- the same `RunRequest` `RunManager
    .start_run` builds its `_on_concurrent_dispatch`/`_on_branch_settled`
    closures into -- to also record the path each one actually receives,
    without changing what either closure does. `RunManager` itself never
    looks at the path (both closures above only use the counts), so this
    is the only way to see, from the MCP layer, whether `core/use.py`'s
    namespacing reached it."""
    dispatch_paths: list[str] = []
    settled_paths: list[str] = []
    real_run = runs_module.run_orchestration

    def _recording_run(request: RunRequest) -> Any:
        inner_dispatch = request.concurrent_dispatch_observer
        inner_settled = request.branch_settled_observer

        def _dispatch(path: str, concurrency: int, total: int) -> None:
            dispatch_paths.append(path)
            if inner_dispatch is not None:
                inner_dispatch(path, concurrency, total)

        def _settled(path: str) -> None:
            settled_paths.append(path)
            if inner_settled is not None:
                inner_settled(path)

        patched = replace(
            request,
            concurrent_dispatch_observer=_dispatch,
            branch_settled_observer=_settled,
        )
        return real_run(patched)

    monkeypatch.setattr(runs_module, "run_orchestration", _recording_run)
    return dispatch_paths, settled_paths


def test_use_child_named_tree_loop_dispatch_gets_the_namespaced_path_in_mcp(
    mgr: RunManager, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """#483: a `use` child's own named `flow: tree` loop fires
    `concurrent_dispatch`/`branch_settled` through `core/use.py`'s
    `_namespaced_dispatch_cb`/`_namespaced_branch_settled_cb` wrappers
    rather than the child store's raw, unwrapped callbacks. `RunManager`
    ignores the path value either way (`_on_concurrent_dispatch`/
    `_on_branch_settled` only ever use the counts), so without the
    recording wrapper this test would pass whether or not the path were
    namespaced -- it exists to catch an exception escaping the wrapper and
    wedging the run, and to pin the actual path value at this layer too,
    not just in `tests/core/test_use_dispatch_namespacing.py` and the
    `use-child-tree-dispatch-paths` conformance case."""
    dispatch_paths, settled_paths = _recording_run_orchestration(monkeypatch)
    p = _write_yml(tmp_path, "use_child_tree_loop.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: use
            name: sub
            inline: |
              effects:
                - type: loop
                  name: fan
                  flow: tree
                  max_concurrency: 2
                  each:
                    in: input.items
                    as: item
                  body:
                    - type: prompt
                      name: step
                      template: "ask"
            inputs:
              items: {from: input.items}
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["a", "b"]},
    )

    assert dispatch_paths == ["prime.sub.fan"]

    assert _wait_until(lambda: len(run.pending_prompts) == 2, timeout=2.0)
    for pid in list(run.pending_prompts):
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=f"r-{pid[:4]}")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED), run.status
    assert settled_paths == ["prime.sub.fan", "prime.sub.fan"]


def test_use_child_unnamed_tree_loop_dispatch_gets_the_use_nodes_own_path_in_mcp(
    mgr: RunManager, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """#483: an unnamed `flow: tree` loop that is a `use` child's entire
    body dispatches at the child store's own root -- `_relative_child_path`
    then returns `None`, so `_namespaced_dispatch_cb`/
    `_namespaced_branch_settled_cb` must forward it at `node_path` itself
    (the `use` node's own path) rather than drop it. Before that fix,
    `RunManager._on_concurrent_dispatch` never heard about this dispatch at
    all, so `expected_concurrent` never rose above its sequential default
    of 1 and `start_run` (which blocks on `_wait_for_settle`) returned as
    soon as the first of the loop's two branches registered a prompt --
    the #237 race, reintroduced for this one shape."""
    dispatch_paths, settled_paths = _recording_run_orchestration(monkeypatch)
    p = _write_yml(tmp_path, "use_child_unnamed_tree_loop.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        effects:
          - type: use
            name: sub
            inline: |
              effects:
                - type: loop
                  flow: tree
                  max_concurrency: 2
                  each:
                    in: input.items
                    as: item
                  body:
                    - type: prompt
                      name: step
                      template: "ask"
            inputs:
              items: {from: input.items}
    """)
    run = mgr.start_run(
        orchestration_path=p, initial_state={"items": ["a", "b"]},
    )

    assert dispatch_paths == ["prime.sub"]
    # `start_run` already waited for settle before returning -- both
    # branches' prompts must be pending now, not just the first one.
    assert len(run.pending_prompts) == 2

    for pid in list(run.pending_prompts):
        mgr.submit_response(run_id=run.run_id, prompt_id=pid, response_text=f"r-{pid[:4]}")

    assert _wait_until(lambda: run.status == RunStatus.COMPLETED), run.status
    assert settled_paths == ["prime.sub", "prime.sub"]


def test_the_time_of_a_run_is_over_while_it_waits_for_the_host(
    mgr: RunManager, tmp_path: Path
) -> None:
    p = _write_yml(tmp_path, "hello.yml", """
        model: claude-sonnet-4
        adapter: host_claude
        runtime:
          limits: {time: 1s}
        effects:
          - type: prompt
            name: greet
            template: "Say hi"
    """)
    run = mgr.start_run(orchestration_path=p)
    assert _wait_until(lambda: run.status.is_terminal, timeout=30.0)
    assert run.status == RunStatus.FAILED
    assert "The run reached its limit: 1s of time (the document)." in str(run.error)
