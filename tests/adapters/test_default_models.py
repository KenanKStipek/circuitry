"""The built-in default models: one list for the adapters and electricity, the
model a run uses when nobody chose one, and what an error says about it."""

from __future__ import annotations

import ast
import json
import re
import sys
from pathlib import Path
from subprocess import CompletedProcess
from typing import Any

import pytest

from circuitry.adapters.factory import ADAPTER_REGISTRY, build_adapter
from circuitry.api import run_orchestration
from circuitry.cli.config import resolve_config
from circuitry.default_models import (
    CHOOSES_ITS_OWN_MODEL,
    DEFAULT_MODELS,
    UnchosenModel,
    unchosen_model,
)

REPO = Path(__file__).resolve().parents[2]

#: Every variable an adapter with a built-in default needs before it asks.
CREDENTIALS = {
    "CF_ACCOUNT_ID": "account",
    "DATABRICKS_HOST": "https://workspace.example.com",
    "WATSONX_PROJECT_ID": "project",
}

UNKNOWN_MODEL = json.dumps({"error": {"message": "no such model", "code": "model_not_found"}})


def _adapter(name: str, monkeypatch: pytest.MonkeyPatch, **config: Any) -> Any:
    adapter = build_adapter(
        adapter_name=name, runtime={"adapters": {name: {"stream": False, **config}}}
    )
    for variable, value in CREDENTIALS.items():
        monkeypatch.setenv(variable, value)
    if getattr(adapter, "api_key_env", ""):
        monkeypatch.setenv(adapter.api_key_env, "circuitry-test-fake-key")
    return adapter


def _curl_answers(
    monkeypatch: pytest.MonkeyPatch, status: int, body: str
) -> list[dict[str, Any]]:
    """Every adapter's curl gets an HTTP *status* with *body*; the payloads sent."""
    sent: list[dict[str, Any]] = []

    def run_curl(**kwargs: Any) -> CompletedProcess[str]:
        sent.append(json.loads(kwargs["data"]))
        failed = status >= 400
        stderr = f"curl: (22) The requested URL returned error: {status}" if failed else ""
        return CompletedProcess(["curl"], 22 if failed else 0, body, stderr)

    for module in ("_openai_compat", "openai", "anthropic", "perplexity", "replicate", "watsonx"):
        monkeypatch.setattr(f"circuitry.adapters.{module}.run_curl", run_curl)
    monkeypatch.setattr("circuitry.adapters.watsonx._get_token", lambda *_a, **_k: "token")
    return sent


# -- one list


@pytest.mark.parametrize("name", sorted(DEFAULT_MODELS))
def test_an_adapter_and_its_builder_use_the_list(name: str) -> None:
    adapter = build_adapter(adapter_name=name, runtime={})
    assert adapter.default_model == DEFAULT_MODELS[name]  # type: ignore[attr-defined]
    assert type(adapter)().default_model == DEFAULT_MODELS[name]  # type: ignore[attr-defined]


def test_the_list_names_only_adapters() -> None:
    assert set(DEFAULT_MODELS) | CHOOSES_ITS_OWN_MODEL <= set(ADAPTER_REGISTRY)


def test_no_adapter_has_a_default_model_outside_the_list() -> None:
    """A literal default in an adapter's file or in the factory would be a
    second list."""
    found: list[str] = []
    for path in sorted((REPO / "src/circuitry/adapters").glob("*.py")):
        for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            values: list[ast.expr | None] = []
            if isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
                values = [node.value] if node.target.id == "default_model" else []
            elif isinstance(node, ast.keyword) and node.arg == "default_model":
                values = node.value.values if isinstance(node.value, ast.BoolOp) else [node.value]
            found += [
                f"{path.name}:{value.lineno}"
                for value in values
                if isinstance(value, ast.Constant) and value.value
            ]
    assert found == []


