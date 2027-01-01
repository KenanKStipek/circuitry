"""Tests for curation/agents/wizard.yml — the orchestration that writes orchestrations.

The wizard is driven exactly the way a host drives it: one whole turn per run,
through the runtime shim, with a scripted adapter standing in for the model. The
adapter dispatches on markers in the rendered prompt rather than on call order,
so a test that changes how many model calls a turn makes still fails loudly on
the *content* rather than silently shifting a queue.

What must hold, whatever the model says:
  * a turn never surfaces YAML that did not validate,
  * the internal revision loop is bounded,
  * `done` is true only when the draft is valid.
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.base import GenerateResult
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.compiler import compile_orchestration
from circuitry.core.lint import (
    DEPRECATED_EFFECT_TYPE_ALIASES,
    DEPRECATED_FLOW_ALIASES,
)
from circuitry.core.primes import WIZARD_PRIME_V1
from circuitry.plugins.tool_page import tool_brief
from circuitry.plugins.tool_params import params_of
from circuitry.plugins.validate_yaml import ValidateYamlPlugin

WIZARD_PATH = Path("src/circuitry/curation/agents/wizard.yml")

# Markers that identify which prompt the wizard is issuing. They are phrases
# from the templates themselves, so a template rewrite that drops one is a test
# failure rather than a silent mis-route.
INTERPRET_MARKER = "You are interpreting a design conversation"
DECIDE_MARKER = "Should the wizard ask ONE clarifying question"
DRAFT_MARKER = "=== THIS TURN ==="
REPAIR_MARKER = "=== REPAIR TASK ==="
QUESTION_MARKER = "You have decided to ask ONE clarifying question"

# ── Target shapes the wizard is expected to be able to produce ───────────────

SIMPLE_CHAIN = """\
# Summarize an article in two passes.
# Inputs: article (string). Primary output: prime.polish.value
effects:
  - type: prompt
    name: summarize
    template: |
      Summarize the following article in five sentences.

      {{article}}
  - type: prompt
    name: polish
    template: |
      Tighten this summary to three sentences.

      {{prime.summarize.value}}
"""

LOOP_CONDITIONAL_PIPELINE = """\
# Draft a section per topic, then branch on the review score.
# Inputs: brief (string). Primary output: prime.verdict.value
effects:
  - type: prompt
    name: plan
    prompt_type: json
    schema:
      type: array
      items:
        type: string
    template: |
      List 3 section topics for: {{brief}}
      Return ONLY a JSON array of strings.
  - type: loop
    name: sections
    collect: draft
    each:
      in: prime.plan.value
      as: topic
    body:
      - type: prompt
        name: draft
        template: "Write one paragraph about {{topic}}."
  - type: prompt
    name: score
    prompt_type: number
    template: |
      Rate these sections 1-10. Return ONLY the number.

      {{prime.sections.collected.value}}
  - type: if
    if:
      mode: cel
      expr: "state.prime.score.value > 7"
    then:
      - type: prompt
        name: verdict
        template: "Explain what makes these sections strong."
    else:
      - type: prompt
        name: verdict
        template: "List what must be fixed in these sections."
"""

# Two independent defects: a name the pattern rejects, and a prompt with no
# template. The first is caught by the schema, the second by the oneOf.
INVALID_DRAFT = """\
effects:
  - type: prompt
    name: 1_bad_name
    template: "Do the thing."
  - type: prompt
    name: no_template
"""

# Valid, but its second step reads a path that no step writes.
DRAFT_WITH_A_WRONG_PATH = SIMPLE_CHAIN.replace("prime.summarize.value", "prime.summary.value")
WRONG_PATH_WARNING = "effects[1]: 'prime.summary' has no value — "
DRAFT_WITH_TWO_WARNINGS = DRAFT_WITH_A_WRONG_PATH + """\
  - type: yield
    name: closing
    template: "{{prime.polished.value}}"
"""


# ── Scripted adapter ─────────────────────────────────────────────────────────


@dataclass
class ScriptedAdapter:
    """Answers each wizard prompt from a per-marker queue of replies.

    The last reply for a marker is reused if the wizard asks again, which is
    what makes the "every revision still fails" case expressible.
    """

    replies: dict[str, list[str]]
    name: str = "scripted"
    prompts: list[str] = field(default_factory=list)

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        self.prompts.append(prompt)
        for marker, queue in self.replies.items():
            if marker in prompt:
                text = queue.pop(0) if len(queue) > 1 else queue[0]
                return GenerateResult(text=text, raw={"marker": marker})
        raise AssertionError(f"Unscripted prompt:\n{prompt[:400]}")

    def check(self) -> Any:  # pragma: no cover - never exercised in tests
        from circuitry.preflight import CheckResult

        return CheckResult(ok=True, missing=[])

    def prompts_matching(self, marker: str) -> list[str]:
        return [p for p in self.prompts if marker in p]


def _interpretation(
    *, intent: str = "Summarize an article.", ready: bool = True, tools: tuple[str, ...] = ()
) -> str:
    return json.dumps(
        {
            "intent": intent,
            "unknowns": [],
            "ready_to_draft": ready,
            "reason": "The goal is concrete enough to draft.",
            "tools": list(tools),
        }
    )


def _json_turn(*, say: str, yaml_text: str | None, done: bool) -> str:
    return json.dumps({"say": say, "yaml": yaml_text, "done": done})


def _run_turn(
    adapter: ScriptedAdapter,
    *,
    goal: str = "Summarize an article.",
    conversation: list[dict[str, str]] | None = None,
    draft: str = "",
    always_draft: bool | None = None,
) -> RunResult:
    """One wizard turn, driven exactly as a host would drive it."""
    initial_state: dict[str, Any] = {
        "goal": goal,
        "conversation": conversation or [],
        "draft": draft,
    }
    if always_draft is not None:
        initial_state["always_draft"] = always_draft
    return run(
        RunRequest(
            orchestration_path=WIZARD_PATH,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state=initial_state,
            adapter=adapter,
            config=CircuitryConfig(default_adapter="scripted", default_model="test"),
            skip_preflight=True,
        )
    )


def _turn_output(result: RunResult) -> dict[str, Any]:
    """Read the turn contract off the state, using the manifest's paths."""
    decide = result.state["prime"]["turn"]["decide"]
    check = decide.get("check") or {}
    return {
        "say": decide["kept"]["value"]["say"],
        "yaml": check.get("value", {}).get("yaml") if check else None,
        "done": decide["done"]["value"],
        "valid": check.get("value", {}).get("ok") if check else None,
        "errors": check.get("value", {}).get("errors") if check else None,
        "warnings": check.get("value", {}).get("warnings") if check else None,
    }


