"""The ``learn/`` and ``patterns/`` curation files run and write the values
their headers name (issue #917).

Each test runs one bundled file end to end through ``run_orchestration``
with the ``scripted`` adapter, whose replies are keyed by the calling
effect's state path: a model call the file isn't meant to make fails the
run, and a reply the file was meant to use but didn't is left over. The
assertions read the run's final state.
"""

from __future__ import annotations

import json
import sys
import types
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, ClassVar

import pytest
import yaml

from circuitry.adapters.base import GenerateOptions, GenerateResult
from circuitry.adapters.cyberdiner import CyberdinerAdapter
from circuitry.adapters.scripted import ScriptedAdapter
from circuitry.api import run_orchestration
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.effect_identity import current_call_path

CURATION_DIR = Path("src/circuitry/curation").resolve()
LEARN_DIR = CURATION_DIR / "learn"


@dataclass
class _RecordingScriptedAdapter(ScriptedAdapter):
    """The ``scripted`` adapter, also recording each prompt by its call path."""

    prompts: dict[str, list[str]] = field(default_factory=dict)

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int = 120,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        self.prompts.setdefault(str(current_call_path()), []).append(prompt)
        return super().generate(
            model=model, prompt=prompt, timeout_seconds=timeout_seconds, options=options
        )


def _run(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    name: str,
    *,
    inputs: dict[str, Any] | None = None,
    replies: dict[str, list[dict[str, Any]]] | None = None,
    dry_run: bool = False,
    folder: str = "learn",
) -> tuple[dict[str, Any], dict[str, list[str]]]:
    """Run ``<folder>/<name>.yml``; return its final state and the prompts
    it sent, keyed by call path."""
    monkeypatch.chdir(tmp_path)
    replies_file = tmp_path / "scripted-replies.yaml"
    replies_file.write_text(yaml.safe_dump(replies or {}), encoding="utf-8")
    adapter = _RecordingScriptedAdapter(replies_file=str(replies_file))
    result = run_orchestration(
        orchestration_path=CURATION_DIR / folder / f"{name}.yml",
        state={"input": inputs or {}},
        out_path=tmp_path / "out.json",
        adapter=adapter,
        raise_on_error=False,
        dry_run=dry_run,
    )
    assert result.ok, result.error
    assert adapter.leftover_replies() == {}
    return result.state, adapter.prompts


def test_cel_showcase_takes_each_branch_with_no_model_call(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "cel_showcase",
        inputs={"role": "admin", "scores": [10, 0, 95], "tier": "pro"},
    )
    prime = state["prime"]
    assert prompts == {}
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


@pytest.mark.parametrize("role, greeting", [
    ("admin", "Welcome, administrator! You have full system access."),
    ("user", "Welcome! You have standard access."),
])
def test_conditional_greets_by_the_role_input(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, role: str, greeting: str
) -> None:
    state, _ = _run(
        tmp_path,
        monkeypatch,
        "conditional",
        inputs={"role": role, "request": "What is a vector clock?"},
        replies={"prime.review": [{"text": "No."}], "prime.review.reply": [{"text": "AN ANSWER"}]},
    )
    prime = state["prime"]
    assert prime["access"]["greeting"]["value"] == greeting


def test_conditional_model_mode_if_holds_a_data_changing_request(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    request = 'Delete "stale" accounts & their logs'
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "conditional",
        inputs={"role": "user", "request": request},
        replies={"prime.review": [{"text": "Yes."}]},
    )
    prime = state["prime"]
    # The model-mode condition is the only model call, and the request
    # reaches it unescaped.
    assert list(prompts) == ["prime.review"]
    assert request in prompts["prime.review"][0]
    assert prime["review"]["meta"]["answer"] == "Yes."
    assert prime["review"]["reply"]["value"] == (
        "This request changes stored data, so it waits for a second person's approval: " + request
    )


def test_conditional_model_mode_if_answers_a_read_only_request(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "conditional",
        inputs={"role": "user", "request": "What is a vector clock?"},
        replies={"prime.review": [{"text": "No."}], "prime.review.reply": [{"text": "AN ANSWER"}]},
    )
    prime = state["prime"]
    assert prompts["prime.review.reply"] == [
        "Answer this request in two sentences: What is a vector clock?"
    ]
    assert prime["review"]["reply"]["value"] == "AN ANSWER"


def _plan(done: bool, name: str) -> dict[str, Any]:
    return {
        "text": yaml.safe_dump(
            {"done": done, "effects": [{"type": "prompt", "name": name, "template": "Write it."}]}
        )
    }


