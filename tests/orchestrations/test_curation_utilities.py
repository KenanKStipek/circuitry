"""Tests for curation/utilities/*.yml — each utility says what it does and runs as written.

The run tests run the bundled document the way a host runs it (one whole run
through the runtime shim) with a canned adapter standing in for the model,
and read the prompt the model was sent off the effect's ``meta.prompt_sent``.
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.base import GenerateResult
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run

UTILITIES_DIR = Path("src/circuitry/curation/utilities")
UTILITY_PATHS = sorted(UTILITIES_DIR.glob("*.yml"))
AGENT_LOOP_PATH = Path("src/circuitry/curation/agents/agent_loop.yml")

_TYPE_NAMES = "string|number|integer|boolean|array|object"


class CannedModel:
    """Answers every call with the same reply."""

    name = "canned"

    def __init__(self, reply: str) -> None:
        self.reply = reply

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        return GenerateResult(text=self.reply, raw={"model": model})


class SequenceModel:
    """Answers each call with the next reply in turn."""

    name = "canned"

    def __init__(self, replies: list[str]) -> None:
        self.replies = list(replies)

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        return GenerateResult(text=self.replies.pop(0), raw={"model": model})


def _load(path: Path) -> dict[str, Any]:
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def _run(path: Path, inputs: dict[str, Any], reply: str | list[str]) -> RunResult:
    """Run *path* with every call answered by *reply*, or by each of a list
    of replies in turn."""
    return run(
        RunRequest(
            orchestration_path=path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state=inputs,
            adapter=CannedModel(reply) if isinstance(reply, str) else SequenceModel(reply),
            config=CircuitryConfig(default_adapter="canned", default_model="test"),
            skip_preflight=True,
        )
    )


def _header_block(text: str, label: str, next_label: str) -> str:
    """The header comment from ``# <label>:`` up to ``# <next_label>:``,
    with the comment markers removed and its lines joined."""
    lines = text.splitlines()
    start = next(i for i, line in enumerate(lines) if line.startswith(f"# {label}:"))
    end = next(i for i, line in enumerate(lines) if line.startswith(f"# {next_label}:"))
    joined = " ".join(line.lstrip("#").strip() for line in lines[start:end])
    return joined[len(f"{label}:"):]


def _header_entries(block: str) -> dict[str, tuple[str, str]]:
    """``name (type ...)`` entries in a header block: name -> (type, the rest
    of the parenthesis). The type is one interface type name on its own
    (``string|object`` is no entry), followed by ``,``, ``)``, ``:``, ``of``
    or a dash."""
    return {
        m.group(1): (m.group(2), m.group(3))
        for m in re.finditer(
            rf"\b([a-z_]+) \(({_TYPE_NAMES})(?=[,):]| of | —)([^)]*)\)", block
        )
    }


@pytest.mark.parametrize("path", UTILITY_PATHS, ids=lambda p: p.stem)
def test_utility_header_names_the_interface_inputs_and_outputs(path: Path) -> None:
    text = path.read_text(encoding="utf-8")
    interface = _load(path)["interface"]

    inputs = _header_entries(_header_block(text, "Inputs", "Outputs"))
    outputs = _header_entries(_header_block(text, "Outputs", "Use when"))

    assert {k: v[0] for k, v in inputs.items()} == {
        k: spec["type"] for k, spec in interface["inputs"].items()
    }
    assert {k: v[0] for k, v in outputs.items()} == {
        k: spec["type"] for k, spec in interface["outputs"].items()
    }
    for key, (_, rest) in inputs.items():
        spec = interface["inputs"][key]
        stated = re.search(r"default (\S+)", rest)
        if stated is None:
            assert "default" not in spec, f"{key}: the header doesn't name its default"
        else:
            assert stated.group(1) == str(spec["default"]), key


@pytest.mark.parametrize("path", [*UTILITY_PATHS, AGENT_LOOP_PATH], ids=lambda p: p.stem)
def test_file_carries_a_name_and_a_description(path: Path) -> None:
    document = _load(path)
    assert isinstance(document.get("name"), str) and document["name"].strip()
    assert isinstance(document.get("description"), str) and document["description"].strip()


@pytest.mark.parametrize(
    ("name", "inputs", "reply", "rendered"),
    [
        ("summarize", {"text": "A long passage."}, "A sentence.", "Aim for 20 words or fewer."),
        ("decompose", {"task": "Ship it."}, '["Build it", "Ship it"]', "No more than 5 subtasks."),
    ],
)
def test_omitted_number_renders_its_default(
    name: str, inputs: dict[str, Any], reply: str, rendered: str
) -> None:
    result = _run(UTILITIES_DIR / f"{name}.yml", inputs, reply)

    assert result.ok, result.error
    assert rendered in result.state["prime"][name]["meta"]["prompt_sent"]


def test_critique_prompt_and_schema_both_ask_for_an_integer_score() -> None:
    effect = _load(UTILITIES_DIR / "critique.yml")["effects"][0]

    assert effect["schema"]["properties"]["score"]["type"] == "integer"
    assert '"score": <0-10 integer>' in effect["template"]


_FRACTIONAL_CRITIQUE = '{"score": 7.5, "issues": ["Cut the intro"], "strengths": ["Clear"]}'
_INTEGER_CRITIQUE = '{"score": 7, "issues": ["Cut the intro"], "strengths": ["Clear"]}'


def test_critique_asks_again_when_a_reply_has_a_fractional_score() -> None:
    result = _run(
        UTILITIES_DIR / "critique.yml",
        {"content": "Draft.", "criteria": "clarity"},
        [_FRACTIONAL_CRITIQUE, _INTEGER_CRITIQUE],
    )

    assert result.ok, result.error
    node = result.state["prime"]["critique"]
    assert node["value"]["score"] == 7
    assert node["meta"]["retries_used"] == 1


def test_critique_fails_when_every_reply_has_a_fractional_score() -> None:
    result = _run(
        UTILITIES_DIR / "critique.yml",
        {"content": "Draft.", "criteria": "clarity"},
        _FRACTIONAL_CRITIQUE,
    )

    assert not result.ok
    assert "Schema validation failed: 7.5 is not of type 'integer'" in (result.error or "")
    assert result.state["prime"]["critique"]["meta"]["retries_used"] == 2