def _assert_compiles(yaml_text: str) -> None:
    """The bar the issue sets: schema-clean AND compilable."""
    plugin = ValidateYamlPlugin()
    verdict = plugin.execute(params={"yaml": yaml_text}).value
    assert verdict["ok"], verdict["errors"]
    compile_orchestration(orch=yaml.safe_load(yaml_text), root_name="prime")


def _drafting_adapter(*, drafts: list[str], repairs: list[str] | None = None):
    replies = {
        INTERPRET_MARKER: [_interpretation()],
        DECIDE_MARKER: ["no"],
        DRAFT_MARKER: drafts,
    }
    if repairs is not None:
        replies[REPAIR_MARKER] = repairs
    return ScriptedAdapter(replies=replies)


# ── Turn contract ────────────────────────────────────────────────────────────


def test_question_turn_asks_and_never_finishes() -> None:
    """When the wizard chooses to ask, it emits no YAML and cannot be done."""
    adapter = ScriptedAdapter(
        replies={
            INTERPRET_MARKER: [_interpretation(ready=False)],
            DECIDE_MARKER: ["yes"],
            QUESTION_MARKER: [
                _json_turn(
                    say="What should the orchestration do with the summary?",
                    yaml_text=None,
                    done=False,
                )
            ],
        }
    )

    result = _run_turn(adapter, goal="Something with articles.")

    assert result.ok, result.error
    out = _turn_output(result)
    assert out["say"].endswith("?")
    assert out["yaml"] is None
    assert out["done"] is False
    # Nothing was drafted, so nothing was validated.
    assert out["valid"] is None
    assert adapter.prompts_matching(DRAFT_MARKER) == []


def test_question_turn_cannot_claim_done() -> None:
    """The question branch's schema pins done to false — a model that says
    otherwise fails the effect rather than ending the conversation."""
    adapter = ScriptedAdapter(
        replies={
            INTERPRET_MARKER: [_interpretation(ready=False)],
            DECIDE_MARKER: ["yes"],
            QUESTION_MARKER: [
                _json_turn(say="All finished!", yaml_text=None, done=True)
            ],
        }
    )

    result = _run_turn(adapter)

    assert result.ok is False
    assert "Schema validation failed" in (result.error or "")


@pytest.mark.parametrize(
    "shape, target",
    [("simple chain", SIMPLE_CHAIN), ("loop+conditional", LOOP_CONDITIONAL_PIPELINE)],
)
def test_draft_turn_produces_a_valid_orchestration(shape: str, target: str) -> None:
    """Both target shapes come out of a turn valid, first try, unrevised."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say=f"Built a {shape}.", yaml_text=target, done=True)]
    )

    result = _run_turn(adapter)

    assert result.ok, result.error
    out = _turn_output(result)
    assert out["valid"] is True
    assert out["errors"] == []
    assert out["done"] is True
    _assert_compiles(out["yaml"])
    assert adapter.prompts_matching(REPAIR_MARKER) == []


def test_draft_turn_strips_fences_before_returning_yaml() -> None:
    """A fenced draft is cleaned by the validator, and the cleaned document —
    not the model's raw string — is what the turn hands back."""
    fenced = f"```yaml\n{SIMPLE_CHAIN}```"
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=fenced, done=True)]
    )

    result = _run_turn(adapter)

    out = _turn_output(result)
    assert "```" not in out["yaml"]
    assert out["valid"] is True
    _assert_compiles(out["yaml"])


def test_draft_turn_carries_conversation_and_draft_into_the_prompts() -> None:
    """Accumulated state reaches the model — the host's only job is to pass it."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Revised.", yaml_text=SIMPLE_CHAIN, done=False)]
    )

    _run_turn(
        adapter,
        conversation=[
            {"role": "user", "content": "It should also translate the summary."},
            {"role": "wizard", "content": "Into which language?"},
        ],
        draft="effects: []\n",
    )

    drafted = adapter.prompts_matching(DRAFT_MARKER)[0]
    assert "[user] It should also translate the summary." in drafted
    assert "[wizard] Into which language?" in drafted
    assert "effects: []" in drafted


# ── What the tools take ─────────────────────────────────────────────────────

TOOL_PARAMS_TITLE = "=== THE TOOLS THAT YOU NAMED ==="

SAVES_A_COMMIT = """\
effects:
  - type: tool
    name: last
    provider: git
    params: {args: [log, "-1"]}
  - type: tool
    name: save
    provider: fs
    params: {mode: write, path: last.txt, content: {from: prime.last.value}}
"""


def _tools_described(prompt: str) -> list[str]:
    """The tools whose parameters *prompt* has, each as its table has them."""
    if TOOL_PARAMS_TITLE not in prompt:
        return []
    section = prompt.split(TOOL_PARAMS_TITLE, 1)[1].split("\n=== ", 1)[0]
    found = re.findall(r"^(\w+): ", section, re.MULTILINE)
    for tool in found:
        assert tool_brief(tool, params_of(tool)) in section
    return found


def test_the_interpreting_step_gets_every_tool_with_its_purpose() -> None:
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)]
    )

    _run_turn(adapter)

    (prompt,) = adapter.prompts_matching(INTERPRET_MARKER)
    purposes = _prime_section("TOOLS BY PURPOSE").split("\n", 1)[1].strip()
    assert purposes in prompt


def test_the_draft_gets_the_params_of_the_tools_that_were_named() -> None:
    """Of those alone, and none for a name that no tool has."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=SAVES_A_COMMIT, done=True)]
    )
    adapter.replies[INTERPRET_MARKER] = [_interpretation(tools=("git", "commits", "fs"))]

    result = _run_turn(adapter)

    assert result.ok, result.error
    (prompt,) = adapter.prompts_matching(DRAFT_MARKER)
    assert _tools_described(prompt) == ["fs", "git"]


def test_the_draft_gets_the_params_of_eight_tools_at_most() -> None:
    named = ("git", "fs", "csv", "json", "http", "pandoc", "ocr", "xml", "slack", "notion")
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)]
    )
    adapter.replies[INTERPRET_MARKER] = [_interpretation(tools=named)]

    result = _run_turn(adapter)

    assert result.ok, result.error
    (prompt,) = adapter.prompts_matching(DRAFT_MARKER)
    assert set(_tools_described(prompt)) == set(named[:8])


def test_a_turn_without_tools_has_no_word_of_them() -> None:
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)]
    )

    _run_turn(adapter)

    (prompt,) = adapter.prompts_matching(DRAFT_MARKER)
    assert TOOL_PARAMS_TITLE not in prompt