def test_no_adapter_of_electricity_has_a_default_model_outside_the_list() -> None:
    found = [
        f"{path.name}: {match}"
        for path in sorted((REPO / "electricity/crates/electricity-adapters/src").glob("*.rs"))
        for match in re.findall(
            r'"default_model",\s*"[^"]+"', path.read_text(encoding="utf-8").split("#[cfg(test)]")[0]
        )
    ]
    assert found == []


# -- the model when nobody chose one


@pytest.mark.parametrize(
    ("adapter", "entry", "expected"),
    [
        ("groq", {}, UnchosenModel(DEFAULT_MODELS["groq"], "default", True)),
        (" Groq ", {}, UnchosenModel(DEFAULT_MODELS["groq"], "default", True)),
        ("groq", {"default_model": "mine"}, UnchosenModel("mine", "config")),
        ("groq", {"default_model": ""}, UnchosenModel(DEFAULT_MODELS["groq"], "default", True)),
        ("fast", {"adapter": "Groq "}, UnchosenModel(DEFAULT_MODELS["groq"], "default", True)),
        ("claude_code", {}, UnchosenModel("", "default")),
        ("cyberdiner", {"default_tier": "good"}, UnchosenModel("", "default")),
        ("tiers", {"adapter": "cyberdiner"}, UnchosenModel("", "default")),
        ("host_claude", {}, UnchosenModel("", "default")),
        ("pi", {"default_model": "mine"}, UnchosenModel("mine", "config")),
        ("ollama", {}, UnchosenModel("global", "config")),
        ("vllm", {}, UnchosenModel("global", "config")),
        ("bogus", {}, UnchosenModel("global", "config")),
    ],
)
def test_the_model_an_adapter_gets_when_nobody_chose_one(
    adapter: str, entry: dict[str, Any], expected: UnchosenModel
) -> None:
    runtime = {"adapters": {adapter.strip().lower(): entry}}
    assert unchosen_model(adapter, runtime, "global") == expected


# -- the error for a default its provider doesn't have


