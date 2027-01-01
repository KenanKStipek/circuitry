"""`pytest --part 2/3`: every test is in exactly one of the parts."""

from __future__ import annotations

import pytest
from parts import divided, part_of

_NAMES = [f"tests/test_{file}.py::test_{n}[a-{n}]" for file in "abcdef" for n in range(200)]


@pytest.mark.parametrize("of", [1, 2, 3, 7])
def test_every_test_is_in_one_part(of: int) -> None:
    parts = [divided(_NAMES, f"{n}/{of}", str) for n in range(1, of + 1)]

    assert sorted(name for mine, _others in parts for name in mine) == sorted(_NAMES)
    assert all(sorted([*mine, *others]) == sorted(_NAMES) for mine, others in parts)
    # None is much larger than the others: a machine that is done early waits for the last one.
    assert max(len(mine) for mine, _others in parts) < 1.25 * len(_NAMES) / of


def test_a_test_stays_in_its_part_and_in_its_order() -> None:
    mine, _others = divided(_NAMES, "1/3", str)

    assert mine == [name for name in _NAMES if name in set(mine)]
    assert divided(mine, "1/3", str) == (mine, [])


@pytest.mark.parametrize("text", ["", "1", "0/3", "4/3", "a/b", "1/3/2", "-1/3", "1/"])
def test_a_part_that_there_is_not(text: str) -> None:
    with pytest.raises(ValueError, match="write 2/3 for the second of three parts"):
        part_of(text)