@pytest.mark.parametrize("always_draft", [True, False])
def test_the_tools_of_an_earlier_draft_are_described_too(always_draft: bool) -> None:
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Revised.", yaml_text=SAVES_A_COMMIT, done=True)]
    )
    adapter.replies[INTERPRET_MARKER] = [_interpretation(tools=("csv",))]

    _run_turn(adapter, draft=SAVES_A_COMMIT, always_draft=always_draft)

    (prompt,) = adapter.prompts_matching(DRAFT_MARKER)
    assert _tools_described(prompt) == ["csv", "fs", "git"]


@pytest.mark.parametrize(
    "provider",
    ["provider: github", 'provider: "github"', "provider:  'github'", '"provider": "github"'],
)
def test_the_tools_of_a_draft_are_found_however_it_writes_them(provider: str) -> None:
    """And `git` isn't one of them, though the name begins with it."""
    step = f"  - {{type: tool, name: a, {provider}, params: {{mode: get_repo, repo: ada/notes}}}}\n"
    wrong = "effects:\n" + step.replace("repo:", "rpo:")
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Revised.", yaml_text=wrong, done=True)],
        repairs=[_json_turn(say="Built it.", yaml_text="effects:\n" + step, done=True)],
    )

    result = _run_turn(adapter, draft="effects:\n" + step)

    assert result.ok, result.error
    (prompt,) = adapter.prompts_matching(DRAFT_MARKER)
    assert _tools_described(prompt) == ["github"]
    (repair,) = adapter.prompts_matching(REPAIR_MARKER)
    assert _tools_described(repair) == ["github"]


def test_a_wrong_param_is_repaired_with_the_params_of_the_drafts_tools() -> None:
    """Of the ones that were named, and of those that the draft uses."""
    wrong = SAVES_A_COMMIT.replace("content:", "text:")
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=wrong, done=True)],
        repairs=[_json_turn(say="Built it.", yaml_text=SAVES_A_COMMIT, done=True)],
    )
    adapter.replies[INTERPRET_MARKER] = [_interpretation(tools=("git",))]

    result = _run_turn(adapter)

    assert result.ok, result.error
    (draft,) = adapter.prompts_matching(DRAFT_MARKER)
    assert _tools_described(draft) == ["git"]
    (repair,) = adapter.prompts_matching(REPAIR_MARKER)
    assert _tools_described(repair) == ["fs", "git"]
    assert "the tool 'fs' needs 'content', a text, in mode 'write'." in repair
    out = _turn_output(result)
    assert out["valid"] is True
    assert out["warnings"] == []


# ── The revision loop ────────────────────────────────────────────────────────


def test_invalid_draft_is_revised_not_surfaced() -> None:
    """The failing draft never reaches the host; the repair does."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=INVALID_DRAFT, done=True)],
        repairs=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)],
    )

    result = _run_turn(adapter)

    assert result.ok, result.error
    out = _turn_output(result)
    assert out["valid"] is True
    assert out["done"] is True
    assert "1_bad_name" not in out["yaml"]
    _assert_compiles(out["yaml"])

    # Exactly one repair pass, and it was told what was wrong.
    repairs = adapter.prompts_matching(REPAIR_MARKER)
    assert len(repairs) == 1
    assert "1_bad_name" in repairs[0]
    assert "effects[0].name: " in repairs[0]
    assert "template" in repairs[0]


def test_revision_loop_is_bounded_and_refuses_to_finish() -> None:
    """When every repair fails, the loop stops at max_iterations and the done
    gate stays false however emphatically the model claims otherwise."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=INVALID_DRAFT, done=True)],
        repairs=[_json_turn(say="Fixed it.", yaml_text=INVALID_DRAFT, done=True)],
    )

    result = _run_turn(adapter)

    assert result.ok, result.error
    out = _turn_output(result)
    assert len(adapter.prompts_matching(REPAIR_MARKER)) == _max_iterations()
    assert out["valid"] is False
    assert out["errors"]
    assert out["done"] is False


def test_a_draft_with_a_warning_is_repaired_like_an_invalid_one() -> None:
    """A step that reads a path no step writes is valid, and gets nothing."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=DRAFT_WITH_A_WRONG_PATH, done=True)],
        repairs=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)],
    )

    result = _run_turn(adapter)

    assert result.ok, result.error
    out = _turn_output(result)
    assert out["yaml"] == SIMPLE_CHAIN.strip()
    assert out["warnings"] == []
    assert out["valid"] is True
    assert out["done"] is True
    (repair,) = adapter.prompts_matching(REPAIR_MARKER)
    assert WRONG_PATH_WARNING in repair
    assert "a warning is something that will go" in repair


def test_a_warning_that_no_repair_removes_is_handed_over() -> None:
    """The repairs stop at the limit. The draft is valid and may be finished, and
    the turn says what is left."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=DRAFT_WITH_A_WRONG_PATH, done=True)],
        repairs=[_json_turn(say="Built it.", yaml_text=DRAFT_WITH_A_WRONG_PATH, done=True)],
    )

    result = _run_turn(adapter)

    assert result.ok, result.error
    out = _turn_output(result)
    assert len(adapter.prompts_matching(REPAIR_MARKER)) == _max_iterations() == 3
    (warning,) = out["warnings"]
    assert warning.startswith(WRONG_PATH_WARNING)
    assert out["errors"] == []
    assert out["valid"] is True
    assert out["done"] is True


FAILED_CALL = "The model couldn't be asked for a repair: "


@dataclass
class NetworkDownForRepairs(ScriptedAdapter):
    """Every call for a repair fails."""

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        reply = super().generate(model=model, prompt=prompt, timeout_seconds=timeout_seconds)
        if REPAIR_MARKER in prompt:
            raise RuntimeError("the network is down")
        return reply


@pytest.mark.parametrize("draft", [DRAFT_WITH_A_WRONG_PATH, INVALID_DRAFT])
def test_a_failed_call_for_a_repair_is_told_and_loses_no_draft(draft: str) -> None:
    """A valid draft stays valid, and gets a warning; an invalid one an error."""
    scripted = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=draft, done=True)], repairs=["never read"]
    )
    adapter = NetworkDownForRepairs(replies=scripted.replies)

    result = _run_turn(adapter)

    assert result.ok, result.error
    assert len(adapter.prompts_matching(REPAIR_MARKER)) == 1
    out = _turn_output(result)
    assert out["say"] == "Built it."
    assert out["yaml"] == draft.strip()
    is_valid = draft == DRAFT_WITH_A_WRONG_PATH
    assert out["valid"] is out["done"] is is_valid
    told, untold = ("warnings", "errors") if is_valid else ("errors", "warnings")
    failed_call, *own = out[told]
    assert failed_call.startswith(FAILED_CALL)
    assert "the network is down" in failed_call
    assert own == ValidateYamlPlugin().execute(params={"yaml": draft}).value[told] != []
    assert out[untold] == []