def test_reflector_plans_from_the_goal_input_and_stops_at_max_iterations(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    goal = 'Write a "short" guide & checklist.'
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "reflector",
        inputs={"goal": goal},
        # Neither plan says done, so only max_iterations (2) ends the
        # reflector; a third planning call would find no reply.
        replies={
            "prime.plan.inner.propose_steps": [_plan(False, "outline"), _plan(False, "draft")],
            "prime.plan.generated.iter_0.outline": [{"text": "OUTLINE"}],
            "prime.plan.generated.iter_1.draft": [{"text": "DRAFT"}],
        },
    )
    prime = state["prime"]
    assert prime["goal"]["value"] == goal
    planning = prompts["prime.plan.inner.propose_steps"]
    assert len(planning) == 2
    # The built-in planning prompt carries the yield's goal, then the
    # file's own template last.
    assert f"Goal:\n{goal}\n" in planning[0]
    assert planning[0].endswith("Follow the OUTPUT SHAPE and HARD RULES above.\nWrite the plan now.\n")
    assert prime["plan"]["generated"]["iter_0"]["outline"]["value"] == "OUTLINE"
    assert prime["plan"]["generated"]["iter_1"]["draft"]["value"] == "DRAFT"
    assert [rec["done"] for rec in prime["plan"]["meta"]["iterations"]] == [False, False]


def test_loop_collects_each_and_while_passes_with_their_labels(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "loop",
        inputs={"languages": ["Python", "Rust", "Go"]},
        replies={
            "prime.explain.iter_0.summary": [{"text": "S-PYTHON"}],
            "prime.explain.iter_1.summary": [{"text": "S-RUST"}],
            "prime.explain.iter_2.summary": [{"text": "S-GO"}],
            "prime.tagline.iter_0.draft": [{"text": "Three languages & one long course"}],
            "prime.tagline.iter_1.draft": [{"text": "Three languages, one course"}],
            "prime.tagline.iter_2.draft": [{"text": "Three, one"}],
        },
    )
    prime = state["prime"]
    explain, tagline = prime["explain"], prime["tagline"]
    assert prompts["prime.explain.iter_1.summary"] == [
        "Explain the programming language Rust in one sentence."
    ]
    assert explain["collected"]["value"] == ["S-PYTHON", "S-RUST", "S-GO"]
    assert explain["meta"]["pass_labels"] == ["Python", "Rust", "Go"]

    # state.iter.count < 3 ran exactly three passes (no reply is left over),
    # and each pass after the first read the one before it.
    assert tagline["value"]["iterations"] == 3
    assert tagline["value"]["termination"] == {"reason": "condition_false"}
    assert tagline["collected"]["value"] == [
        "Three languages & one long course",
        "Three languages, one course",
        "Three, one",
    ]
    assert tagline["meta"]["pass_labels"] == ["draft 0", "draft 1", "draft 2"]
    assert "shorter than" not in prompts["prime.tagline.iter_0.draft"][0]
    assert prompts["prime.tagline.iter_2.draft"][0].endswith(
        "Make it shorter than this one: Three languages, one course\n"
    )
    assert tagline["last"]["draft"]["value"] == "Three, one"


def test_hello_greets_the_name_and_labels_the_run_with_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "hello",
        inputs={"name": "World"},
        replies={"prime.greet": [{"text": "HELLO"}]},
    )
    assert state["runtime"]["last_run"]["label"] == "hello World"
    assert prompts == {"prime.greet": ["Say hello to World in a creative way."]}
    assert state["prime"]["greet"]["value"] == "HELLO"


def test_prompt_parses_each_reply_into_its_prompt_type(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "prompt",
        replies={
            "prime.greeting": [{"text": "Circuitry runs orchestrations."}],
            "prime.entities": [{"text": '{"words": ["fox", "dog"]}'}],
            "prime.word_count": [{"text": "3"}],
            "prime.is_short": [{"text": "yes"}],
        },
    )
    assert state["runtime"]["last_run"]["label"] == "prompt"
    prime = state["prime"]
    assert prime["greeting"]["value"] == "Circuitry runs orchestrations."
    assert prime["entities"]["value"] == {"words": ["fox", "dog"]}
    assert prime["word_count"]["value"] == 3
    assert prime["is_short"]["value"] is True
    assert prompts["prime.word_count"][0].endswith(": Circuitry runs orchestrations.")


