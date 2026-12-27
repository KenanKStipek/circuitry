"""A profile's ``model``/``provider`` for a ``use`` step (#1115). What the
prompts in the called document get from it is a conformance case for both
engines (``c1115-*``); this file has what only the runner here can see."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path

import pytest

from circuitry.adapters.base import GenerateResult
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core import use as use_module


@dataclass
class RecordingAdapter:
    name: str
    models: list[str] = field(default_factory=list)

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
        self.models.append(model)
        return GenerateResult(text="yes", raw={})


CHILD = """\
effects:
  - type: if
    name: check
    if: {mode: model, template: "Is it so?"}
    then:
      - {type: prompt, name: ask, template: "ask"}
"""


def _run(
    tmp_path: Path, *, profile: str, adapter: RecordingAdapter, config: CircuitryConfig
) -> RunResult:
    (tmp_path / "profiles").mkdir()
    (tmp_path / "profiles" / "p.yml").write_text(profile, encoding="utf-8")
    (tmp_path / "child.yml").write_text(CHILD, encoding="utf-8")
    document = tmp_path / "document.yml"
    document.write_text(
        "effects:\n"
        "  - {type: use, name: child, path: child.yml}\n"
        "  - {type: prompt, name: after, template: after}\n",
        encoding="utf-8",
    )
    return run(
        RunRequest(
            orchestration_path=document,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=config,
            profile_name="p",
            adapter=adapter,
            skip_preflight=True,
        )
    )


def test_the_model_counts_for_conditions_and_prompts_and_ends_with_the_call(
    tmp_path: Path,
) -> None:
    adapter = RecordingAdapter("run")
    result = _run(
        tmp_path,
        profile="effects: {child: {model: big}}",
        adapter=adapter,
        config=CircuitryConfig(default_model="from-config"),
    )

    assert result.ok, result.error
    assert adapter.models == ["big", "big", "from-config"]
    prime = result.state["prime"]
    assert prime["child"]["check"]["ask"]["meta"]["model_reason"] == "profile"
    assert prime["after"]["meta"]["model_reason"] == "default"


def test_a_provider_alone_keeps_a_model_that_somebody_chose(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ran, other = RecordingAdapter("run"), RecordingAdapter("other")
    monkeypatch.setattr(
        "circuitry.adapters.factory.build_adapter", lambda *, adapter_name, runtime: other
    )
    result = _run(
        tmp_path,
        profile="effects: {child: {provider: other}}",
        adapter=ran,
        config=CircuitryConfig(default_model="from-config"),
    )

    assert result.ok, result.error
    assert other.models == ["from-config", "from-config"]
    assert ran.models == ["from-config"]
    ask = result.state["prime"]["child"]["check"]["ask"]["meta"]
    assert (ask["adapter"], ask["model_reason"]) == ("other", "default")


def test_a_provider_that_is_not_allowed_is_refused_before_the_run(tmp_path: Path) -> None:
    adapter = RecordingAdapter("run")
    result = _run(
        tmp_path,
        profile="effects: {child: {provider: groq}}",
        adapter=adapter,
        config=CircuitryConfig(default_model="m", enabled_adapters=["ollama"]),
    )

    assert not result.ok
    assert "profile override for 'child'" in (result.error or "")
    assert adapter.models == []


def test_a_document_cannot_set_it(tmp_path: Path) -> None:
    """The fields are a profile's: ``model:`` on a ``use`` in a document is
    still an unknown key, not a second way to say it."""
    from circuitry.core.compiler import compile_orchestration

    root = compile_orchestration(
        orch={"effects": [{"type": "use", "name": "u", "path": "x.yml", "model": "big"}]}
    )
    definition = root.effects[0]
    assert isinstance(definition, use_module.UseDefinition)
    assert definition.model is None