@pytest.mark.parametrize(
    ("drafts", "handed_over"),
    [
        pytest.param(
            [DRAFT_WITH_A_WRONG_PATH, INVALID_DRAFT, INVALID_DRAFT, INVALID_DRAFT],
            0,
            id="every repair is invalid",
        ),
        pytest.param(
            [DRAFT_WITH_A_WRONG_PATH, "# 2\n" + DRAFT_WITH_A_WRONG_PATH, INVALID_DRAFT, ""],
            1,
            id="the last two are invalid",
        ),
        pytest.param(
            [INVALID_DRAFT, DRAFT_WITH_A_WRONG_PATH, INVALID_DRAFT, INVALID_DRAFT],
            1,
            id="only a repair is valid",
        ),
        pytest.param(
            [DRAFT_WITH_A_WRONG_PATH, DRAFT_WITH_TWO_WARNINGS, DRAFT_WITH_TWO_WARNINGS, DRAFT_WITH_TWO_WARNINGS],
            0,
            id="the repairs have more warnings",
        ),
        pytest.param(
            [DRAFT_WITH_TWO_WARNINGS, DRAFT_WITH_A_WRONG_PATH, DRAFT_WITH_TWO_WARNINGS, INVALID_DRAFT],
            1,
            id="the fewest warnings are in the middle",
        ),
        pytest.param(
            [DRAFT_WITH_A_WRONG_PATH, *(f"# {n}\n" + DRAFT_WITH_A_WRONG_PATH for n in (2, 3, 4))],
            3,
            id="of equals the last",
        ),
    ],
)
def test_a_repair_never_makes_the_draft_worse(drafts: list[str], handed_over: int) -> None:
    """The turn hands over the valid draft with the fewest warnings, with what
    the wizard said of that one."""
    first, *repairs = [
        _json_turn(say=f"Draft {number}.", yaml_text=text, done=number == handed_over)
        for number, text in enumerate(drafts)
    ]
    adapter = _drafting_adapter(drafts=[first], repairs=repairs)

    result = _run_turn(adapter)

    assert result.ok, result.error
    assert len(adapter.prompts_matching(REPAIR_MARKER)) == 3
    out = _turn_output(result)
    assert out["say"] == f"Draft {handed_over}."
    assert out["yaml"] == drafts[handed_over].strip()
    (warning,) = out["warnings"]
    assert warning.startswith(WRONG_PATH_WARNING)
    assert out["errors"] == []
    assert out["valid"] is True
    assert out["done"] is True


def test_empty_yaml_counts_as_invalid_and_triggers_revision() -> None:
    """A draft turn that produces no YAML is a defect the loop repairs, not a
    result the host has to detect."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Here you go.", yaml_text="", done=True)],
        repairs=[_json_turn(say="Here you go.", yaml_text=SIMPLE_CHAIN, done=True)],
    )

    result = _run_turn(adapter)

    out = _turn_output(result)
    assert out["valid"] is True
    assert out["done"] is True
    assert len(adapter.prompts_matching(REPAIR_MARKER)) == 1


def test_done_gate_is_false_when_the_model_is_not_finished() -> None:
    """A valid draft the model calls unfinished keeps the conversation open."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="First pass.", yaml_text=SIMPLE_CHAIN, done=False)]
    )

    result = _run_turn(adapter)

    out = _turn_output(result)
    assert out["valid"] is True
    assert out["done"] is False


def test_always_draft_turn_drafts_without_asking_the_model() -> None:
    """`always_draft: true` (what `cof gen` passes) rules the question branch
    out deterministically: no ask-or-draft prompt is sent, even with a
    scripted "yes" waiting for one, and the turn writes the same contract."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)]
    )
    adapter.replies[DECIDE_MARKER] = ["yes"]

    result = _run_turn(adapter, always_draft=True)

    assert result.ok, result.error
    out = _turn_output(result)
    assert out["valid"] is True
    assert out["done"] is True
    _assert_compiles(out["yaml"])
    assert adapter.prompts_matching(DECIDE_MARKER) == []
    assert adapter.prompts_matching(QUESTION_MARKER) == []


def test_always_draft_turn_still_repairs_an_invalid_draft() -> None:
    """The validate-and-repair loop runs on an always_draft turn too."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=INVALID_DRAFT, done=True)],
        repairs=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)],
    )

    result = _run_turn(adapter, always_draft=True)

    out = _turn_output(result)
    assert out["valid"] is True
    assert out["yaml"] == SIMPLE_CHAIN.strip()
    assert len(adapter.prompts_matching(REPAIR_MARKER)) == 1
    assert adapter.prompts_matching(DECIDE_MARKER) == []


def test_a_turn_without_always_draft_still_asks_the_model() -> None:
    """Left unset (a conversation's turns), the model still decides."""
    adapter = _drafting_adapter(
        drafts=[_json_turn(say="Built it.", yaml_text=SIMPLE_CHAIN, done=True)]
    )

    result = _run_turn(adapter, always_draft=False)

    assert result.ok, result.error
    assert len(adapter.prompts_matching(DECIDE_MARKER)) == 1


# ── The whole conversation ───────────────────────────────────────────────────


def test_scripted_conversation_converges_on_a_valid_orchestration() -> None:
    """The host loop, end to end: ask → draft (repaired invisibly) → finish.

    This is the demo in docs/wizard.md, executed. State accumulates between
    turns exactly as a host accumulates it — the orchestration itself is
    stateless across turns.
    """
    broken = LOOP_CONDITIONAL_PIPELINE.replace("name: sections", "name: 2_sections")
    built = (
        "Built a three-section pipeline: plan the topics, draft each in a loop, "
        "score the result, then branch on the score."
    )

    turns = [
        (
            ScriptedAdapter(
                replies={
                    INTERPRET_MARKER: [_interpretation(ready=False)],
                    DECIDE_MARKER: ["yes"],
                    QUESTION_MARKER: [
                        _json_turn(
                            say="How many sections, and what happens on a low score?",
                            yaml_text=None,
                            done=False,
                        )
                    ],
                }
            ),
            "Three sections. If the score is 7 or below, list what to fix.",
        ),
        (
            _drafting_adapter(
                drafts=[_json_turn(say=built, yaml_text=broken, done=False)],
                repairs=[
                    _json_turn(say=built, yaml_text=LOOP_CONDITIONAL_PIPELINE, done=False)
                ],
            ),
            "That's it. Ship it.",
        ),
        (
            _drafting_adapter(
                drafts=[
                    _json_turn(
                        say="Unchanged — the pipeline already covers the goal.",
                        yaml_text=LOOP_CONDITIONAL_PIPELINE,
                        done=True,
                    )
                ]
            ),
            None,
        ),
    ]

    conversation: list[dict[str, str]] = []
    draft = ""
    goal = "Draft three sections about a brief, score them, and branch on the score."
    finished = False

    for adapter, reply in turns:
        result = _run_turn(
            adapter, goal=goal, conversation=list(conversation), draft=draft
        )
        assert result.ok, result.error
        out = _turn_output(result)

        if out["yaml"]:
            draft = out["yaml"]
            assert out["valid"] is True
        conversation.append({"role": "wizard", "content": out["say"]})
        if out["done"]:
            finished = True
            break
        if reply:
            conversation.append({"role": "user", "content": reply})

    assert finished, "the conversation never reached done"
    # The invalid intermediate never became the draft the host carried forward.
    assert "2_sections" not in draft
    _assert_compiles(draft)


