"""The ``learn/`` and ``patterns/`` curation files run and write the values
their headers name (issue #917).

Each test runs one bundled file end to end through ``run_orchestration``
with the ``scripted`` adapter, whose replies are keyed by the calling
effect's state path: a model call the file isn't meant to make fails the
run, and a reply the file was meant to use but didn't is left over. The
assertions read the run's final state. ``learn/http`` calls a local server
the test runs in a thread; ``learn/service`` starts and stops its own.
"""

from __future__ import annotations

import contextlib
import http.server
import json
import os
import signal
import socket
import sys
import threading
import types
import uuid
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, ClassVar

import pytest
import yaml
from process_ownership_support import owned

from circuitry.adapters.base import GenerateOptions, GenerateResult
from circuitry.adapters.cyberdiner import CyberdinerAdapter
from circuitry.adapters.scripted import ScriptedAdapter
from circuitry.api import run_orchestration
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run, validate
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
    config: CircuitryConfig | None = None,
    ok: bool = True,
) -> tuple[dict[str, Any], dict[str, list[str]]]:
    """Run ``<folder>/<name>.yml``; return its final state and the prompts
    it sent, keyed by call path. *ok* is whether the run is meant to
    succeed."""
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
        config=config,
    )
    assert result.ok is ok, result.error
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
        replies={"prime.approval": [{"text": "No."}], "prime.approval.reply": [{"text": "AN ANSWER"}]},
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
        replies={"prime.approval": [{"text": "Yes."}]},
    )
    prime = state["prime"]
    # The model-mode condition is the only model call, and its
    # `{{input.request}}` reaches it unescaped: quotes and `&` as typed.
    assert list(prompts) == ["prime.approval"]
    assert request in prompts["prime.approval"][0]
    assert prime["approval"]["meta"]["answer"] == "Yes."
    assert prime["approval"]["reply"]["value"] == (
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
        replies={"prime.approval": [{"text": "No."}], "prime.approval.reply": [{"text": "AN ANSWER"}]},
    )
    prime = state["prime"]
    assert prompts["prime.approval.reply"] == [
        "Answer this request in two sentences: What is a vector clock?"
    ]
    assert prime["approval"]["reply"]["value"] == "AN ANSWER"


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


@pytest.mark.parametrize("confidence", [0.9, 1])
def test_classify_then_route_answers_on_the_chosen_branch(
    confidence: float, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    query = 'What\'s the difference between "dynamic" & reflector?'
    state, prompts = _run(
        tmp_path,
        monkeypatch,
        "classify_then_route",
        folder="patterns",
        inputs={"query": query},
        replies={
            "prime.triage.classify": [
                {"text": json.dumps({"label": "comparison", "confidence": confidence})}
            ],
            "prime.answer.response": [{"text": "THE CONTRAST"}],
        },
    )
    prime = state["prime"]
    # {from: input.query} hands the classifier the query as typed, with no
    # HTML escaping of its quotes and ampersand.
    assert prompts["prime.triage.classify"][0].endswith(f"Content:\n{query}\n")
    assert prime["triage"]["value"] == {"label": "comparison", "confidence": confidence}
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
    # The while condition's `{{prime.refine_step.value.refined}}` is
    # prompt text too: pass 0's refinement reaches the model as written.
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


class _ScriptedHandler(http.server.BaseHTTPRequestHandler):
    """Answers each GET with the next ``(status, body)`` of its server's
    ``responses``, as JSON, and records the path it was asked for."""

    server: _ScriptedServer

    def do_GET(self) -> None:
        self.server.paths.append(self.path)
        status, body = self.server.responses.pop(0)
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, format: str, *args: Any) -> None:
        del format, args


class _ScriptedServer(http.server.ThreadingHTTPServer):
    def __init__(self, responses: list[tuple[int, Any]]) -> None:
        super().__init__(("127.0.0.1", 0), _ScriptedHandler)
        self.responses = responses
        self.paths: list[str] = []


