"""The range and Fisher's test, against numbers that are known."""

from __future__ import annotations

import pytest

from circuitry.evals.numbers import interval, is_hardly_chance


def _of(*right: int, runs: int = 10) -> list[tuple[int, int]]:
    return [(each, runs) for each in right]


@pytest.mark.parametrize(
    "cases, low, high",
    [
        (_of(10, 10, 0, 10, 0, 10), 0.29999, 0.90323),
        (_of(10, 10, 10, 10, 10, 0), 0.43649, 0.96995),
        # All the same: as many proofs as cases, so these are Wilson's 1 of 1 and 6 of 6.
        (_of(10), 0.20654, 1.0),
        (_of(10, 10, 10, 10, 10, 10), 0.60966, 1.0),
        (_of(0, 0, 0, 0, 0, 0), 0.0, 0.39034),
        # Once each: Wilson's 2 of 4.
        (_of(1, 1, 0, 0, runs=1), 0.15004, 0.84996),
        # The cases don't differ at all: every run is a proof, 50 of 100.
        (_of(*[5] * 10), 0.40383, 0.59617),
    ],
)
def test_the_range_of_known_shares(cases: list[tuple[int, int]], low: float, high: float) -> None:
    found = interval(cases)
    assert found is not None
    assert found == pytest.approx((low, high), abs=5e-5)


def test_one_case_is_one_proof_however_often_it_runs() -> None:
    assert interval([(50, 100)]) == interval([(1, 2)])


def test_a_case_without_a_run_says_nothing() -> None:
    assert interval([(0, 0), (1, 1)]) == interval([(1, 1)])
    assert interval([(0, 0)]) is None


@pytest.mark.parametrize(
    "before, now, hardly",
    [
        ((3, 4), (1, 4), False),  # The lady who tastes tea: p = 0.486
        ((10, 10), (4, 10), True),  # p = 0.0108
        ((10, 10), (5, 10), True),  # p = 0.0325
        ((10, 10), (6, 10), False),  # p = 0.0867
        ((1, 10), (11, 14), True),  # p = 0.0028
        ((0, 1), (1, 1), False),
        ((0, 0), (5, 5), False),
        ((5, 5), (5, 5), False),
    ],
)
def test_fisher_against_known_values(
    before: tuple[int, int], now: tuple[int, int], hardly: bool
) -> None:
    assert is_hardly_chance(before, now) is hardly
    assert is_hardly_chance(now, before) is hardly