@pytest.mark.parametrize("name", sorted(set(DEFAULT_MODELS) - {"litellm"}))
def test_an_unknown_built_in_default_says_where_it_came_from(
    name: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    adapter = _adapter(name, monkeypatch)
    _curl_answers(monkeypatch, 404, UNKNOWN_MODEL)
    with pytest.raises(RuntimeError) as nobody_chose:
        adapter.generate(model="", prompt="x")
    assert f"`runtime.adapters.{name}.default_model`" in str(nobody_chose.value)
    assert "`model:` in the document" in str(nobody_chose.value)
    # electricity has the same sentence, and no such option.
    assert "--model" not in str(nobody_chose.value)

    with pytest.raises(RuntimeError) as chosen:
        adapter.generate(model=DEFAULT_MODELS[name], prompt="x")
    assert "nobody chose" not in str(chosen.value)

    configured = _adapter(name, monkeypatch, default_model="mine/mine")
    with pytest.raises(RuntimeError) as from_config:
        configured.generate(model="", prompt="x")
    assert "nobody chose" not in str(from_config.value)


def test_litellms_unknown_built_in_default_says_where_it_came_from(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class NotFoundError(Exception):
        status_code = 404

    class Litellm:
        @staticmethod
        def completion(**_: Any) -> Any:
            raise NotFoundError("no such model")

    monkeypatch.setitem(sys.modules, "litellm", Litellm())
    adapter = build_adapter(adapter_name="litellm", runtime={})
    with pytest.raises(RuntimeError, match=r"no such model \(nobody chose a model"):
        adapter.generate(model="", prompt="x")
    with pytest.raises(RuntimeError, match=r"no such model$"):
        adapter.generate(model="openai/mine", prompt="x")


@pytest.mark.parametrize(
    ("name", "module", "stream"),
    [
        ("groq", "_openai_compat", '{"error": {"message": "gone", "code": 404}}'),
        ("openai", "openai", '{"error": {"message": "gone", "code": 404}}'),
        (
            "anthropic",
            "anthropic",
            '{"type": "error", "error": {"type": "not_found_error", "message": "gone"}}',
        ),
    ],
)
def test_an_error_in_the_stream_says_it_too(
    name: str, module: str, stream: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    def run_curl_streaming(**kwargs: Any) -> CompletedProcess[str]:
        kwargs["on_line"](f"data: {stream}")
        return CompletedProcess(["curl"], 0, f"data: {stream}\n", "")

    adapter = _adapter(name, monkeypatch, stream=True)
    monkeypatch.setattr(f"circuitry.adapters.{module}.run_curl_streaming", run_curl_streaming)
    with pytest.raises(RuntimeError, match=r"gone \(nobody chose a model"):
        adapter.generate(model="", prompt="x")


# -- runs

MODEL_CALLS = {
    "prompt": "- {type: prompt, name: x, template: hi}",
    "if": "- {type: if, name: x, if: {mode: model, template: 'ok?'}, then: [], else: []}",
    "while": (
        "- {type: loop, name: x, max_iterations: 2, while: {mode: model, template: 'ok?'},"
        " body: [{type: tool, name: t, provider: json, params: {mode: parse, input: '1'}}]}"
    ),
    "expect": (
        "- {type: tool, name: x, provider: json, params: {mode: parse, input: '1'},"
        " expect: {mode: model, template: 'ok?'}}"
    ),
}


def _run(tmp_path: Path, effects: str, config: dict[str, Any], **kwargs: Any) -> Any:
    document = tmp_path / "document.yml"
    document.write_text(f"effects:\n  {effects}\n", encoding="utf-8")
    config_path = tmp_path / "config.json"
    config_path.write_text(json.dumps(config), encoding="utf-8")
    return run_orchestration(
        orchestration_path=document,
        config=resolve_config(explicit_path=config_path),
        raise_on_error=False,
        **kwargs,
    )


GROQ = {"default_adapter": "groq", "runtime": {"adapters": {"groq": {"stream": False}}}}


@pytest.mark.parametrize("kind", sorted(MODEL_CALLS))
def test_every_model_call_of_a_run_sends_the_default_and_explains_it(
    kind: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("GROQ_API_KEY", "circuitry-test-fake-key")
    sent = _curl_answers(monkeypatch, 404, UNKNOWN_MODEL)
    result = _run(tmp_path, MODEL_CALLS[kind], GROQ)
    assert [payload["model"] for payload in sent] == [DEFAULT_MODELS["groq"]]
    assert "nobody chose a model" in str(result.error)


def test_a_chosen_model_is_sent_even_when_it_is_the_global_default(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("GROQ_API_KEY", "circuitry-test-fake-key")
    sent = _curl_answers(monkeypatch, 404, UNKNOWN_MODEL)
    adapters = {"groq": {"stream": False, "default_model": "not this one"}}
    config = {**GROQ, "default_model": "llama3.1:8b", "runtime": {"adapters": adapters}}
    result = _run(tmp_path, MODEL_CALLS["prompt"], config)
    assert [payload["model"] for payload in sent] == ["llama3.1:8b"]
    assert "nobody chose" not in str(result.error)


def test_an_injected_adapter_uses_its_own_default(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The adapter given to the run is called, not the config's `ollama`."""
    sent = _curl_answers(monkeypatch, 404, UNKNOWN_MODEL)
    for config, model in (({}, DEFAULT_MODELS["groq"]), ({"default_model": "mine"}, "mine")):
        adapter = _adapter("groq", monkeypatch, **config)
        result = _run(tmp_path, MODEL_CALLS["prompt"], {}, adapter=adapter)
        assert sent.pop()["model"] == model
        settings = result.state["runtime"]["effective_settings"]
        assert settings["model"] == model
        assert settings["sources"]["model"] == ("config" if config else "default")
        assert ("nobody chose a model" in str(result.error)) == (model != "mine")
