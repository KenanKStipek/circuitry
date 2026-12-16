"""A resumed named loop's own `meta.pass_labels` (#861) is cut to the
passes this call actually redoes before its own `start` publishes this
run's live state, not after -- an observer (`--live-state`, a TUI) must
never see the previous run's own leftover entries, even for one write.
"""

from __future__ import annotations

from copy import deepcopy

from circuitry.adapters.base import GenerateResult
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.store import Store


class EchoAdapter:
    name = "echo"

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        return GenerateResult(text=prompt, raw={"model": model})


def test_resumed_loop_start_publishes_pass_labels_already_cut() -> None:
    saved_state = {
        "input": {"items": ["a", "b"]},
        "prime": {
            "work": {
                "value": None,
                "meta": {
                    "completed_at": None,
                    "error": None,
                    "labels": None,
                    "mode": "each",
                    # A previous, larger run's own three entries -- this
                    # call must cut them to its own single finished pass
                    # (`completed_passes`) before its `start` fires, not
                    # leave the stale third entry visible for even one
                    # live-state write.
                    "pass_labels": ["a", "b", "stale"],
                    "completed_passes": [0],
                },
                "iter_0": {
                    "step": {
                        "value": "a",
                        "meta": {"completed_at": "2026-01-01T00:00:00+00:00", "error": None},
                    }
                },
            }
        },
    }

    # `effect_start` fires with the loop's own node exactly as it stands
    # right before `fire_effect_start`'s own publish -- the one moment
    # that pins whether the cut landed before or after it.
    started_nodes: dict[str, dict] = {}

    def _on_effect_start(path: str, node: dict) -> None:
        started_nodes.setdefault(path, deepcopy(node))

    store = Store(state=saved_state, effect_start=_on_effect_start)

    orch = {
        "effects": [
            {
                "type": "loop",
                "name": "work",
                "label": "{{item}}",
                "each": {"in": "input.items", "as": "item"},
                "body": [
                    {"type": "prompt", "name": "step", "template": "{{item}}"},
                ],
            },
        ]
    }
    root = compile_orchestration(orch=orch, root_name="prime")
    DynamicRuntime(root, adapter=EchoAdapter(), model="unit-test", resume=True).execute(
        store=store
    )

    assert started_nodes["prime.work"]["meta"]["pass_labels"] == ["a"]
