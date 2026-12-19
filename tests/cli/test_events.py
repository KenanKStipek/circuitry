"""Unit tests for :class:`circuitry.cli.events.EventLog` (#419)."""

from __future__ import annotations

import json
import threading
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.events import EventLog
from circuitry.core.report import REPORT_DATA_MAX_BYTES as _REPORT_DATA_MAX_BYTES


def _lines(path: Path) -> list[dict[str, Any]]:
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def test_run_start_is_first_line(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="do-thing.yml", config=None)
    log.close()

    lines = _lines(tmp_path / "events.jsonl")
    assert lines[0]["ev"] == "run_start"
    assert lines[0]["seq"] == 0
    assert lines[0]["v"] == 1
    assert lines[0]["run_id"] == "r1"
    assert lines[0]["orchestration"] == "do-thing.yml"
    assert lines[0]["config"] is None
    assert lines[0]["engine"].startswith("cof ")
    assert isinstance(lines[0]["pid"], int)
    assert list(lines[0].keys()).index("config") == list(lines[0].keys()).index(
        "orchestration"
    ) + 1
    assert lines[0]["ts"].endswith("Z")


def test_run_start_names_the_config_file(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="do-thing.yml", config="config.json")
    log.close()

    assert _lines(tmp_path / "events.jsonl")[0]["config"] == "config.json"


def test_run_start_omits_label_when_absent(tmp_path: Path) -> None:
    """No `label` kwarg at all (the no-label call every existing caller
    makes) carries no `label` key — an unlabelled run's line is unchanged
    by this field existing (#752)."""
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="do-thing.yml", config=None)
    log.close()

    assert "label" not in _lines(tmp_path / "events.jsonl")[0]


def test_run_start_carries_label_right_after_orchestration(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="do-thing.yml", config=None, label="ticket 42")
    log.close()

    line = _lines(tmp_path / "events.jsonl")[0]
    assert line["label"] == "ticket 42"
    keys = list(line.keys())
    assert keys.index("label") == keys.index("orchestration") + 1
    assert keys.index("config") == keys.index("label") + 1


