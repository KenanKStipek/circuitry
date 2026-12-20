"""`retries.backoff_ms`: `0` means no wait between attempts; only a missing
value gets the default of 1000 (#926)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.scripted import ScriptedAdapter
from circuitry.api import run_orchestration
from circuitry.core.compiler import _compile_effect
from circuitry.core.prompt import PromptDefinition, RetryPolicyDef
from circuitry.core.tool import ToolDefinition
from circuitry.core.use import UseDefinition

_EFFECTS: dict[str, dict[str, Any]] = {
    "prompt": {"type": "prompt", "name": "x", "template": "hi"},
    "tool": {"type": "tool", "name": "x", "provider": "json", "params": {}},
    "use": {"type": "use", "name": "x", "path": "child.yml"},
}
_DEFINITIONS = {"prompt": PromptDefinition, "tool": ToolDefinition, "use": UseDefinition}


@pytest.mark.parametrize("effect_type", ["prompt", "tool", "use"])
@pytest.mark.parametrize(
    ("retries", "expected"),
    [
        ({"max_attempts": 2, "backoff_ms": 0}, RetryPolicyDef(max_attempts=2, backoff_ms=0)),
        ({"max_attempts": 2}, RetryPolicyDef(max_attempts=2, backoff_ms=1000)),
        ({"max_attempts": 2, "backoff_ms": 250}, RetryPolicyDef(max_attempts=2, backoff_ms=250)),
    ],
)
def test_compile_retries_backoff_ms(
    effect_type: str, retries: dict[str, int], expected: RetryPolicyDef
) -> None:
    effect = {**_EFFECTS[effect_type], "retries": retries}
    defn = _compile_effect(effect, scope_path="prime", effect_path="prime.effects[0]")
    assert isinstance(defn, _DEFINITIONS[effect_type])
    assert defn.retries == expected


def _write_yaml(path: Path, content: Any) -> Path:
    path.write_text(yaml.safe_dump(content, sort_keys=False), encoding="utf-8")
    return path


@pytest.mark.parametrize(
    ("retries", "expected_waits_s"),
    [
        ({"max_attempts": 2, "backoff_ms": 0}, [0.0, 0.0, 0.0]),
        ({"max_attempts": 2}, [1.0, 1.0, 1.0]),
    ],
)
def test_retried_prompt_tool_and_use_wait_backoff_ms(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    retries: dict[str, int],
    expected_waits_s: list[float],
) -> None:
    """Each effect fails its first attempt and passes its second; the one wait
    before the second attempt is the backoff curve's full ceiling (jitter
    pinned to its upper bound), which is `backoff_ms` itself."""
    from circuitry.core.cancellation import get_token

    waits: list[float] = []
    monkeypatch.setattr(get_token(), "sleep_or_raise", waits.append)
    monkeypatch.setattr("circuitry.adapters._retry.random.uniform", lambda low, high: high)

    replies = _write_yaml(
        tmp_path / "replies.yaml",
        {
            "prime.ask": [{"error": {"kind": "server_error"}}, {"text": "hello"}],
            "prime.check": [{"text": "no"}, {"text": "yes"}],
            "prime.child": [{"text": "no"}, {"text": "yes"}],
        },
    )
    orchestration = _write_yaml(
        tmp_path / "orchestration.yml",
        {
            "name": "backoff",
            "model": "m",
            "effects": [
                {"type": "prompt", "name": "ask", "template": "hi", "retries": retries},
                {
                    "type": "tool",
                    "name": "check",
                    "provider": "json",
                    "params": {"mode": "parse", "input": '{"a": 1}'},
                    "retries": retries,
                    "expect": {"mode": "model", "template": "ok?"},
                },
                {
                    "type": "use",
                    "name": "child",
                    "inline": "effects:\n  - type: tool\n    name: t\n    provider: json\n"
                    "    params: {mode: parse, input: '1'}\n",
                    "retries": retries,
                    "expect": {"mode": "model", "template": "ok?"},
                },
            ],
        },
    )

    result = run_orchestration(
        orchestration_path=orchestration,
        adapter=ScriptedAdapter(replies_file=str(replies)),
        raise_on_error=False,
    )

    assert result.ok, result.error
    for name in ("ask", "check", "child"):
        assert result.state["prime"][name]["meta"]["retries_used"] == 1
    assert waits == expected_waits_s
