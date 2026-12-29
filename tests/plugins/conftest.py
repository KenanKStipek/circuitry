from __future__ import annotations

from collections.abc import Iterator

import pytest
from noted_params_support import note_reads, reads_beyond_the_table


@pytest.fixture(autouse=True)
def _tools_read_what_their_table_has() -> Iterator[dict[str, set[str]]]:
    """Every test of a tool is also one of its table: a parameter that the
    tool's code asks for, and the table doesn't have, fails the test."""
    reads: dict[str, set[str]] = {}
    with pytest.MonkeyPatch.context() as patch:
        note_reads(patch, reads)
        yield reads
    beyond = reads_beyond_the_table(reads)
    assert not beyond, f"read by the tool, and not in its PARAMS: {beyond}"