# ── File-level contracts ─────────────────────────────────────────────────────


def _wizard() -> dict[str, Any]:
    return yaml.safe_load(WIZARD_PATH.read_text(encoding="utf-8"))


def _ask_or_draft() -> dict[str, Any]:
    return _wizard()["effects"][0]["effects"][1]


def _model_decide() -> dict[str, Any]:
    (decide,) = _ask_or_draft()["else"]
    return decide


def _draft_branch() -> list[dict[str, Any]]:
    return _model_decide()["else"]


def _max_iterations() -> int:
    loop = next(e for e in _draft_branch() if e["type"] == "loop")
    return int(loop["max_iterations"])


def test_wizard_embeds_the_prime_verbatim() -> None:
    """The YAML stands alone, so it carries its own copy of the prime. This is
    the drift guard between that copy and core.primes."""
    used = [
        effect["inputs"]["wizard_prime"]
        for effect in _walk_prompts(_wizard())
        if effect.get("inputs", {}).get("wizard_prime")
    ]
    assert used, "no prompt injects wizard_prime"
    for text in used:
        assert text == WIZARD_PRIME_V1


def test_prime_is_injected_unescaped() -> None:
    """A double-stache would HTML-escape the cheat-sheet's quotes and angle
    brackets into nonsense — every injection must be a triple-stache."""
    for effect in _walk_prompts(_wizard()):
        if effect.get("inputs", {}).get("wizard_prime"):
            assert "{{{wizard_prime}}}" in effect["template"]


def test_yaml_bearing_state_paths_are_injected_unescaped() -> None:
    """Same trap, higher stakes: an escaped draft can never parse."""
    text = WIZARD_PATH.read_text(encoding="utf-8")
    for path in (
        "prime.turn.decide.respond.value.yaml",
        "prime.turn.decide.check.value.yaml",
        "prime.turn.decide.check.value.errors",
        "prime.turn.decide.check.value.warnings",
    ):
        uses = re.findall(r"\{{2,3}" + re.escape(path) + r"\}{2,3}", text)
        assert uses, f"{path} is never interpolated"
        for use in uses:
            assert use.startswith("{{{"), f"{path} is interpolated escaped: {use}"


def test_revision_loop_is_unnamed_so_its_condition_can_see_itself() -> None:
    """A named loop buries each pass under iter_<N>, out of reach of the CEL
    condition. Naming this loop would silently make it run to max_iterations."""
    loop = next(e for e in _draft_branch() if e["type"] == "loop")
    assert "name" not in loop
    assert loop["while"]["mode"] == "cel"
    assert loop["max_iterations"] >= 1
    body_names = [e["name"] for e in loop["body"]]
    assert body_names == ["wanted", "wanted_params", "respond", "check", "kept"]


def test_done_gate_is_deterministic() -> None:
    """`done` is decided by one `cel` step over the validation result, never
    by a prompt, and the question branch's `done` is a `cel` literal false."""
    gate = _draft_branch()[-1]
    assert gate["type"] == "tool"
    assert gate["name"] == "done"
    assert gate["provider"] == "cel"
    assert "kept.value.check.ok == true" in gate["params"]["expr"]
    assert "kept.value.done == true" in gate["params"]["expr"]

    question_done = _model_decide()["then"][-1]
    assert question_done["name"] == "done"
    assert question_done["provider"] == "cel"
    assert question_done["params"] == {"expr": "false"}


def test_always_draft_runs_the_same_steps_as_the_drafting_branch() -> None:
    """`always_draft` skips the model's ask-or-draft decision, not the draft:
    the dynamic it runs holds the very steps the model decision's draft branch
    does, under the same name, so every turn-contract path is the same."""
    gate = _ask_or_draft()
    assert gate["type"] == "if"
    assert "name" not in gate, "a named gate would move every path under it"
    assert gate["if"] == {"mode": "cel", "expr": "state.input.always_draft == true"}
    (always,) = gate["then"]
    assert always["type"] == "dynamic"
    assert always["name"] == "decide"
    assert always["effects"] == _draft_branch()
    assert _model_decide()["name"] == "decide"
    assert _model_decide()["if"]["mode"] == "model"
    spec = _wizard()["interface"]["inputs"]["always_draft"]
    assert spec["type"] == "boolean"
    assert spec["default"] is False


def test_interface_outputs_match_the_manifest() -> None:
    import json

    manifest = json.loads(
        Path("src/circuitry/curation/manifest.json").read_text(encoding="utf-8")
    )
    entry = next(e for e in manifest["entries"] if e["name"] == "agents/wizard")
    declared = _wizard()["interface"]["outputs"]

    assert set(entry["outputs"]) == set(declared)
    for name, spec in entry["outputs"].items():
        assert spec["path"] == declared[name]["path"]
    assert set(entry["inputs"]) == set(_wizard()["interface"]["inputs"])


def _walk_prompts(node: Any) -> list[dict[str, Any]]:
    """Every prompt effect in the tree, at any depth."""
    found: list[dict[str, Any]] = []
    if isinstance(node, dict):
        if node.get("type") == "prompt":
            found.append(node)
        for key in ("effects", "then", "else", "body"):
            found.extend(_walk_prompts(node.get(key)))
    elif isinstance(node, list):
        for item in node:
            found.extend(_walk_prompts(item))
    return found


# ── WIZARD_PRIME covers the schema surface ───────────────────────────────────


def _schema() -> dict[str, Any]:
    import json

    return json.loads(
        Path("src/circuitry/schema/orchestration.schema.json").read_text(
            encoding="utf-8"
        )
    )


def test_prime_documents_every_effect_type() -> None:
    """Every type the schema accepts is taught — except the deprecated aliases,
    which the schema still parses and the prime deliberately does not teach."""
    defs = _schema()["$defs"]
    types = defs["EffectDef"]["else"]["else"]["else"]["else"]["else"]["else"]["else"][
        "else"
    ]["else"]["properties"]["type"]["enum"]
    for effect_type in types:
        if effect_type in DEPRECATED_EFFECT_TYPE_ALIASES:
            continue
        assert f" {effect_type} " in WIZARD_PRIME_V1 or f"{effect_type} —" in (
            WIZARD_PRIME_V1
        ), f"WIZARD_PRIME does not document effect type {effect_type!r}"


