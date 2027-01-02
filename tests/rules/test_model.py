"""Nobody can see by reading that the model of a run does what the engines do. So each
run of a made-up document has to be a way through it (``made_up.py``), a way that is shown
for a broken rule can be made to happen (``replay.py``), and what is left out for a rule
changes nothing."""

from __future__ import annotations

import os
import shutil
import sys
import time
from pathlib import Path

import pytest

if str(Path(__file__).resolve().parents[1]) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import conformance.harness as harness

from circuitry.rules.proof import _Search, _TooMuch

from .made_up import Case, look_at, outline_of
from .replay import make_happen

pytestmark = pytest.mark.skipif(
    shutil.which("cksum") is None or os.name != "posix", reason="needs a shell, and signals"
)


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


@pytest.mark.parametrize("first", range(0, 100, 10))
def test_a_run_is_a_way_through_the_model_and_breaks_no_rule_that_holds(
    first: int, tmp_path: Path
) -> None:
    for seed in range(first, first + 10):
        folder = tmp_path / str(seed)
        folder.mkdir()
        look_at(seed, folder)


@pytest.mark.parametrize("tries", [2, 3])
@pytest.mark.parametrize("first", range(4000, 4060, 20))
def test_so_is_a_run_whose_settings_say_how_often_a_prompt_is_tried(
    first: int, tries: int, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("circuitry.core.prompt.next_backoff_delay_ms", lambda *_, **__: 0)
    for seed in range(first, first + 20):
        folder = tmp_path / str(seed)
        folder.mkdir()
        look_at(seed, folder, tries=tries)


@pytest.mark.parametrize("first", range(1000, 1100, 25))
def test_so_is_a_run_in_electricity(
    first: int,
    tmp_path: Path,
    electricity_binary: Path,
) -> None:
    for seed in range(first, first + 25):
        folder = tmp_path / str(seed)
        folder.mkdir()
        look_at(seed, folder, str(electricity_binary))


@pytest.mark.parametrize("first", range(2000, 2100, 25))
def test_so_is_a_run_that_somebody_stops(
    first: int,
    tmp_path: Path,
    electricity_binary: Path,
) -> None:
    for seed in range(first, first + 25):
        folder = tmp_path / str(seed)
        folder.mkdir()
        look_at(seed, folder, str(electricity_binary), with_stop=True)


@pytest.mark.parametrize("seed", range(3000, 3006))
def test_so_is_one_of_cof_that_somebody_stops(seed: int, tmp_path: Path) -> None:
    cof = shutil.which("cof")
    if cof is None:
        pytest.skip("cof isn't installed here")
    look_at(seed, tmp_path, cof, with_stop=True)


@pytest.mark.parametrize("first", range(0, 20, 5))
def test_a_way_that_breaks_a_rule_can_be_made_to_happen(first: int, tmp_path: Path) -> None:
    found = []
    for seed in range(first, first + 5):
        for number in range(4):
            folder = tmp_path / f"{seed}-{number}"
            folder.mkdir()
            found.append(make_happen(seed, number, folder))
    assert found.count("broken") > 0, found


@pytest.mark.parametrize("first", range(0, 60, 15))
def test_what_is_left_out_for_a_rule_never_makes_it_hold(first: int, tmp_path: Path) -> None:
    """A rule that holds when only the steps are followed that matter for it, and only
    those branches are mixed, holds as well when everything is."""
    compared = 0
    for seed in range(first, first + 15):
        case = Case(seed)
        folder = tmp_path / str(seed)
        folder.mkdir()
        root, rules, _ = outline_of(case.write(folder), case.rules())
        for rule in rules:
            for how in ({"with_open": True}, {"with_open": True, "with_stops": True}):
                passes = max((rule.at_most or 0) + 2, 3)
                until = time.monotonic() + 60
                small = _Search(root, rule, passes, until, 400_000)
                whole = _Search(root, rule, passes, until, 20_000, follow_all=True)
                if small.run(**how) is not None:
                    continue
                try:
                    found = whole.run(**how)
                except _TooMuch:
                    continue
                compared += 1
                assert found is None, f"seed {seed}: {rule} {how}: {found}"
    assert compared > 10
