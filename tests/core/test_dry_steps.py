"""``core.dry_steps``: what a dry run left in a saved state is still to do (#1272). That a
whole run goes on right is in ``tests/conformance/test_saved_state_is_kept_parity.py``."""

from __future__ import annotations

import copy
from typing import Any

import pytest

from circuitry.core.dry_steps import forget_dry_run

BEFORE, BEGAN, AFTER = (f"2026-12-31T10:00:0{n}+00:00" for n in (0, 1, 2))
DRY_RUN = {"dry_run": True, "started_at": BEGAN}


def _step(ended: str | None = BEFORE, **meta: Any) -> dict[str, Any]:
    return {"value": "x", "meta": {"created_at": BEFORE, "completed_at": ended, "error": None, **meta}}


def _forget(prime: dict[str, Any], last_run: Any = None, *, takes_back: bool = True) -> dict[str, Any]:
    prime = copy.deepcopy(prime)
    forget_dry_run(prime, last_run, takes_back=takes_back)
    return prime


BEGUN = {"value": None, "meta": {"created_at": BEFORE, "completed_at": None, "error": None}}


def test_a_marked_step_is_open_again_and_so_is_what_is_around_it() -> None:
    group = {**_step(flow="chain", dry_run=False), "real": _step(), "dry": _step(dry_run=True)}
    prime = _forget({**_step(flow="chain", dry_run=False), "g": group, "other": _step(dry_run=False)})
    assert prime["g"]["dry"] == BEGUN
    assert prime["g"]["real"] == _step()
    assert prime["other"] == _step(dry_run=False)
    for node in (prime, prime["g"]):
        assert (node["value"], node["meta"]["completed_at"]) == (None, None)


def test_what_ended_since_a_dry_run_began_is_of_that_run() -> None:
    """A loop that made no pass, because nobody was asked, has nothing else to show it."""
    loop = {"value": {"iterations": 0}, "meta": {**_step(AFTER)["meta"], "completed_passes": []}}
    unnamed = {"0": {"type": "loop", "steps": ["y"], "completed_at": AFTER, "error": None}}
    prime = {**_step(AFTER, unnamed=unnamed), "l": loop, "a": _step()}
    forgotten = _forget(prime, DRY_RUN)
    assert forgotten["l"] == BEGUN
    assert forgotten["a"] == _step()
    assert forgotten["meta"]["unnamed"]["0"]["completed_at"] is None
    # After a real run, these times say nothing.
    assert _forget(prime, {**DRY_RUN, "dry_run": False}) == prime


@pytest.mark.parametrize("mark", ["disabled", "edited"])
def test_a_step_that_runs_in_no_run_stays_as_it_is(mark: str) -> None:
    prime = {**_step(AFTER), "a": _step(AFTER, **{mark: True})}
    assert _forget(prime, DRY_RUN)["a"] == prime["a"]


def test_only_the_passes_of_the_real_run_have_finished() -> None:
    passes = {"iter_0": {"a": _step()}, "iter_1": {"a": _step(), "b": _step(dry_run=True)}}
    lists = {"completed_passes": [0, 1], "finished_passes": [0, 1]}
    loop = {**_step(**lists), **passes, "last": {"$ref": "iter_1"}, "collected": {"value": [1, 2]}}
    loop = _forget({**_step(), "l": loop})["l"]
    assert (loop["meta"]["completed_passes"], loop["meta"]["finished_passes"]) == ([0], [0])
    assert loop["iter_1"] == {"a": _step(), "b": BEGUN}
    assert "last" not in loop and "collected" not in loop


def test_a_node_that_two_steps_write_is_that_of_the_real_one_again() -> None:
    first = {"by": "0.then.0", "n": 1, "to": 3, "node": _step()}
    writes = {"a": {"by": "2.then.0", "n": 3, "before": [first]}}
    records = {
        key: {"type": "if", "steps": ["a"], "branch": "then", "completed_at": BEFORE, "error": None}
        for key in ("0", "2")
    }
    prime = {**_step(writes=writes, unnamed=records), "a": _step(dry_run=True)}

    resumed = _forget(prime)
    assert resumed["a"] == _step()
    assert resumed["meta"]["writes"] == {"a": {"by": "0.then.0", "n": 1, "before": []}}
    assert [resumed["meta"]["unnamed"][key]["completed_at"] for key in ("0", "2")] == [BEFORE, None]
    # `--from` that step has to find that it had begun.
    begun = _forget(prime, takes_back=False)
    assert (begun["a"], begun["meta"]["writes"]) == (BEGUN, writes)


@pytest.mark.parametrize(
    "prime",
    [
        None,
        [],
        {"value": 1},
        {"meta": 3, "a": 4},
        {"meta": {"unnamed": {"0": 5, "1": {"steps": [6, None]}, "2": {"steps": None}}}, "a": {"meta": None}},
        {"meta": {"iterations": [7], "completed_passes": "8", "dry_run": True}, "a": _step(dry_run=True)},
    ],
)
def test_a_state_that_no_run_wrote_is_no_error(prime: Any) -> None:
    for last_run in (None, 1, {"dry_run": True}, {"dry_run": True, "started_at": 2}, DRY_RUN):
        forget_dry_run(copy.deepcopy(prime), last_run, takes_back=True)
