"""``_format_run_totals_line`` (#271): the one-line run summary printed
after ``Run succeeded`` in the normal (non-quiet, non-json) CLI display.
"""

from __future__ import annotations

from circuitry.cli.app import _format_run_totals_line


def test_formats_all_fields() -> None:
    line = _format_run_totals_line(
        {
            "wall_time_s": 125.4,
            "effects_run": 7,
            "tokens_sent": 120,
            "tokens_received": 340,
            "cost_usd": 0.0123,
        },
        steps=6,
    )
    assert line == "2m05.4s  ·  6 effects  ·  ↑120 ↓340 tok  ·  $0.0123"


def test_omits_cost_when_unknown() -> None:
    line = _format_run_totals_line(
        {
            "wall_time_s": 1.2,
            "effects_run": 2,
            "tokens_sent": 0,
            "tokens_received": 0,
            "cost_usd": None,
        },
        steps=1,
    )
    assert line == "1.2s  ·  1 effect  ·  ↑0 ↓0 tok"


def test_none_for_missing_or_malformed_totals() -> None:
    assert _format_run_totals_line(None, steps=0) is None
    assert _format_run_totals_line({}, steps=0) is None
    assert _format_run_totals_line("not a dict", steps=0) is None