def test_on_start_omits_label_when_node_has_none(tmp_path: Path) -> None:
    """An effect's own `label:` (#861) is absent, or its `meta` has no
    `label` key at all (an unlabelled effect) -- the `start` line carries
    no `label` key, byte-identical to before this field existed."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.step", {"meta": {}})
    log.close()

    assert "label" not in _lines(tmp_path / "events.jsonl")[0]


def test_on_start_carries_label_right_after_path(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.step", {"meta": {"label": "paint the roof"}})
    log.close()

    line = _lines(tmp_path / "events.jsonl")[0]
    assert line["label"] == "paint the roof"
    keys = list(line.keys())
    assert keys.index("label") == keys.index("path") + 1


def test_on_pass_writes_v_seq_ts_ev_path_iteration_label(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_pass("prime.parts", 2, "roof")
    log.close()

    line = _lines(tmp_path / "events.jsonl")[0]
    assert line["v"] == 1
    assert line["ev"] == "pass"
    assert line["path"] == "prime.parts"
    assert line["iteration"] == 2
    assert line["label"] == "roof"
    assert line["ts"].endswith("Z")


def test_dispatch_payload_carries_branches_and_concurrency(tmp_path: Path) -> None:
    """`branches` is the true branch total; `concurrency` is the ceiling
    the pool actually enforces — the two differ whenever `max_concurrency`
    caps a loop or dynamic below its item/effect count (#423)."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_dispatch("prime.each", 2, 3)
    log.close()

    dispatch = _lines(tmp_path / "events.jsonl")[0]
    assert dispatch["ev"] == "dispatch"
    assert dispatch["path"] == "prime.each"
    assert dispatch["branches"] == 3
    assert dispatch["concurrency"] == 2


def test_seq_strictly_increasing_across_event_kinds(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="o.yml", config=None)
    log.on_dispatch("prime.each", 2, 3)
    log.on_start("prime.each.iter_0.t", {})
    log.on_complete("prime.each.iter_0.t", {"meta": {"error": None}})
    log.run_end(ok=True, error=None, signal=None)
    log.close()

    seqs = [line["seq"] for line in _lines(tmp_path / "events.jsonl")]
    assert seqs == sorted(seqs)
    assert seqs == list(range(len(seqs)))


def test_container_start_before_child_start_child_end_before_container_end(
    tmp_path: Path,
) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.d1", {})
    log.on_start("prime.d1.child", {})
    log.on_complete("prime.d1.child", {"meta": {"error": None}})
    log.on_complete("prime.d1", {"meta": {"error": None}})
    log.close()

    events = _lines(tmp_path / "events.jsonl")
    kinds = [(e["ev"], e["path"]) for e in events]
    assert kinds == [
        ("start", "prime.d1"),
        ("start", "prime.d1.child"),
        ("end", "prime.d1.child"),
        ("end", "prime.d1"),
    ]


def test_start_end_pairing_gives_distinct_ids_for_the_same_path(tmp_path: Path) -> None:
    """An unnamed loop's body writes one path per pass -- each pass still
    gets its own instance id, even run sequentially on the same thread."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.body", {})
    log.on_complete("prime.body", {"meta": {"error": None}})
    log.on_start("prime.body", {})
    log.on_complete("prime.body", {"meta": {"error": None}})
    log.close()

    events = _lines(tmp_path / "events.jsonl")
    starts = [e["id"] for e in events if e["ev"] == "start"]
    ends = [e["id"] for e in events if e["ev"] == "end"]
    assert len(set(starts)) == 2
    assert starts == ends


def test_concurrent_tree_branches_pair_ids_per_thread(tmp_path: Path) -> None:
    """Several threads starting/completing the *same* path concurrently
    still pair each start with its own end -- no thread sees another
    thread's id, since start/end for one instance always share a thread."""
    log = EventLog(tmp_path / "events.jsonl")
    errors: list[BaseException] = []

    def branch() -> None:
        try:
            for _ in range(20):
                log.on_start("prime.each.iter_N.t", {})
                log.on_complete("prime.each.iter_N.t", {"meta": {"error": None}})
        except BaseException as exc:
            errors.append(exc)

    threads = [threading.Thread(target=branch) for _ in range(8)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    log.close()

    assert not errors
    events = _lines(tmp_path / "events.jsonl")
    starts = sorted(e["id"] for e in events if e["ev"] == "start")
    ends = sorted(e["id"] for e in events if e["ev"] == "end")
    assert len(starts) == 160
    assert starts == ends == sorted(set(starts))  # every id appears exactly once each way


def test_end_ok_true_when_meta_error_is_none(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.step", {})
    log.on_complete("prime.step", {"value": "x", "meta": {"error": None}})
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["ok"] is True
    assert "error" not in end
    assert end["ms"] >= 0


def test_end_ok_false_carries_truncated_error(tmp_path: Path) -> None:
    long_error = "x" * 600
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.step", {})
    log.on_complete("prime.step", {"value": None, "meta": {"error": long_error}})
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["ok"] is False
    assert end["error"] == "x" * 500
    assert len(end["error"]) == 500


def test_end_carries_token_and_cost_keys_after_ms_and_error_in_order(tmp_path: Path) -> None:
    """#855: tokens_sent, tokens_received, tokens_cached_in, tokens_cache_write,
    cost_usd, in that order, right after ms/error."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.ask", {})
    log.on_complete(
        "prime.ask",
        {
            "value": None,
            "meta": {
                "error": "boom",
                "completed_at": "2024-01-01T00:00:00Z",
                "tokens_sent_total": 13,
                "tokens_received_total": 5,
                "tokens_cached_in_total": 9,
                "tokens_cache_write_total": 3,
                "cost_usd": 0.02,
            },
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    keys = list(end.keys())
    assert keys[keys.index("error") + 1 :] == [
        "tokens_sent",
        "tokens_received",
        "tokens_cached_in",
        "tokens_cache_write",
        "cost_usd",
    ]
    assert end["tokens_sent"] == 13
    assert end["tokens_received"] == 5
    assert end["tokens_cached_in"] == 9
    assert end["tokens_cache_write"] == 3
    assert end["cost_usd"] == 0.02


def test_end_prefers_the_total_field_over_the_plain_one(tmp_path: Path) -> None:
    """#855: a retried/fallen-back-from prompt's own `_total` fields (the
    sum across every attempt) win over the plain, single-attempt field --
    the same precedence the run's own totals use."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.ask", {})
    log.on_complete(
        "prime.ask",
        {
            "meta": {
                "error": None,
                "completed_at": "2024-01-01T00:00:00Z",
                "tokens_sent": 8,
                "tokens_sent_total": 13,
                "tokens_received": 3,
                "tokens_received_total": 5,
            },
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["tokens_sent"] == 13
    assert end["tokens_received"] == 5


def test_end_omits_a_token_key_the_adapter_never_reported(tmp_path: Path) -> None:
    """#855/#786: absent on `meta`, so absent on the `end` line too --
    never a stale/null placeholder for a key nothing ever set."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.ask", {})
    log.on_complete(
        "prime.ask",
        {
            "meta": {
                "error": None,
                "completed_at": "2024-01-01T00:00:00Z",
                "tokens_sent": 4,
                "tokens_received": 6,
            }
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["tokens_sent"] == 4
    assert end["tokens_received"] == 6
    assert "tokens_cached_in" not in end
    assert "tokens_cache_write" not in end
    assert "cost_usd" not in end


def test_end_includes_a_zero_token_count_the_adapter_did_report(tmp_path: Path) -> None:
    """#786's presence rule: present when the adapter reported it, zero
    included -- distinct from absent entirely."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.ask", {})
    log.on_complete(
        "prime.ask",
        {
            "meta": {
                "error": None,
                "completed_at": "2024-01-01T00:00:00Z",
                "tokens_sent": 4,
                "tokens_received": 6,
                "tokens_cached_in": 0,
            }
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["tokens_cached_in"] == 0


def test_end_carries_nothing_for_a_container_effect(tmp_path: Path) -> None:
    """#855: a `use`/`dynamic`/plain `loop`/`if` never sets any of these
    fields on its own `meta`, so its `end` line gains none of them."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.child", {})
    log.on_complete("prime.child", {"meta": {"error": None}})
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    for key in (
        "tokens_sent",
        "tokens_received",
        "tokens_cached_in",
        "tokens_cache_write",
        "cost_usd",
    ):
        assert key not in end


def test_end_includes_a_model_mode_expects_own_tokens(tmp_path: Path) -> None:
    """#866: a tool/use's own `expect: {mode: model}` re-ask's tokens, from
    `meta.expect`, reach this `end` line -- a `use` makes no base call of
    its own, so this line carries them with no other token key to add to."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.fetch", {})
    log.on_complete(
        "prime.fetch",
        {
            "meta": {
                "error": None,
                "completed_at": "2024-01-01T00:00:00Z",
                "expect": {"mode": "model", "tokens_sent": 9, "tokens_received": 1},
            }
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["tokens_sent"] == 9
    assert end["tokens_received"] == 1


def test_end_excludes_a_cel_mode_expects_own_result(tmp_path: Path) -> None:
    """#866: a `tool`'s `expect: {mode: cel}` check never spends anything
    and never sets `tokens_sent`/`tokens_received` on its own `meta.expect`
    at all (unlike `mode: model`, which always inserts both, even as
    `null`) -- this line carries neither key for it."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.gate", {})
    log.on_complete(
        "prime.gate",
        {
            "meta": {
                "error": None,
                "completed_at": "2024-01-01T00:00:00Z",
                "expect": {"mode": "cel", "expr": "value != 2", "result": True},
            }
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert "tokens_sent" not in end
    assert "tokens_received" not in end


def test_end_sums_a_model_mode_expects_tokens_with_the_effects_own_call(
    tmp_path: Path,
) -> None:
    """#866: a `tool`'s own base call and its `expect:` check's re-ask both
    spend tokens -- this line carries their sum."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.fetch", {})
    log.on_complete(
        "prime.fetch",
        {
            "meta": {
                "error": None,
                "completed_at": "2024-01-01T00:00:00Z",
                "tokens_sent": 20,
                "tokens_received": 4,
                "expect": {"mode": "model", "tokens_sent": 9, "tokens_received": 1},
            }
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["tokens_sent"] == 29
    assert end["tokens_received"] == 5


def test_end_sums_a_model_mode_expects_tokens_over_every_retried_attempt(
    tmp_path: Path,
) -> None:
    """#866: an `expect:` check re-asked on a retried attempt spends its own
    tokens too -- this line sums every attempt's own `expect`, not just the
    deciding one's."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.fetch", {})
    log.on_complete(
        "prime.fetch",
        {
            "meta": {
                "error": None,
                "completed_at": "2024-01-01T00:00:00Z",
                "expect": {"mode": "model", "tokens_sent": 9, "tokens_received": 1},
                "attempts": [
                    {
                        "created_at": "2024-01-01T00:00:00Z",
                        "completed_at": "2024-01-01T00:00:00Z",
                        "value": None,
                        "error": "expect failed: ok?",
                        "expect": {
                            "mode": "model",
                            "tokens_sent": 5,
                            "tokens_received": 1,
                        },
                    },
                    {
                        "created_at": "2024-01-01T00:00:00Z",
                        "completed_at": "2024-01-01T00:00:00Z",
                        "value": "ok",
                        "error": None,
                        "expect": {
                            "mode": "model",
                            "tokens_sent": 9,
                            "tokens_received": 1,
                        },
                    },
                ],
            }
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    assert end["tokens_sent"] == 14
    assert end["tokens_received"] == 2


def test_end_omits_token_keys_without_completed_at(tmp_path: Path) -> None:
    """#855: the same presence rule the run's own totals use
    (`_TotalsAccumulator.observe`) -- an effect whose `meta` has token keys
    but no `completed_at` gains none of them on its own `end` line."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.ask", {})
    log.on_complete(
        "prime.ask",
        {
            "meta": {
                "error": None,
                "tokens_sent": 4,
                "tokens_received": 6,
                "cost_usd": 0.01,
            }
        },
    )
    log.close()

    end = next(e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end")
    for key in ("tokens_sent", "tokens_received", "cost_usd"):
        assert key not in end


def test_complete_without_a_matching_start_gets_a_null_id_and_no_crash(
    tmp_path: Path,
) -> None:
    """A completion this instance never saw the start of -- e.g. a
    composed observer upstream raised and the runtime's own `finally:`
    fired `on_complete` again for the same instance (issue #419) -- is
    not an error: it writes `end` with `id: null` and no `ms`, and the
    stream keeps going."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_complete("prime.step", {"meta": {"error": None}})
    log.run_start(run_id="r1", orchestration="o.yml", config=None)  # still writing
    log.close()

    events = _lines(tmp_path / "events.jsonl")
    end = events[0]
    assert end["ev"] == "end"
    assert end["id"] is None
    assert "ms" not in end
    assert end["ok"] is True
    assert events[1]["ev"] == "run_start"


def test_a_double_complete_is_not_an_error(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.step", {})
    log.on_complete("prime.step", {"meta": {"error": None}})
    log.on_complete("prime.step", {"meta": {"error": None}})  # the double-fire
    log.close()

    ends = [e for e in _lines(tmp_path / "events.jsonl") if e["ev"] == "end"]
    assert len(ends) == 2
    assert ends[0]["id"] is not None and "ms" in ends[0]
    assert ends[1]["id"] is None and "ms" not in ends[1]


def test_run_end_ok_omits_error_and_signal(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.run_end(ok=True, error=None, signal=None)
    log.close()

    run_end = _lines(tmp_path / "events.jsonl")[0]
    assert run_end == {
        "v": 1,
        "seq": 0,
        "ts": run_end["ts"],
        "ev": "run_end",
        "ok": True,
    }


def test_run_end_failure_carries_truncated_error_and_signal(tmp_path: Path) -> None:
    long_error = "boom " * 200
    log = EventLog(tmp_path / "events.jsonl")
    log.run_end(ok=False, error=long_error, signal="SIGINT")
    log.close()

    run_end = _lines(tmp_path / "events.jsonl")[0]
    assert run_end["ok"] is False
    assert run_end["error"] == long_error[:500]
    assert run_end["signal"] == "SIGINT"


def test_file_is_created_or_truncated_at_construction(tmp_path: Path) -> None:
    path = tmp_path / "events.jsonl"
    path.write_text("stale leftover line\n", encoding="utf-8")
    log = EventLog(path)
    log.run_start(run_id="r1", orchestration="o.yml", config=None)
    log.close()

    lines = path.read_text(encoding="utf-8").splitlines()
    assert len(lines) == 1
    assert "stale" not in lines[0]


def test_creates_missing_parent_directories(tmp_path: Path) -> None:
    path = tmp_path / "deep" / "nested" / "events.jsonl"
    log = EventLog(path)
    log.run_start(run_id="r1", orchestration="o.yml", config=None)
    assert log.close() is False
    assert path.exists()


def test_unwritable_path_disables_writes_without_raising(tmp_path: Path) -> None:
    blocker = tmp_path / "not-a-dir"
    blocker.write_text("", encoding="utf-8")
    log = EventLog(blocker / "events.jsonl")

    # Every call is a no-op, never an exception -- writing this stream must
    # never fail the run.
    log.run_start(run_id="r1", orchestration="o.yml", config=None)
    log.on_start("prime.step", {})
    log.on_complete("prime.step", {"meta": {"error": None}})
    log.run_end(ok=True, error=None, signal=None)
    assert log.close() is True


def test_a_write_failure_mid_run_disables_further_writes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="o.yml", config=None)

    real_write = log._file.write
    calls = {"n": 0}

    def flaky_write(data: str) -> int:
        calls["n"] += 1
        raise OSError("disk full")

    monkeypatch.setattr(log._file, "write", flaky_write)
    log.on_start("prime.step", {})  # fails to write, disables further writes
    monkeypatch.setattr(log._file, "write", real_write)
    log.on_complete("prime.step", {"meta": {"error": None}})  # still disabled
    assert log.close() is True

    assert calls["n"] == 1
    lines = _lines(tmp_path / "events.jsonl")
    assert len(lines) == 1
    assert lines[0]["ev"] == "run_start"


def test_close_returns_false_when_nothing_ever_failed(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="o.yml", config=None)
    assert log.close() is False


def test_an_unexpected_non_oserror_also_disables_further_writes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Not just an `OSError` writing the file -- any unexpected exception
    anywhere in a method's body must not escape and must not re-fail on
    every subsequent call (issue #419)."""
    log = EventLog(tmp_path / "events.jsonl")
    log.run_start(run_id="r1", orchestration="o.yml", config=None)

    def boom(data: str) -> int:
        raise RuntimeError("not an OSError")

    monkeypatch.setattr(log._file, "write", boom)
    log.on_start("prime.step", {})  # must not raise
    log.on_complete("prime.step", {"meta": {"error": None}})  # already disabled
    assert log.close() is True

    lines = _lines(tmp_path / "events.jsonl")
    assert len(lines) == 1
    assert lines[0]["ev"] == "run_start"


def test_on_report_key_order_and_basic_fields(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_report("prime.summary", "info", "hello", {"x": 1})
    log.close()

    raw = (tmp_path / "events.jsonl").read_text(encoding="utf-8").splitlines()[0]
    assert list(json.loads(raw).keys()) == [
        "v", "seq", "ts", "ev", "path", "level", "message", "data",
    ]
    event = json.loads(raw)
    assert event["ev"] == "report"
    assert event["path"] == "prime.summary"
    assert event["level"] == "info"
    assert event["message"] == "hello"
    assert event["data"] == {"x": 1}


def test_on_report_omits_data_when_none(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_report("prime", "info", "hi", None)
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert "data" not in event
    assert "data_truncated" not in event


def test_on_report_truncates_data_over_16kib(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    big = {"blob": "x" * 20_000}
    log.on_report("prime", "warning", "big", big)
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert "data" not in event
    assert event["data_truncated"] == len(
        json.dumps(big, separators=(",", ":")).encode("utf-8")
    )


def test_on_report_data_at_exactly_16384_bytes_is_not_truncated(tmp_path: Path) -> None:
    """The limit is "exceeds 16 KiB", not "at least" (#605): a payload
    whose compact JSON is exactly ``_REPORT_DATA_MAX_BYTES`` keeps
    ``data``, with no ``data_truncated``."""
    log = EventLog(tmp_path / "events.jsonl")
    blob_len = _REPORT_DATA_MAX_BYTES - len('{"blob":""}')
    payload = {"blob": "x" * blob_len}
    assert len(json.dumps(payload, separators=(",", ":")).encode("utf-8")) == (
        _REPORT_DATA_MAX_BYTES
    )
    log.on_report("prime", "info", "boundary", payload)
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert event["data"] == payload
    assert "data_truncated" not in event


def test_on_report_data_one_byte_over_16384_is_truncated(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    blob_len = _REPORT_DATA_MAX_BYTES - len('{"blob":""}') + 1
    payload = {"blob": "x" * blob_len}
    expected_bytes = len(json.dumps(payload, separators=(",", ":")).encode("utf-8"))
    assert expected_bytes == _REPORT_DATA_MAX_BYTES + 1
    log.on_report("prime", "info", "boundary", payload)
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert "data" not in event
    assert event["data_truncated"] == expected_bytes


def test_on_decision_if_key_order_and_basic_fields(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_decision(
        "prime.gate",
        {
            "kind": "if",
            "mode": "cel",
            "branch": "then",
            "values": {"state.prime.x.value": 1},
        },
    )
    log.close()

    raw = (tmp_path / "events.jsonl").read_text(encoding="utf-8").splitlines()[0]
    assert list(json.loads(raw).keys()) == [
        "v", "seq", "ts", "ev", "path", "kind", "mode", "branch", "values",
    ]
    event = json.loads(raw)
    assert event["ev"] == "decision"
    assert event["path"] == "prime.gate"
    assert event["kind"] == "if"
    assert event["mode"] == "cel"
    assert event["branch"] == "then"
    assert event["values"] == {"state.prime.x.value": 1}


def test_on_decision_while_outcome_and_iteration(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_decision(
        "prime.lp",
        {
            "kind": "while",
            "mode": "cel",
            "continue": False,
            "iteration": 3,
            "values": {},
        },
    )
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert event["continue"] is False
    assert event["iteration"] == 3


def test_on_decision_model_mode_carries_answer(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_decision(
        "prime.gate",
        {"kind": "if", "mode": "model", "branch": "else", "answer": "no"},
    )
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert event["mode"] == "model"
    assert event["answer"] == "no"
    assert "values" not in event


def test_on_decision_carries_unset_paths(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_decision(
        "prime.gate",
        {
            "kind": "if",
            "mode": "cel",
            "branch": "else",
            "values": {},
            "unset": ["state.prime.missing.value"],
        },
    )
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert event["unset"] == ["state.prime.missing.value"]
    keys = list(event.keys())
    assert keys.index("unset") == keys.index("values") + 1


def test_on_decision_truncates_values_over_16kib(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    big = {"state.prime.blob.value": "x" * 20_000}
    log.on_decision(
        "prime.gate", {"kind": "if", "mode": "cel", "branch": "then", "values": big}
    )
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert "values" not in event
    assert event["values_truncated"] == len(
        json.dumps(big, separators=(",", ":")).encode("utf-8")
    )


def test_on_decision_carries_error_last_and_truncated(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_decision(
        "prime.gate",
        {
            "kind": "while",
            "mode": "cel",
            "continue": False,
            "iteration": 0,
            "values": {},
            "error": "x" * 1000,
        },
    )
    log.close()

    event = _lines(tmp_path / "events.jsonl")[0]
    assert list(event.keys())[-1] == "error"
    assert len(event["error"]) == 500


def test_no_torn_lines_under_concurrent_writers(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")

    def writer(n: int) -> None:
        for i in range(50):
            log.on_dispatch(f"prime.w{n}", i, i)

    threads = [threading.Thread(target=writer, args=(n,)) for n in range(6)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    log.close()

    # Every line parses as exactly one complete JSON object -- a torn write
    # would either fail json.loads or merge two objects onto one line.
    text = (tmp_path / "events.jsonl").read_text(encoding="utf-8")
    raw_lines = text.splitlines()
    assert len(raw_lines) == 300
    for line in raw_lines:
        json.loads(line)


def test_on_progress_carries_the_open_starts_id_and_running_figures(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.p", {})
    log.on_progress(
        "prime.p",
        {
            "tokens_received_estimate": 1,
            "chars_received": 6,
            "tokens_sent": None,
            "tokens_sent_estimate": 3,
        },
    )
    log.close()

    start, progress = _lines(tmp_path / "events.jsonl")
    assert progress["ev"] == "progress"
    assert progress["id"] == start["id"]
    assert progress["path"] == "prime.p"
    assert progress["tokens_received_estimate"] == 1
    assert progress["chars_received"] == 6
    assert progress["tokens_sent"] is None
    assert progress["tokens_sent_estimate"] == 3
    assert isinstance(progress["ms"], int)
    assert progress["first_token_ms"] == progress["ms"]


def test_on_progress_with_no_open_start_has_a_null_id_and_ms(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_progress("prime.p", {"tokens_received_estimate": 1, "chars_received": 6})
    log.close()

    progress = _lines(tmp_path / "events.jsonl")[0]
    assert progress["id"] is None
    assert progress["ms"] is None
    assert progress["first_token_ms"] is None


def test_on_progress_reuses_first_token_ms_on_later_calls(tmp_path: Path) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.p", {})
    log.on_progress("prime.p", {"tokens_received_estimate": 1, "chars_received": 6})
    log.on_progress("prime.p", {"tokens_received_estimate": 2, "chars_received": 11})
    log.close()

    _start, first, second = _lines(tmp_path / "events.jsonl")
    assert second["first_token_ms"] == first["first_token_ms"]
    assert second["ms"] >= first["ms"]


def test_on_progress_resets_first_token_ms_on_a_new_attempt(tmp_path: Path) -> None:
    """One `start`/`end` pair covers every retry of a prompt (#674) --
    `first_token_ms` must not carry an earlier, failed attempt's value
    into a fresh one's own first delta."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.p", {})
    log.on_progress(
        "prime.p", {"tokens_received_estimate": 1, "chars_received": 6, "attempt": 0}
    )
    log.on_progress(
        "prime.p", {"tokens_received_estimate": 1, "chars_received": 6, "attempt": 1}
    )
    log.close()

    _start, first, second = _lines(tmp_path / "events.jsonl")
    assert second["first_token_ms"] == second["ms"]
    assert second["first_token_ms"] != first["first_token_ms"] or second["ms"] == first["ms"]


def test_current_instance_matches_the_open_starts_id_and_is_none_after_complete(
    tmp_path: Path,
) -> None:
    log = EventLog(tmp_path / "events.jsonl")
    assert log.current_instance("prime.p") is None
    log.on_start("prime.p", {})
    instance = log.current_instance("prime.p")
    assert instance is not None
    instance_id, _started_at = instance
    assert isinstance(instance_id, int)
    log.on_complete("prime.p", {"meta": {"error": None}})
    assert log.current_instance("prime.p") is None
    log.close()


def test_on_progress_prefers_a_captured_instance_over_a_later_same_path_start(
    tmp_path: Path,
) -> None:
    """A same-path concurrent `start` (an unnamed
    tree-flow loop sharing one compiled path) must not steal an earlier
    attempt's own `progress` line -- the captured `_instance` (taken once,
    when that attempt began) always wins over a fresh path lookup."""
    log = EventLog(tmp_path / "events.jsonl")
    log.on_start("prime.each.t", {})
    captured = log.current_instance("prime.each.t")
    assert captured is not None
    first_id, _ = captured

    # A second, concurrent instance of the same path opens before the
    # first's own progress line fires -- `_open_by_path` now points at it.
    log.on_start("prime.each.t", {})

    log.on_progress(
        "prime.each.t",
        {"tokens_received_estimate": 1, "chars_received": 6, "_instance": captured},
    )
    log.close()

    lines = _lines(tmp_path / "events.jsonl")
    progress = next(line for line in lines if line["ev"] == "progress")
    assert progress["id"] == first_id