def test_cyberdiner_hello_labels_its_run_in_a_dry_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def no_network(*args: Any, **kwargs: Any) -> GenerateResult:
        raise AssertionError("a dry run makes no model call")

    monkeypatch.setattr(CyberdinerAdapter, "generate", no_network)
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "cyberdiner_hello",
        inputs={"question": "What is cybernetics?"},
        dry_run=True,
    )
    assert prompts == {}
    assert state["runtime"]["last_run"]["label"] == "cyberdiner_hello"
    assert state["prime"]["ask"]["meta"]["dry_run"] is True


class _InMemorySurreal:
    """A ``surrealdb.Surreal`` stand-in keeping records in memory, shared by
    every connection the run opens."""

    records: ClassVar[dict[str, dict[str, Any]]] = {}
    #: Applied to the record ``select`` returns, to show a mismatch.
    on_select: ClassVar[dict[str, Any]] = {}

    def __init__(self, url: str) -> None:
        del url

    def signin(self, creds: dict[str, str]) -> None:
        del creds

    def use(self, namespace: str, database: str) -> None:
        del namespace, database

    def create(self, table: str, data: dict[str, Any]) -> dict[str, Any]:
        record = {"id": f"{table}:1", **data}
        type(self).records[record["id"]] = record
        return dict(record)

    def select(self, target: str) -> list[dict[str, Any]]:
        return [{**type(self).records[target], **type(self).on_select}]

    def close(self) -> None:
        pass


@pytest.mark.parametrize("on_select, agrees", [({}, True), ({"score": "11"}, False)])
def test_surrealdb_roundtrip_checks_the_record_with_one_cel_step(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    on_select: dict[str, Any],
    agrees: bool,
) -> None:
    module = types.ModuleType("surrealdb")
    module.Surreal = _InMemorySurreal  # type: ignore[attr-defined]
    monkeypatch.setitem(sys.modules, "surrealdb", module)
    monkeypatch.setattr(_InMemorySurreal, "records", {})
    monkeypatch.setattr(_InMemorySurreal, "on_select", on_select)
    monkeypatch.setenv("SURREAL_USER", "root")
    monkeypatch.setenv("SURREAL_PASS", "root")
    monkeypatch.delenv("SURREAL_TOKEN", raising=False)
    monkeypatch.chdir(tmp_path)

    config = CircuitryConfig(
        runtime={
            "plugins": {
                "surrealdb": {"url": "ws://127.0.0.1:8000", "namespace": "ns", "database": "db"}
            }
        }
    )
    result = run(
        RunRequest(
            orchestration_path=LEARN_DIR / "surrealdb_roundtrip.yml",
            state_path=None,
            out_path=tmp_path / "out.json",
            dry_run=False,
            validate_only=False,
            initial_state={"input": {"name": "Ada & Co", "score": "10"}},
            config=config,
            skip_preflight=True,
        )
    )
    assert result.ok, result.error
    # `{from: ...}` stores the input as typed; `{{input.name}}` would store
    # "Ada &amp; Co".
    assert _InMemorySurreal.records == {
        "circuitry_roundtrip:1": {
            "id": "circuitry_roundtrip:1",
            "name": "Ada & Co",
            "score": "10",
        }
    }
    assert result.state["prime"]["result"]["value"] is agrees


def test_classify_then_route_answers_on_the_chosen_branch(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    query = 'What\'s the difference between "dynamic" & reflector?'
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "classify_then_route",
        folder="patterns",
        inputs={"query": query},
        replies={
            "prime.triage.classify": [{"text": '{"label": "comparison", "confidence": 0.9}'}],
            "prime.answer.response": [{"text": "THE CONTRAST"}],
        },
    )
    prime = state["prime"]
    # {from: input.query} hands the classifier the query as typed, with no
    # HTML escaping of its quotes and ampersand.
    assert prompts["prime.triage.classify"][0].endswith(f"Content:\n{query}\n")
    assert prime["triage"]["value"] == {"label": "comparison", "confidence": 0.9}
    assert prompts["prime.answer.response"][0].startswith("Compare the two concepts")
    assert prime["answer"]["response"]["value"] == "THE CONTRAST"