@contextlib.contextmanager
def _scripted_server(responses: list[tuple[int, Any]]) -> Iterator[_ScriptedServer]:
    server = _ScriptedServer(responses)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=10)


def _no_proxy(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in ("http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"):
        monkeypatch.delenv(name, raising=False)


def test_http_reads_the_status_a_header_and_the_parsed_body(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _no_proxy(monkeypatch)
    with _scripted_server([(200, {"zen": "Keep it logically awesome."})]) as server:
        url = f"http://127.0.0.1:{server.server_port}/zen?lang=en&n=1"
        state, prompts = _run(tmp_path, monkeypatch, "http", inputs={"url": url})
    # `{from: input.url}` sends the URL as typed: `&`, not `&amp;`.
    assert server.paths == ["/zen?lang=en&n=1"]
    assert prompts == {}
    assert state["runtime"]["last_run"]["label"] == f"http {url}"
    assert state["prime"]["fetch"]["meta"]["expect"]["result"] is True
    assert "retries_used" not in state["prime"]["fetch"]["meta"]
    assert state["prime"]["response"]["value"] == {
        "status": 200,
        "content_type": "application/json",
        "body": {"zen": "Keep it logically awesome."},
    }


def test_http_retries_a_503_and_reads_the_200_that_follows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _no_proxy(monkeypatch)
    with _scripted_server([(503, {"error": "warming up"}), (200, {"ok": True})]) as server:
        url = f"http://127.0.0.1:{server.server_port}/health"
        state, _ = _run(tmp_path, monkeypatch, "http", inputs={"url": url})
    assert server.paths == ["/health", "/health"]
    fetch = state["prime"]["fetch"]
    assert fetch["meta"]["retries_used"] == 1
    assert [attempt["status_code"] for attempt in fetch["meta"]["attempts"]] == [503, 200]
    assert state["prime"]["response"]["value"]["body"] == {"ok": True}


def test_http_reads_a_response_over_64_kib_without_its_headers(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A response over 64 KiB leaves only a marker in `meta.raw`, so the
    header reads as "" while the status and the body still come through."""
    _no_proxy(monkeypatch)
    big = {"text": "x" * 70_000}
    with _scripted_server([(200, big)]) as server:
        url = f"http://127.0.0.1:{server.server_port}/big"
        state, _ = _run(tmp_path, monkeypatch, "http", inputs={"url": url})
    assert state["prime"]["fetch"]["meta"]["raw"].get("_truncated") is True
    assert state["prime"]["response"]["value"] == {"status": 200, "content_type": "", "body": big}


def test_http_fails_a_404_at_once(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    _no_proxy(monkeypatch)
    with _scripted_server([(404, {"error": "no such page"}), (200, {"ok": True})]) as server:
        url = f"http://127.0.0.1:{server.server_port}/gone"
        state, _ = _run(tmp_path, monkeypatch, "http", inputs={"url": url}, ok=False)
    assert server.paths == ["/gone"]
    fetch = state["prime"]["fetch"]
    assert fetch["meta"]["status_code"] == 404
    assert "HTTP 404" in fetch["meta"]["error"]
    assert "retries_used" not in fetch["meta"]
    assert "response" not in state["prime"]


@pytest.mark.parametrize("answer", ["refund", "refuse"])
def test_rules_are_proven_and_a_run_keeps_them(tmp_path: Path, answer: str) -> None:
    document = CURATION_DIR / "learn" / "rules.yml"
    checked = validate(document)
    assert checked["ok"] is True, checked["errors"]
    assert [
        (rule["rule"], rule["result"], rule["unless_stopped"]) for rule in checked["rules"]
    ] == [
        ("pay runs only after approve (value == 'refund')", "holds", False),
        ("pay runs at most once", "holds", False),
        ("reply always runs", "holds", True),
    ]
    request = RunRequest(
        orchestration_path=document,
        state_path=None,
        out_path=tmp_path / "out.json",
        dry_run=False,
        validate_only=False,
        initial_state={"input": {"order": "A-7"}},
        answers={"prime.approve": answer},
    )
    result = run(request)
    assert result.ok, result.error
    prime = result.state["prime"]
    assert ("pay" in prime["decision"]) is (answer == "refund")
    assert prime["reply"]["value"] == (
        f"Your request about order A-7 has been answered: {answer}."
    )


def test_the_rule_of_learn_rules_breaks_as_its_comment_says(tmp_path: Path) -> None:
    text = (CURATION_DIR / "learn" / "rules.yml").read_text(encoding="utf-8")
    assert text.count("\nfinally:\n") == 1
    moved = tmp_path / "rules.yml"
    moved.write_text(text.replace("\nfinally:\n", "\n"), encoding="utf-8")
    checked = validate(moved)
    assert checked["ok"] is False
    (error,) = checked["errors"]
    assert "reply always runs" in error and "reply never ran" in error


#: A marker in the argv of every server ``learn/service`` starts in these
#: tests (through ``_server_guard``), so teardown signals only those.
_SERVER_MARKER = uuid.uuid4().hex
_SERVER_GUARD = Path(__file__).resolve().parent.parent / "plugins" / "_server_guard.py"


def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _port_open(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.5):
            return True
    except OSError:
        return False


def _group_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
    except (ProcessLookupError, PermissionError):
        # EPERM on macOS: only unreaped zombies are left in the group.
        return False
    return True


@pytest.fixture
def service_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> Iterator[tuple[CircuitryConfig, Path]]:
    """A config whose ``service`` state directory is under *tmp_path*, and a
    ``python3`` first on PATH that runs the real one through
    ``_server_guard``: a server outlives neither this pytest process nor
    120 s, even if the file's ``finally:`` never stopped it. Teardown kills
    any group a record is left naming."""
    shim_dir = tmp_path / "bin"
    shim_dir.mkdir()
    shim = shim_dir / "python3"
    shim.write_text(
        "#!/bin/sh\n"
        f'exec "{sys.executable}" "{_SERVER_GUARD}" --max-lifetime 120 '
        f'--expected-parent "$PPID" --marker {_SERVER_MARKER} -- "{sys.executable}" "$@"\n',
        encoding="utf-8",
    )
    shim.chmod(0o755)
    monkeypatch.setenv("PATH", f"{shim_dir}{os.pathsep}{os.environ.get('PATH', '')}")
    _no_proxy(monkeypatch)
    state_dir = tmp_path / "services"
    config = CircuitryConfig(runtime={"plugins": {"service": {"state_dir": str(state_dir)}}})
    yield config, state_dir
    for record in state_dir.glob("*.json"):
        pgid = int(json.loads(record.read_text(encoding="utf-8"))["pgid"])
        if owned(pgid, (_SERVER_MARKER,), by="pgid"):
            os.killpg(pgid, signal.SIGKILL)


@pytest.mark.skipif(os.name != "posix", reason="service is POSIX only")
@pytest.mark.parametrize("path, ok", [("/page.txt", True), ("/missing.txt", False)])
def test_service_stops_the_server_it_started_whether_the_call_succeeds_or_fails(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    service_run: tuple[CircuitryConfig, Path],
    path: str,
    ok: bool,
) -> None:
    config, state_dir = service_run
    (tmp_path / "page.txt").write_text("served\n", encoding="utf-8")
    port = _free_port()
    state, _ = _run(
        tmp_path,
        monkeypatch,
        "service",
        inputs={"port": port, "path": path},
        config=config,
        ok=ok,
    )
    with_server = state["prime"]["with_server"]
    start = with_server["start"]["value"]
    assert start["ready"] is True
    assert start["ports"] == [port]
    if ok:
        assert with_server["page"]["value"] == "served\n"
    else:
        assert with_server["page"]["meta"]["status_code"] == 404
    # `finally:` stopped the server either way: its process group is gone,
    # its port is free and its ownership record removed.
    assert with_server["stop"]["value"]["stopped"] is True
    assert with_server["stop"]["value"]["ports_free"] is True
    assert not _group_alive(start["pgid"])
    assert not _port_open(port)
    assert list(state_dir.glob("*.json")) == []
