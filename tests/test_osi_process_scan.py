"""osi finds a run by its command line (``match_scanned_process``), so it has to
know which options of ``cof run`` take a value: it would take the value of any
other for the document."""

from __future__ import annotations

from pathlib import Path

import pytest

typer = pytest.importorskip("typer")

from circuitry.cli.app import app  # noqa: E402

DISCOVERY = (
    Path(__file__).parents[1] / "oscilloscope/crates/oscilloscope-core/src/discovery.rs"
)


def test_osi_knows_every_option_of_cof_run_that_takes_a_value() -> None:
    source = DISCOVERY.read_text(encoding="utf-8")
    function = source.split("pub fn match_scanned_process(", 1)[1].split("\n}\n", 1)[0]
    names = [
        name
        for param in typer.main.get_command(app).commands["run"].params
        if param.param_type_name == "option" and not param.is_flag
        for name in param.opts
    ]
    assert "--model" in names
    assert [name for name in names if f'"{name}"' not in function] == []