def test_prime_teaches_one_spelling_per_construct() -> None:
    """Issue #89: aliases still parse, but nothing the corpus reads spells them
    — a prime that names both spellings dilutes the training signal."""
    spellings = [f"type: {alias}" for alias in DEPRECATED_EFFECT_TYPE_ALIASES]
    spellings += [f"flow: {alias}" for alias in DEPRECATED_FLOW_ALIASES]
    spellings += list(DEPRECATED_FLOW_ALIASES)  # cot/tot are not English words
    for spelling in spellings:
        assert spelling not in WIZARD_PRIME_V1, (
            f"WIZARD_PRIME still teaches the deprecated spelling {spelling!r}"
        )


def test_prime_documents_the_naming_rule_and_reserved_names() -> None:
    pattern = _schema()["$defs"]["NamePattern"]["allOf"][0]["pattern"]
    assert pattern in WIZARD_PRIME_V1
    assert "iter_" in WIZARD_PRIME_V1


def test_prime_documents_prompt_types_and_flows() -> None:
    defs = _schema()["$defs"]
    for prompt_type in defs["PromptEffect"]["properties"]["prompt_type"]["enum"]:
        assert prompt_type in WIZARD_PRIME_V1
    canonical_flows = [
        flow
        for flow in defs["FlowModel"]["enum"]
        if flow not in DEPRECATED_FLOW_ALIASES
    ]
    assert canonical_flows == ["chain", "tree"]
    for flow in canonical_flows:
        assert flow in WIZARD_PRIME_V1
    for policy in defs["OnErrorLoop"]["enum"]:
        assert policy in WIZARD_PRIME_V1


def test_prime_documents_the_interface_block() -> None:
    interface = _schema()["properties"]["interface"]["properties"]
    assert "interface:" in WIZARD_PRIME_V1
    for key in interface:
        assert f"{key}:" in WIZARD_PRIME_V1
    assert "path:" in WIZARD_PRIME_V1


def _prime_section(title: str) -> str:
    start = WIZARD_PRIME_V1.index(f"=== {title} ===")
    end = WIZARD_PRIME_V1.find("\n=== ", start + 1)
    return WIZARD_PRIME_V1[start : end if end != -1 else None]


def test_prime_lists_every_top_level_key_a_document_writes() -> None:
    """Every top-level key the schema knows has a row in TOP-LEVEL KEYS —
    `name:`, `description:` and `finally:` included (#916)."""
    section = _prime_section("TOP-LEVEL KEYS")
    for key in _schema()["properties"]:
        assert f"\n{key}:" in section, f"TOP-LEVEL KEYS has no row for {key!r}"


def test_prime_teaches_the_whole_cel_language() -> None:
    """CEL is the whole language, not a list of operators (#916): the CEL
    section names the constructs the reference's table does."""
    section = _prime_section("CEL")
    assert "whole CEL language" in section
    for construct in (
        "? ",
        "has(",
        ".all(",
        "exists",
        "exists_one",
        "map",
        "filter",
        "size(",
        "int(",
        "double(",
        "string(",
        "matches(",
        "startsWith(",
        "contains",
        "endsWith",
        " in [",
    ):
        assert construct in section, f"the CEL section never shows {construct!r}"
    assert "Nothing else" not in section


def test_prime_teaches_expect_retries_and_label() -> None:
    """The keys effects share, with the effects the schema allows them on."""
    section = _prime_section("KEYS SHARED BY EFFECTS")
    defs = _schema()["$defs"]
    for field_name in defs["RetryPolicyDef"]["properties"]:
        assert field_name in section
    _, expectation = defs["ExpectDef"]["oneOf"]
    for mode in expectation["properties"]["mode"]["enum"]:
        assert f"mode: {mode}" in section or mode.upper() in section
    with_expect = {
        name for name, spec in defs.items() if "expect" in spec.get("properties", {})
    }
    assert with_expect == {"ToolEffect", "UseEffect"}
    assert "expect:  tool and use." in section
    without_label = {
        name
        for name, spec in defs.items()
        if name.endswith("Effect") and "label" not in spec.get("properties", {})
    }
    assert without_label == {"ReportEffect"}
    assert "Any effect except report" in section


def test_prime_teaches_what_each_condition_mode_needs() -> None:
    """In the `if` primitive; the `loop` one says a `while` is the same."""
    section = _prime_section("THE NINE PRIMITIVES")
    section = section[section.index("\n3) if ") : section.index("\n4) loop ")]
    condition = _schema()["$defs"]["ConditionDef"]
    for mode in condition["properties"]["mode"]["enum"]:
        assert f"mode: {mode} needs" in section, mode
    for rule in condition["allOf"]:
        for key in rule["then"]["required"]:
            assert f"`{key}`" in section, key


def test_prime_examples_name_current_models() -> None:
    """A model id the prime shows is one a reader can still use."""
    assert "claude-sonnet-5-5" in WIZARD_PRIME_V1
    for stale in ("claude-haiku-20240307", "gpt-4o", "llama3"):
        assert stale not in WIZARD_PRIME_V1


def _tool_params_lines() -> tuple[list[str], str]:
    """TOOL PARAMS' rows, and the text after them about the tools that only run
    the program of their name."""
    section = _prime_section("TOOL PARAMS")
    rows, rest = section.split("\nThese run the program of their name", 1)
    lines = rows.splitlines()
    first = next(i for i, line in enumerate(lines) if line.startswith("cel "))
    return lines[first:], rest


def _prime_tool_rows() -> dict[str, str]:
    """TOOL PARAMS' rows: provider name -> the text after it, a
    continuation line (indented) joined onto its row."""
    rows: dict[str, str] = {}
    last = ""
    for line in _tool_params_lines()[0]:
        if line.startswith(" "):
            rows[last] += " " + line.strip()
            continue
        last, _, rest = line.partition(" ")
        rows[last] = rest.strip()
    return rows


def _prime_program_tools() -> list[str]:
    """The tools that TOOL PARAMS says run the program of their name."""
    listed = _tool_params_lines()[1].split("(its output):", 1)[1].split(".", 1)[0]
    return [name.strip() for name in listed.split(",")]


def test_prime_says_once_where_secrets_come_from() -> None:
    """A param that is a secret comes from an input; a token isn't a param."""
    text = " ".join(_prime_section("TOOL PARAMS").split())
    assert (
        "Tokens come from the environment, other secrets (password, webhook_url) from "
        "inputs, never the file."
    ) in text
    assert text.count("from inputs") == text.count("environment") == 1


