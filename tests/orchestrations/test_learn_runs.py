"""The ``learn/`` curation files run and write the values their headers name
(issue #917).

Each test runs one bundled file end to end through ``run_orchestration``
with the ``scripted`` adapter, whose replies are keyed by the calling
effect's state path: a model call the file isn't meant to make fails the
run, and a reply the file was meant to use but didn't is left over. The
assertions read the run's final state.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.scripted import ScriptedAdapter
from circuitry.api import run_orchestration

LEARN_DIR = Path("src/circuitry/curation/learn").resolve()


def _run(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    name: str,
    *,
    inputs: dict[str, Any] | None = None,
    replies: dict[str, list[dict[str, Any]]] | None = None,
) -> dict[str, Any]:
    """Run ``learn/<name>.yml`` and return its final ``prime`` state."""
    monkeypatch.chdir(tmp_path)
    replies_file = tmp_path / "scripted-replies.yaml"
    replies_file.write_text(yaml.safe_dump(replies or {}), encoding="utf-8")
    adapter = ScriptedAdapter(replies_file=str(replies_file))
    result = run_orchestration(
        orchestration_path=LEARN_DIR / f"{name}.yml",
        state={"input": inputs or {}},
        out_path=tmp_path / "out.json",
        adapter=adapter,
        raise_on_error=False,
    )
    assert result.ok, result.error
    assert adapter.leftover_replies() == {}
    prime: dict[str, Any] = result.state["prime"]
    return prime


def test_cel_showcase_takes_each_branch_with_no_model_call(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    prime = _run(
        tmp_path,
        monkeypatch,
        "cel_showcase",
        inputs={"role": "admin", "scores": [10, 0, 95], "tier": "pro"},
    )
    said = {
        name: node["say"]["value"]
        for name, node in prime.items()
        if isinstance(node, dict) and "say" in node
    }
    assert said == {
        "not_admin": "administrator access.",
        "bonus_declared": "no bonus.",
        "every_score_passes": "all scores are non-negative.",
        "any_high_score": "there is a high score.",
        "exactly_one_zero": "exactly one zero.",
        "most_scores_pass": "most scores fail.",
        "doubling_keeps_the_count": "map preserved the list length.",
        "tiered_quota": "within quota.",
        "privileged_role": "privileged.",
        "spec_equality": "1 == true is false in CEL.",
        "role_shape": "role is lowercase letters.",
        "strict_gate": "role was supplied.",
    }
    assert prime["filter_scores"]["collected"]["value"] == [
        "score 10 at index 0 fails.",
        "score 0 at index 1 fails.",
        "score 95 at index 2 passes.",
    ]
