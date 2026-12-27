from __future__ import annotations

from dataclasses import dataclass, field

from circuitry.adapters.base import GenerateResult
from circuitry.core.compiler import apply_effect_overrides, compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.store import Store


def _nested_orch() -> dict:
    return {
        "effects": [
            {"type": "prompt", "name": "summarize", "template": "s"},
            {
                "type": "dynamic",
                "name": "sub",
                "effects": [
                    {"type": "prompt", "name": "deep_analysis", "template": "d"},
                ],
            },
            {"type": "tool", "name": "fetch", "provider": "http", "params": {}},
        ]
    }


def test_apply_effect_overrides_targets_top_level_and_nested_paths() -> None:
    root = compile_orchestration(orch=_nested_orch(), root_name="prime")

    new_root, matched = apply_effect_overrides(
        root,
        {
            "summarize": {"model": "cheap", "provider": "cyberdiner"},
            "sub.deep_analysis": {"model": "good-fast"},
        },
    )

    assert matched == {"summarize", "sub.deep_analysis"}

    summarize = new_root.effects[0]
    assert summarize.name == "summarize"
    assert summarize.model == "cheap"
    assert summarize.provider == "cyberdiner"

    nested = new_root.effects[1].effects[0]
    assert nested.name == "deep_analysis"
    assert nested.model == "good-fast"

    # Original tree is untouched (frozen semantics preserved).
    assert root.effects[0].model is None
    assert root.effects[1].effects[0].model is None


def test_apply_effect_overrides_addresses_a_finally_effect() -> None:
    """A profile addresses a cleanup effect the same way it addresses a body
    one — `finally:` shares its dynamic's own scope, not a separate
    namespace (issue #272)."""
    orch = {
        "effects": [
            {
                "type": "dynamic",
                "name": "with_server",
                "effects": [{"type": "prompt", "name": "ask", "template": "a"}],
                "finally": [
                    {"type": "tool", "name": "stop_server", "provider": "shell", "params": {}}
                ],
            }
        ],
        "finally": [
            {"type": "tool", "name": "root_cleanup", "provider": "shell", "params": {}}
        ],
    }
    root = compile_orchestration(orch=orch, root_name="prime")

    new_root, matched = apply_effect_overrides(
        root,
        {
            "with_server.stop_server": {"provider": "ffmpeg"},
            "root_cleanup": {"provider": "ffmpeg"},
        },
    )

    assert matched == {"with_server.stop_server", "root_cleanup"}
    nested_finally = new_root.effects[0].finally_effects[0]
    assert nested_finally.name == "stop_server"
    assert nested_finally.provider == "ffmpeg"
    assert new_root.finally_effects[0].provider == "ffmpeg"

    # Original tree is untouched.
    assert root.effects[0].finally_effects[0].provider == "shell"
    assert root.finally_effects[0].provider == "shell"


def test_apply_effect_overrides_disables_finally_effect_subtree() -> None:
    orch = {
        "effects": [{"type": "prompt", "name": "ask", "template": "a"}],
        "finally": [
            {"type": "tool", "name": "cleanup", "provider": "shell", "params": {}}
        ],
    }
    root = compile_orchestration(orch=orch, root_name="prime")

    new_root, matched = apply_effect_overrides(root, {"cleanup": {"enabled": False}})

    assert matched == {"cleanup"}
    assert new_root.finally_effects[0].enabled is False


def test_apply_effect_overrides_no_overrides_returns_same_root() -> None:
    root = compile_orchestration(orch=_nested_orch(), root_name="prime")
    new_root, matched = apply_effect_overrides(root, {})
    assert new_root is root
    assert matched == set()


def test_apply_effect_overrides_ignores_attrs_the_target_does_not_have() -> None:
    """A 'yield' effect has no model/provider fields — overlay is a harmless no-op."""
    orch = {"effects": [{"type": "yield", "name": "text", "template": "hi"}]}
    root = compile_orchestration(orch=orch, root_name="prime")
    new_root, matched = apply_effect_overrides(root, {"text": {"model": "x"}})
    assert matched == {"text"}
    assert not hasattr(new_root.effects[0], "model")


def test_apply_effect_overrides_sets_the_model_and_provider_of_a_use() -> None:
    orch = {"effects": [{"type": "use", "name": "child", "path": "does-not-matter.yml"}]}
    root = compile_orchestration(orch=orch, root_name="prime")
    new_root, _ = apply_effect_overrides(root, {"child": {"model": "x", "provider": "xai"}})
    assert (new_root.effects[0].model, new_root.effects[0].provider) == ("x", "xai")


def test_apply_effect_overrides_ignores_routing_when_target_has_no_field() -> None:
    """A 'use' effect has no routing field."""
    orch = {
        "effects": [
            {"type": "use", "name": "child", "path": "does-not-matter.yml"},
        ]
    }
    root = compile_orchestration(orch=orch, root_name="prime")
    new_root, matched = apply_effect_overrides(root, {"child": {"routing": False}})
    assert matched == {"child"}
    assert not hasattr(new_root.effects[0], "routing_override")


def test_apply_effect_overrides_sets_routing_opt_out() -> None:
    root = compile_orchestration(orch=_prompt_only_orch(), root_name="prime")
    new_root, matched = apply_effect_overrides(root, {"summarize": {"routing": False}})
    assert matched == {"summarize"}
    assert new_root.effects[0].routing_override is False


def test_apply_effect_overrides_sets_routing_pin() -> None:
    root = compile_orchestration(orch=_prompt_only_orch(), root_name="prime")
    new_root, matched = apply_effect_overrides(
        root, {"summarize": {"routing": "premium"}}
    )
    assert matched == {"summarize"}
    assert new_root.effects[0].routing_override == "premium"


def test_apply_effect_overrides_leaves_routing_unset_by_default() -> None:
    root = compile_orchestration(orch=_prompt_only_orch(), root_name="prime")
    assert root.effects[0].routing_override is None


@dataclass(frozen=True)
class RecordingAdapter:
    name: str
    calls: list = field(default_factory=list)

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
        self.calls.append((self.name, model))
        return GenerateResult(text=f"{model}:{prompt}", raw={})


def _prompt_only_orch() -> dict:
    return {
        "effects": [
            {"type": "prompt", "name": "summarize", "template": "s"},
            {
                "type": "dynamic",
                "name": "sub",
                "effects": [
                    {"type": "prompt", "name": "deep_analysis", "template": "d"},
                ],
            },
        ]
    }


def test_per_effect_overlay_reaches_prompt_runtime() -> None:
    root = compile_orchestration(orch=_prompt_only_orch(), root_name="prime")
    overridden, _ = apply_effect_overrides(
        root,
        {
            "summarize": {"model": "cheap"},
            "sub.deep_analysis": {"model": "good-fast"},
        },
    )

    adapter = RecordingAdapter(name="primary")
    store = Store({})
    DynamicRuntime(overridden, adapter=adapter, model="run-default").execute(store=store)

    assert store.get("prime.summarize.meta.model") == "cheap"
    assert store.get("prime.sub.deep_analysis.meta.model") == "good-fast"
    assert ("primary", "cheap") in adapter.calls
    assert ("primary", "good-fast") in adapter.calls