def test_prime_names_every_tool_with_its_purpose() -> None:
    """TOOLS BY PURPOSE has each built-in tool once, and no other, nor one under
    its old name: its entries are what `scripts/generate-guidebook-appendices.py` writes."""
    from circuitry.plugins.factory import PLUGIN_REGISTRY
    from circuitry.plugins.tool_params import params_of

    named: list[str] = []
    for line in re.sub(r"\n  ", " ", _prime_section("TOOLS BY PURPOSE")).splitlines():
        if ": " in line:
            entries = line.split(": ", 1)[1].rstrip(".").split("; ")
            named += [entry.split(" ", 1)[0] for entry in entries]
    assert sorted(named) == sorted(
        name for name in PLUGIN_REGISTRY if not params_of(name).old_name_of
    )


def test_prime_prefers_a_tool_over_a_shell_command() -> None:
    section = _prime_section("TOOLS")
    assert "Prefer a tool of this list over a `shell` command" in section
    assert "only when the human names one" not in WIZARD_PRIME_V1


def test_prime_program_tools_are_the_ones_that_only_run_a_program() -> None:
    """The tools under one row of params have exactly those params."""
    from circuitry.plugins import build_plugin
    from circuitry.plugins._subprocess import GenericSubprocessTool
    from circuitry.plugins.factory import PLUGIN_REGISTRY

    plain = [
        name
        for name in PLUGIN_REGISTRY
        if type(build_plugin(plugin_name=name, runtime={})) is GenericSubprocessTool
    ]
    assert sorted(_prime_program_tools()) == sorted(plain)
    assert not set(plain) & set(_prime_tool_rows())


def test_prime_has_the_params_of_the_tools_people_need_most() -> None:
    listed = {*_prime_tool_rows(), *_prime_program_tools()}
    needed = (
        "http slack pdf_extract pdf_render git gh sql notion gcalendar gdrive "
        "jira linear discord s3 xml pandoc ffmpeg agent ripgrep"
    )
    assert set(needed.split()) <= listed


def test_prime_tool_params_are_ones_each_plugin_reads() -> None:
    """Each param a TOOL PARAMS row names, and each `mode:`/`parse:`
    value it lists, is a string literal in that plugin's own module."""
    import importlib
    import inspect

    modules = {"mcp": "mcp_client", "s3": "s3_tool"}
    for provider, text in _prime_tool_rows().items():
        module = importlib.import_module(
            f"circuitry.plugins.{modules.get(provider, provider)}"
        )
        source = inspect.getsource(module)
        params_text = text.replace(" with %(name)s placeholders", "")
        while "(" in params_text:
            params_text = re.sub(r"\([^()]*\)", "", params_text)
        # A sentence after the params, or one that names the mode they are for.
        params_text = re.sub(r"\. [A-Z].*", "", params_text)
        params_text = params_text.replace(". create_page:", ",")
        for piece in re.split(r",| and ", params_text):
            named = piece.strip()
            if not named:
                continue
            param, _, values = named.lstrip("*").partition(":")
            assert re.fullmatch(r"[a-z_]+", param.strip()), f"{provider}: {piece!r}"
            assert f'"{param.strip()}"' in source, (
                f"{provider}: the prime names param {param!r}"
            )
            for value in filter(None, values.strip().split("|")):
                assert f'"{value}"' in source, (
                    f"{provider}: the prime names {param.strip()} value {value!r}"
                )


def test_prime_bounds_every_loop_that_nothing_else_does() -> None:
    section = _prime_section("THE NINE PRIMITIVES")
    loop = section[section.index("\n4) loop ") : section.index("\n5) tool ")]
    assert "EVERY `while` loop gets a max_iterations" in loop
    assert "an `each` loop over a list whose length somebody else decides" in loop


def test_prime_teaches_allow_tools_where_the_schema_has_it() -> None:
    section = _prime_section("THE NINE PRIMITIVES")
    use = section[section.index("\n6) use ") : section.index("\n7) reflector ")]
    reflector = section[section.index("\n7) reflector ") : section.index("\n8) yield ")]
    having = {
        name
        for name, spec in _schema()["$defs"].items()
        if "allow_tools" in spec.get("properties", {})
    }
    assert having == {"UseEffect", "ReflectorEffect"}
    assert "allow_tools" in use
    assert "allow_tools: [web_fetch]. The default is none." in reflector
    assert "`ask` always has to be named there" in " ".join(reflector.split())


ASK_CASE = Path("tests/conformance/cases/wizard-rules-ask-loop/orchestration.yml")


def _ask_example() -> str:
    """The document in ASKING A PERSON, as a file has it."""
    section = _prime_section("ASKING A PERSON")
    example = section.split("Until the person is content:\n", 1)[1].split("\n- ", 1)[0]
    return "".join(f"{line.removeprefix('  ')}\n" for line in example.splitlines())


def _run_text(text: str, tmp_path: Path, **request: Any) -> RunResult:
    document = tmp_path / "doc.yml"
    document.write_text(text, encoding="utf-8")
    return run(
        RunRequest(
            orchestration_path=document,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=CircuitryConfig(default_adapter="scripted", default_model="test"),
            skip_preflight=True,
            **request,
        )
    )


def test_prime_no_longer_says_that_a_run_cannot_ask() -> None:
    assert "NOT POSSIBLE" not in WIZARD_PRIME_V1
    section = _prime_section("ASKING A PERSON")
    assert "DURING the run" in section
    assert "`default` in every field and a `countdown`" in section


def test_the_example_of_a_question_is_valid_and_runs_on_both_engines() -> None:
    """The conformance case runs the example's steps, so it has to be the same."""
    verdict = ValidateYamlPlugin().execute(params={"yaml": _ask_example()}).value
    assert (verdict["ok"], verdict["errors"], verdict["warnings"]) == (True, [], [])
    case = yaml.safe_load(ASK_CASE.read_text(encoding="utf-8"))
    assert case["effects"] == yaml.safe_load(_ask_example())["effects"]


def test_the_example_of_a_question_gives_the_answer_to_the_next_prompt(tmp_path: Path) -> None:
    adapter = ScriptedAdapter(replies={"Write a post": ["First <b>", "Second"]})
    answers = [{"what": "change", "change": "Shorter & clearer"}, {"what": "good"}]
    result = _run_text(
        _ask_example(),
        tmp_path,
        adapter=adapter,
        initial_state={"topic": "bees & hives"},
        answers={"prime.review.answer": answers},
    )
    first, second = adapter.prompts
    assert "Your last version" not in first
    assert "about bees & hives." in second
    assert "Your last version: First <b>" in second
    assert "Change this in it: Shorter & clearer" in second
    assert result.state["prime"]["post"]["value"] == "Second"


