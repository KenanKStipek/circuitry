"""What the counts of ``cof eval`` say, and what they don't: the range that a share lies in,
and whether the difference between two counts can be chance."""

from __future__ import annotations

from collections.abc import Sequence
from math import comb, sqrt

__all__ = ["interval", "is_hardly_chance"]

#: For 95%.
_Z = 1.96


def interval(cases: Sequence[tuple[int, int]]) -> tuple[float, float] | None:
    """Where the true share lies with 95% certainty (Wilson), for the runs that were right
    and all runs of each case. None without any run.

    Ten runs of one case aren't ten proofs: if they all end the same, they count as one. So
    the number of proofs lies between that of the cases and that of the runs, by how much the
    shares of the cases differ from each other.
    """
    cases = [(right, runs) for right, runs in cases if runs]
    if not cases:
        return None
    all_runs = sum(runs for _, runs in cases)
    share = sum(right for right, _ in cases) / all_runs
    # How far the share of all would be off with other cases of the same kind. A case counts
    # by its runs, as it does in the share.
    spread = sum((right - share * runs) ** 2 for right, runs in cases) / all_runs**2
    by_chance = share * (1 - share)
    if len(cases) == 1 or not by_chance:
        proofs = float(len(cases))
    elif spread * all_runs <= by_chance:
        proofs = float(all_runs)
    else:
        proofs = max(float(len(cases)), by_chance / spread)
    middle = share + _Z**2 / (2 * proofs)
    half = _Z * sqrt(by_chance / proofs + _Z**2 / (4 * proofs**2))
    below = 1 + _Z**2 / proofs
    return max(0.0, (middle - half) / below), min(1.0, (middle + half) / below)


def is_hardly_chance(before: tuple[int, int], now: tuple[int, int]) -> bool:
    """Whether two counts, each the runs that were right and all runs, differ by more than
    chance would make them in 19 of 20 times (Fisher's exact test, both sides)."""
    (right_before, runs_before), (right_now, runs_now) = before, now
    right, runs = right_before + right_now, runs_before + runs_now

    def ways(of_the_first: int) -> int:
        return comb(runs_before, of_the_first) * comb(runs_now, right - of_the_first)

    seen = ways(right_before)
    possible = range(max(0, right - runs_now), min(right, runs_before) + 1)
    at_least_as_odd = sum(ways(each) for each in possible if ways(each) <= seen)
    return 20 * at_least_as_odd < comb(runs, right)
