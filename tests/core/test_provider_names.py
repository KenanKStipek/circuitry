"""Tools and adapters that a document names and that don't exist (#1086, #1110)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import validate
from circuitry.core.provider_names import (
    misspelled_adapters,
    placed_effects,
    unknown_tool_errors,
    unknown_tool_findings,
)


def check(folder: Path, text: str, **options: Any) -> dict[str, Any]:
    path = folder / "doc.yml"
    path.write_text(text, encoding="utf-8")
    return validate(path, trust_document=True, **options)


def test_every_step_has_the_place_that_the_other_sentences_give_it() -> None:
    step = {"type": "yield", "name": "a", "template": "x"}
    inline = "effects:\n  - {type: yield, name: b, template: '{{input.x}}'}\n"
    document = {
        "steps": [
            {"type": "loop", "name": "l", "body": [step]},
            {"type": "if", "then": [step], "else": [step]},
            {"type": "use", "name": "u", "inline": inline},
        ],
        "finally": [step],
    }
    assert [found[1:4] for found in placed_effects(document)] == [
        ("effects[0]", "prime.l", None),
        ("effects[0].body[0]", "prime.l.a", None),
        ("effects[1]", "prime", None),
        ("effects[1].then[0]", "prime.a", None),
        ("effects[1].else[0]", "prime.a", None),
        ("effects[2]", "prime.u", None),
        ("effects[0]", "prime.u.b", "effects[2]"),
        ("finally[0]", "prime.a", None),
    ]


def test_an_unknown_tool_is_named_by_its_place_or_by_its_path() -> None:
    inline = "effects: [{type: tool, name: a, provider: nosuch}]"
    document = {
        "effects": [
            {"type": "tool", "name": "a", "provider": "nosuch"},
            {"type": "tool", "name": "b", "provider": "{{input.tool}}"},
            {"type": "use", "name": "u", "inline": inline},
        ]
    }
    errors, findings = unknown_tool_errors(document), unknown_tool_findings(document)
    assert [error.split(". ")[0] for error in errors] == [
        "prime.a: Unknown plugin: 'nosuch'",
        "prime.u.a: Unknown plugin: 'nosuch'",
    ]
    assert [finding.split(". ")[0] for finding in findings] == [
        "effects[0]: Unknown plugin: 'nosuch'",
        "effects[2].inline: effects[0]: Unknown plugin: 'nosuch'",
    ]


def test_an_unknown_tool_is_wrong_with_and_without_preflight(tmp_path: Path) -> None:
    text = "effects:\n  - {type: tool, name: a, provider: nosuch, params: {}, on_error: skip}\n"
    for skip_preflight in (True, False):
        report = check(tmp_path, text, config=CircuitryConfig(), skip_preflight=skip_preflight)
        (problem,) = report["problems"]
        assert not report["ok"]
        assert (problem["code"], problem["document_path"]) == ("unknown-tool", "effects[0].provider")


PROMPTS = """\
adapter: olama
effects:
  - {type: prompt, name: a, template: x, provider: "olama:llama3"}
  - {type: prompt, name: b, template: x, provider: scripted, provider_fallbacks: [scriptd]}
"""


def test_a_misspelled_adapter_is_told_once_for_each_place(tmp_path: Path) -> None:
    report = check(tmp_path, PROMPTS, config=CircuitryConfig(), skip_preflight=True)
    assert report["ok"]
    assert report["warnings"] == [
        "adapter: there is no adapter 'olama' — did you mean 'ollama'?",
        "effects[0].provider: there is no adapter 'olama' — did you mean 'ollama'?",
        "effects[1].provider_fallbacks[0]: there is no adapter 'scriptd' — did you mean 'scripted'?",
    ]
    problem = report["problems"][1]
    span, fix = problem["span"], problem["fix"]
    assert fix["text"] == "ollama"
    # Only the name, not the model after it.
    assert fix["span"]["start"]["offset"] == span["start"]["offset"] + 1
    assert fix["span"]["end"]["offset"] == fix["span"]["start"]["offset"] + len("olama")


def test_preflight_and_the_warning_about_an_adapter_are_one_problem(tmp_path: Path) -> None:
    text = "effects:\n  - {type: prompt, name: a, template: x, provider: scriptd}\n"
    (problem,) = check(tmp_path, text, config=CircuitryConfig())["problems"]
    assert problem["severity"] == "error"
    assert problem["document_path"] == "effects[0].provider"
    assert problem["fix"]["text"] == "scripted"
    assert "Unknown adapter: 'scriptd'" in problem["message"]
    assert problem["message"].endswith("Did you mean 'scripted'?")


def test_a_name_that_may_be_another_configurations_alias_is_left_alone() -> None:
    document = {
        "adapter": "fast",
        "effects": [{"type": "prompt", "template": "x", "provider": "{{input.olama}}"}],
    }
    assert misspelled_adapters(document, None) == []
    document["adapter"] = "olama"
    assert misspelled_adapters(document, {"adapters": {"olama": {"adapter": "ollama"}}}) == []
    # Close to two: only its author knows which.
    aliases = {"fast_1": {"adapter": "ollama"}, "fast_2": {"adapter": "ollama"}}
    document["adapter"] = "fast_3"
    assert misspelled_adapters(document, {"adapters": aliases}) == []