@pytest.mark.parametrize(
    ("right", "wrong"),
    [
        ("      min_iterations: 1\n", ""),
        ("'change'\"}", "'change'\", max_iterations: 50}"),
        ("state.prime.answer", "prime.answer"),
    ],
    ids=["no min_iterations", "max_iterations in while", "prime in cel"],
)
def test_prime_warns_of_what_breaks_a_loop_around_a_question(
    right: str, wrong: str, tmp_path: Path
) -> None:
    """What the `loop` primitive and CEL tell the model not to write is refused,
    or ends the loop before its first question."""
    loop = _prime_section("THE NINE PRIMITIVES")
    loop = loop[loop.index("\n4) loop ") : loop.index("\n5) tool ")]
    assert "beside it, never in it" in loop and "it needs min_iterations: 1" in loop
    right = right.removeprefix("  ")
    broken = _ask_example().replace(right, wrong)
    assert broken != _ask_example()
    if wrong:
        assert not ValidateYamlPlugin().execute(params={"yaml": broken}).value["ok"]
        return
    adapter = ScriptedAdapter(replies={})
    result = _run_text(
        broken, tmp_path, adapter=adapter, initial_state={"topic": "bees"}, no_ask=True
    )
    assert result.state["prime"]["review"]["value"]["iterations"] == 0
    assert adapter.prompts == []


def test_prime_makes_doing_nothing_the_default_before_what_cannot_be_undone() -> None:
    """A default counts without a person: with `--no-ask`, after a countdown, and in
    runs from the SDK, MCP or `cof tui`."""
    section = " ".join(_prime_section("ASKING A PERSON").split())
    assert "Before such a step the default is the option that does nothing" in section
    assert "going on as the default if that does nothing that can't be taken back" in section


def test_prime_says_which_empty_answers_a_condition_finds(tmp_path: Path) -> None:
    section = " ".join(_prime_section("ASKING A PERSON").split())
    assert "`== null` finds a text that wasn't answered, and has() doesn't" in section
    assert "size(...) == 0 finds that" in section
    fields = {
        "text": {"required": False},
        "list": {"type": "array", "options": ["a", "b"], "required": False},
    }
    form = {"type": "tool", "name": "form", "provider": "ask", "params": {"fields": fields}}
    tests = {
        "text_is_null": "state.prime.form.value.text == null",
        "has_no_text": "!has(state.prime.form.value.text)",
        "list_is_empty": "size(state.prime.form.value.list) == 0",
    }
    found = [
        {
            "type": "if", "name": name, "if": {"mode": "cel", "expr": expr},
            "then": [{"type": "yield", "name": "said", "template": "yes"}],
        }
        for name, expr in tests.items()
    ]  # fmt: skip
    result = _run_text(yaml.safe_dump({"effects": [form, *found]}), tmp_path, no_ask=True)
    said = {name: "said" in result.state["prime"][name] for name in tests}
    assert said == {"text_is_null": True, "has_no_text": False, "list_is_empty": True}


def test_the_example_of_a_json_prompt_names_every_key_of_its_schema() -> None:
    """The schema isn't in the prompt, so a template that leaves the keys to it gets
    others, and the reply is refused."""
    section = _prime_section("THE NINE PRIMITIVES")
    section = section[section.index("\n1) prompt ") : section.index("\n2) dynamic ")]
    example = section[section.index("     - type: prompt") : section.index("   Most models never see")]
    (step,) = yaml.safe_load(example)
    assert step["schema"]["required"] == ["title"]
    for key in step["schema"]["properties"]:
        assert f'"{key}": ' in step["template"]
    assert "with every key" in section


def test_prime_says_where_two_braces_change_a_text(tmp_path: Path) -> None:
    rule = " ".join(_prime_section("STATE PATHS").split())
    assert "In a tool's params and a use's inputs, two braces turn & < > and quotes into HTML" in rule
    text = "a < b & c"
    steps = [
        {"type": "yield", "name": "shown", "template": "{{input.text}}"},
        *(
            {
                "type": "tool", "name": name, "provider": "json",
                "params": {"mode": "stringify", "input": value},
            }
            for name, value in {
                "two": "{{input.text}}", "three": "{{{input.text}}}", "given": {"from": "input.text"},
            }.items()
        ),
    ]  # fmt: skip
    result = _run_text(yaml.safe_dump({"effects": steps}), tmp_path, initial_state={"text": text})
    values = {name: result.state["prime"][name]["value"] for name in ("shown", "two", "three", "given")}
    kept = json.dumps(text)
    assert values == {"shown": text, "two": '"a &lt; b &amp; c"', "three": kept, "given": kept}


def test_prime_shows_a_way_on_after_a_step_that_failed(tmp_path: Path) -> None:
    """HOUSE STYLE's expression takes the place of a value that a skipped step hasn't."""
    house_style = _prime_section("HOUSE STYLE")
    (way_on,) = re.findall(r'^  "(has\(state\.prime\.look\..*)"$', house_style, re.MULTILINE)
    look = {
        "type": "tool", "name": "look", "provider": "json", "params": {"input": "{"},
        "on_error": "skip",
    }  # fmt: skip
    found = {"type": "tool", "name": "found", "provider": "cel", "params": {"expr": way_on}}
    result = _run_text(yaml.safe_dump({"effects": [look, found]}), tmp_path)
    assert result.state["prime"]["found"]["value"] == []


def test_prime_forbids_fences_and_multiple_documents() -> None:
    assert "NO markdown fences" in WIZARD_PRIME_V1
    assert "ONE YAML document" in WIZARD_PRIME_V1


def test_composing_prompts_example_passes_the_wizards_own_validator() -> None:
    """The prime's COMPOSING PROMPTS section teaches `prompts:`/`{{> name}}`
    with a worked example (#405) -- it only ever passed by hand-trace; this
    runs that exact snippet through the same `validate_yaml` tool the
    wizard itself calls on every draft.
    """
    start = WIZARD_PRIME_V1.index("=== COMPOSING PROMPTS ===")
    end = WIZARD_PRIME_V1.index("=== STATE PATHS ===")
    section = WIZARD_PRIME_V1[start:end]
    match = re.search(r"^( *)prompts:\n(?:\1.*\n)*", section, re.MULTILINE)
    assert match, "COMPOSING PROMPTS no longer has a 'prompts:' example to extract"
    indent = match.group(1)
    snippet = "\n".join(
        line.removeprefix(indent)
        for line in match.group(0).splitlines()
    )

    verdict = ValidateYamlPlugin().execute(params={"yaml": snippet}).value
    assert verdict["ok"] is True, verdict["errors"]
