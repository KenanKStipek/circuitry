"""Nobody can see by reading that the model of a run does what the engine does. So each
run of a made-up document has to be a way through it (``made_up.py``)."""

from __future__ import annotations

import shutil
from pathlib import Path

import pytest

from .made_up import look_at

pytestmark = pytest.mark.skipif(shutil.which("cksum") is None, reason="needs a shell")


@pytest.mark.parametrize("first", range(0, 200, 20))
def test_a_run_is_a_way_through_the_model_and_breaks_no_rule_that_holds(
    first: int, tmp_path: Path
) -> None:
    for seed in range(first, first + 20):
        folder = tmp_path / str(seed)
        folder.mkdir()
        look_at(seed, folder)