def test_classify_then_route_asks_to_rephrase_when_confidence_is_low(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "classify_then_route",
        folder="patterns",
        inputs={"query": "dynamic reflector"},
        replies={
            "prime.triage.classify": [{"text": '{"label": "definition", "confidence": 0.3}'}],
        },
    )
    prime = state["prime"]
    # The classification is the only model call: no branch answers a query
    # the classifier wasn't sure of.
    assert list(prompts) == ["prime.triage.classify"]
    assert prime["answer"]["value"]["branch"] == "then"
    assert prime["answer"]["response"]["value"] == (
        "I'm not sure what kind of answer you want. Are you asking what something is, "
        "how two things differ, or how to do something? Please rephrase: dynamic reflector\n"
    )


def _critique(score: int, issues: list[str]) -> dict[str, Any]:
    return {"text": json.dumps({"score": score, "issues": issues, "strengths": ["Short"]})}


def test_critique_refine_loop_refines_the_previous_pass_and_retries_an_empty_critique(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    draft = 'Cold starts "hurt" & warm pools help.'
    refined_0 = 'Cold starts add "seconds" & warm pools remove them.'
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "critique_refine_loop",
        folder="patterns",
        inputs={"topic": "serverless cold starts"},
        replies={
            "prime.draft": [{"text": draft}],
            # Pass 0's first critique scores the draft low and lists no
            # issue: the expect fails and the critique is asked again.
            "prime.review.iter_0.critique_step.critique": [
                _critique(3, []),
                _critique(3, ["Name a number"]),
            ],
            "prime.review.iter_0.refine_step.refine": [{"text": refined_0}],
            "prime.review": [{"text": "yes"}, {"text": "no"}],
            "prime.review.iter_1.critique_step.critique": [_critique(9, [])],
            "prime.review.iter_1.refine_step.refine": [{"text": "FINAL TEXT"}],
        },
    )
    prime = state["prime"]
    review = prime["review"]

    def content(prompt: str) -> str:
        return prompt.split("\nContent:\n", 1)[1]

    # Pass 0 works on the draft and pass 1 on pass 0's refinement, each
    # reaching the child as written: no HTML escaping of quotes or `&`.
    assert [content(p) for p in prompts["prime.review.iter_0.critique_step.critique"]] == [
        draft + "\n",
        draft + "\n",
    ]
    assert content(prompts["prime.review.iter_1.critique_step.critique"][0]) == refined_0 + "\n"
    assert prompts["prime.review"][0].split("Paragraph:\n", 1)[1].startswith(refined_0 + "\n")

    # The expect retried pass 0's critique once; refine got the critique
    # that passed, as JSON text.
    critique_0 = review["iter_0"]["critique_step"]
    assert critique_0["meta"]["retries_used"] == 1
    assert critique_0["meta"]["expect"]["result"] is True
    assert critique_0["value"]["critique"]["issues"] == ["Name a number"]
    assert (
        '\nFeedback:\n{"score":3,"issues":["Name a number"],"strengths":["Short"]}\n'
        in prompts["prime.review.iter_0.refine_step.refine"][0]
    )
    assert "retries_used" not in review["iter_1"]["critique_step"]["meta"]

    assert review["iter_0"]["refine_step"]["value"] == {"refined": refined_0}
    assert review["last"]["refine_step"]["value"]["refined"] == "FINAL TEXT"
    assert prime["final"]["value"] == "FINAL TEXT"


def test_parallel_then_judge_hands_the_judge_every_candidate_as_json(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    candidates = ['REST is "boring" & that\'s fine.', "REST won.", "Still REST."]
    choice = {"index": 1, "candidate": "REST won.", "reason": "Shortest hook."}
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "parallel_then_judge",
        folder="patterns",
        inputs={"topic": "why we still need REST"},
        replies={
            "prime.styles": [{"text": json.dumps(["skeptic", "newcomer", "veteran"])}],
            "prime.variants.iter_0.candidate": [{"text": candidates[0]}],
            "prime.variants.iter_1.candidate": [{"text": candidates[1]}],
            "prime.variants.iter_2.candidate": [{"text": candidates[2]}],
            "prime.pick.judge": [{"text": json.dumps(choice)}],
        },
    )
    prime = state["prime"]
    assert prompts["prime.variants.iter_2.candidate"][0].startswith(
        "Write a 3–4 sentence opening from this angle: veteran."
    )
    assert prime["variants"]["collected"]["value"] == candidates
    # The judge reads the candidates as compact JSON text, unescaped, in
    # pass order.
    assert prompts["prime.pick.judge"][0].endswith(
        "Candidates:\n" + json.dumps(candidates, separators=(",", ":")) + "\n"
    )
    assert prime["pick"]["value"] == {"choice": choice}
