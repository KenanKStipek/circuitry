"""``mode: decision`` on ``if`` and ``while`` (#1000): a decision model's
probability, cut at a threshold.

Every request goes to a stand-in server on 127.0.0.1 that answers with the
probabilities a test lines up; nothing reaches the network.
"""

from __future__ import annotations

import json
import logging
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from circuitry.allowlist_gate import AllowlistError
from circuitry.capability_gate import CapabilityConsentError
from circuitry.cli.allowlist import collect_adapter_usages, walk_orchestration_refs
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.document_consent import required_capabilities
from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.compiler import compile_orchestration
from circuitry.core.decision import DecisionDef, ask_decision
from circuitry.core.lint import lint_orchestration
from circuitry.core.state_ns import validate_bare_input_refs
from circuitry.core.yaml_load import load_yaml
from circuitry.generated_doc import (
    generated_document_errors,
    is_generated_inline,
    static_tool_providers,
    static_tool_providers_from_definitions,
)
from circuitry.plugins.capabilities import NETWORK

STATE_MARKER = "UNIQUE-STATE-TEXT-91c4"
KEY = "UNIQUE-KEY-TEXT-5d02"


class StandIn:
    """Answers each request with the next of *replies*: a probability, or a
    whole ``(status, body)``."""

    def __init__(self) -> None:
        self.asked: list[dict[str, Any]] = []
        self.keys: list[str | None] = []
        self.replies: list[Any] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                body = self.rfile.read(int(self.headers["Content-Length"]))
                asked = json.loads(body)
                outer.asked.append(asked)
                outer.keys.append(self.headers.get("Authorization"))
                reply = outer.replies.pop(0)
                status, answer = (
                    reply if isinstance(reply, tuple) else (200, _answer(reply, *asked["questions"]))
                )
                payload = json.dumps(answer).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, format: str, *args: Any) -> None:
                return None

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()

    @property
    def runtime(self) -> dict[str, Any]:
        url = f"http://127.0.0.1:{self._httpd.server_address[1]}"
        return {"plugins": {"systemone": {"base_url": url}}}

    def stop(self) -> None:
        self._httpd.shutdown()
        self._httpd.server_close()
        self._thread.join(timeout=5)


def _answer(probability: float, question: str) -> dict[str, Any]:
    return {
        "model": "jev-1.14.0",
        "answers": {question: {"type": "noul", "noul": probability}},
        "usage": {"input_tokens": 100, "output_tokens": 10},
    }


@pytest.fixture
def server() -> Iterator[StandIn]:
    stand_in = StandIn()
    try:
        yield stand_in
    finally:
        stand_in.stop()


@pytest.fixture(autouse=True)
def _no_url_from_the_environment(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("CIRCUITRY_SYSTEMONE_URL", raising=False)


def _run(tmp_path: Path, text: str, runtime: dict[str, Any], **request: Any) -> Any:
    path = tmp_path / "do.yml"
    path.write_text(text, encoding="utf-8")
    fields: dict[str, Any] = {
        "orchestration_path": path,
        "state_path": None,
        "out_path": None,
        "dry_run": False,
        "validate_only": False,
        "config": CircuitryConfig(runtime=runtime),
        "skip_preflight": True,
        "events_path": tmp_path / "events.jsonl",
        "trust_document": True,
        **request,
    }
    return run(RunRequest(**fields))


def _decisions(tmp_path: Path) -> list[dict[str, Any]]:
    lines = (tmp_path / "events.jsonl").read_text(encoding="utf-8").splitlines()
    found = [json.loads(line) for line in lines]
    return [
        {k: v for k, v in line.items() if k not in ("v", "seq", "ts")}
        for line in found
        if line["ev"] == "decision"
    ]


GATE = """
effects:
  - {{type: yield, name: review, template: "Add a docstring & a test. {marker}"}}
  - type: if
    name: gate
    {extra}
    if:
      mode: decision
      model: jev-latest
      question: "Does this review ask for a change?"
      state: {{from: prime.review.value}}
      {threshold}
    then: [{{type: yield, name: step, template: again}}]
    else: [{{type: yield, name: step, template: done}}]
"""


def _gate(threshold: str = "", extra: str = "") -> str:
    return GATE.format(marker=STATE_MARKER, threshold=threshold, extra=extra)


@pytest.mark.parametrize(
    ("probability", "threshold", "branch"),
    [
        (0.93, "threshold: 0.7", "then"),
        (0.7, "threshold: 0.7", "then"),
        (0.69, "threshold: 0.7", "else"),
        (0.5, "", "then"),
        (0.49, "", "else"),
        (0, "threshold: 0", "then"),
        (0.99, "threshold: 1", "else"),
    ],
)
def test_the_probability_is_cut_at_the_threshold(
    server: StandIn, tmp_path: Path, probability: float, threshold: str, branch: str
) -> None:
    server.replies = [probability]
    result = _run(tmp_path, _gate(threshold), server.runtime)
    assert result.ok, result.error
    gate = result.state["prime"]["gate"]
    assert (gate["value"]["branch"], gate["meta"]["branch"]) == (branch, branch)
    assert gate["step"]["value"] == ("again" if branch == "then" else "done")


def test_what_is_asked_and_what_is_recorded(server: StandIn, tmp_path: Path) -> None:
    server.replies = [0.93]
    result = _run(tmp_path, _gate("threshold: 0.7"), server.runtime)
    assert result.ok, result.error
    assert server.asked == [
        {
            "model": "jev-latest",
            "state": f"Add a docstring & a test. {STATE_MARKER}",
            "questions": {
                "condition": {
                    "type": "noul",
                    "instructions": "Does this review ask for a change?",
                }
            },
        }
    ]
    meta = result.state["prime"]["gate"]["meta"]
    recorded = {
        "mode": "decision",
        "condition_result": True,
        "branch": "then",
        "probability": 0.93,
        "threshold": 0.7,
        "model": "jev-1.14.0",
        "tokens_sent": 100,
        "tokens_received": 10,
        "error": None,
    }
    assert {key: meta[key] for key in recorded} == recorded
    assert not {"answer", "adapter", "provider"} & meta.keys()
    assert _decisions(tmp_path) == [
        {
            "ev": "decision",
            "path": "prime.gate",
            "kind": "if",
            "mode": "decision",
            "branch": "then",
            "probability": 0.93,
            "threshold": 0.7,
        }
    ]
    # The state it was asked about is the review's own value, and nowhere else.
    del result.state["prime"]["review"]
    assert STATE_MARKER not in json.dumps(result.state)
    assert STATE_MARKER not in (tmp_path / "events.jsonl").read_text(encoding="utf-8")


@pytest.mark.parametrize("repeats", [False, True])
def test_a_failed_question_leaves_the_key_nowhere_and_the_state_only_in_the_servers_own_words(
    server: StandIn,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
    repeats: bool,
) -> None:
    monkeypatch.setenv("DECISION_TEST_KEY", KEY)
    runtime = server.runtime
    runtime["plugins"]["systemone"]["api_key_env"] = "DECISION_TEST_KEY"
    said = f"no such model: Bearer {KEY}, {STATE_MARKER}" if repeats else "no such model"
    server.replies = [(422, {"error": said})]
    with caplog.at_level(logging.DEBUG):
        result = _run(tmp_path, _gate(extra="on_error: continue"), runtime)
    assert result.ok, result.error
    assert server.keys == [f"Bearer {KEY}"]
    assert "no such model" in result.state["prime"]["gate"]["meta"]["error"]
    del result.state["prime"]["review"]
    written = {
        "state": json.dumps(result.state),
        "events": (tmp_path / "events.jsonl").read_text(encoding="utf-8"),
        "log": caplog.text,
    }
    for where, text in written.items():
        assert "no such model" in text, where
        assert KEY not in text, where
        assert (STATE_MARKER in text) is repeats, where


def test_a_later_step_can_read_the_probability(server: StandIn, tmp_path: Path) -> None:
    server.replies = [0.5]
    text = _gate("threshold: 0.7") + """
  - type: if
    if: {mode: cel, expr: "state.prime.gate.meta.probability > 0.3 && state.prime.gate.meta.probability < 0.7"}
    then: [{type: yield, name: ask_a_person, template: "not sure"}]
"""
    result = _run(tmp_path, text, server.runtime)
    assert result.ok, result.error
    assert result.state["prime"]["ask_a_person"]["value"] == "not sure"


LOOP = """
effects:
  - type: loop
    {name}
    min_iterations: 1
    max_iterations: 5
    while:
      mode: decision
      model: jev-latest
      question: "Does review {{{{iter.count}}}} ask for a change?"
      state: {{review: {{from: prime.review.value}}, passes: ["{{{{iter.count}}}}"], strict: true}}
      threshold: 0.7
    body:
      - {{type: yield, name: review, template: "pass {{{{iter.index}}}} <ok>"}}
"""


@pytest.mark.parametrize("name", ["name: fix", ""])
def test_a_loop_runs_again_while_the_model_says_so(
    server: StandIn, tmp_path: Path, name: str
) -> None:
    server.replies = [0.9, 0.8, 0.2]
    result = _run(tmp_path, LOOP.format(name=name), server.runtime)
    assert result.ok, result.error
    assert [asked["state"] for asked in server.asked] == [
        {"review": f"pass {n} <ok>", "passes": [str(n + 1)], "strict": True} for n in range(3)
    ]
    questions = [asked["questions"]["condition"]["instructions"] for asked in server.asked]
    assert questions[-1] == "Does review 3 ask for a change?"
    path = "prime.fix" if name else "prime"
    assert _decisions(tmp_path) == [
        {
            "ev": "decision",
            "path": path,
            "kind": "while",
            "mode": "decision",
            "continue": goes_on,
            "iteration": iteration,
            "probability": probability,
            "threshold": 0.7,
        }
        for iteration, probability, goes_on in [(1, 0.9, True), (2, 0.8, True), (3, 0.2, False)]
    ]
    if name:
        fix = result.state["prime"]["fix"]
        assert fix["value"]["iterations"] == 3
        recorded = {
            "probability": 0.2,
            "threshold": 0.7,
            "model": "jev-1.14.0",
            "tokens_sent": 100,
            "tokens_received": 10,
            "tokens_sent_total": 300,
            "tokens_received_total": 30,
        }
        assert {key: fix["meta"][key] for key in recorded} == recorded


STEERED = """
effects:
  - type: loop
    name: fix
    min_iterations: 1
    max_iterations: 5
    while: {condition}
    body:
      - {{type: yield, name: patch, template: "patch {{{{iter.index}}}}"}}
      - {{type: yield, name: review, template: "add a test to {{{{prime.patch.value}}}}"}}
{more}
"""


def test_it_steers_as_the_tool_and_an_expression_do(server: StandIn, tmp_path: Path) -> None:
    """The two documents #1000 opens with, one of them the longer way round."""
    model = 'model: jev-latest, state: {from: prime.review.value}'
    question = "Does this review ask for a change?"
    tool = STEERED.format(
        condition='{mode: cel, expr: "state.prime.verdict.value.changes.noul >= 0.7"}',
        more=f"""      - type: tool
        name: verdict
        provider: systemone
        params: {{{model}, questions: {{changes: {{type: noul, instructions: "{question}"}}}}}}""",
    )
    condition = STEERED.format(
        condition=f'{{mode: decision, {model}, question: "{question}", threshold: 0.7}}', more=""
    )
    seen = []
    for text in (tool, condition):
        server.replies, server.asked = [0.9, 0.7, 0.69], []
        result = _run(tmp_path, text, server.runtime)
        assert result.ok, result.error
        fix = result.state["prime"]["fix"]
        passes = [fix[f"iter_{n}"] for n in range(fix["value"]["iterations"])]
        seen.append(
            (
                [(one["patch"]["value"], one["review"]["value"]) for one in passes],
                [(asked["model"], asked["state"]) for asked in server.asked],
                [list(asked["questions"].values()) for asked in server.asked],
            )
        )
    assert seen[0] == seen[1]
    assert len(seen[0][0]) == 3


def test_criteria_and_templates_reach_the_model_as_written(
    server: StandIn, tmp_path: Path
) -> None:
    server.replies = [0.9]
    text = """
effects:
  - {type: yield, name: who, template: "A & B"}
  - type: if
    if:
      mode: decision
      model: jev-latest
      question: "Is it from {{prime.who.value}}?"
      state: "{{prime.who.value}} <b>"
      criteria: {true: "It names {{prime.who.value}}", false: "It names no one"}
    then: [{type: yield, name: yes_, template: x}]
"""
    result = _run(tmp_path, text, server.runtime)
    assert result.ok, result.error
    assert server.asked[0]["state"] == "A & B <b>"
    assert server.asked[0]["questions"]["condition"] == {
        "type": "noul",
        "instructions": "Is it from A & B?",
        "criteria": {"true": "It names A & B", "false": "It names no one"},
    }


FAILURES = {
    "an HTTP error": ((500, {"error": "down"}), "systemone HTTP 500 (server_error)"),
    "another type of answer": (
        (200, {"model": "m", "answers": {"condition": {"type": "score", "score": 1}}, "usage": {}}),
        "question 'condition': answer type 'score' differs from the question's 'noul'",
    ),
    "a probability over 1": (1.2, "question 'condition': noul 1.2 is not a number in [0, 1]"),
}


@pytest.mark.parametrize("failure", FAILURES)
def test_a_failed_question_is_the_conditions_own_failure(
    server: StandIn, tmp_path: Path, failure: str
) -> None:
    reply, error = FAILURES[failure]
    server.replies = [reply]
    result = _run(tmp_path, _gate("threshold: 0.7"), server.runtime)
    assert not result.ok
    assert error in result.error
    meta = result.state["prime"]["gate"]["meta"]
    assert error in meta["error"]
    recorded = {"probability": None, "threshold": 0.7, "model": "jev-latest", "tokens_sent": None}
    assert {key: meta[key] for key in recorded} == recorded
    (line,) = _decisions(tmp_path)
    assert (line["branch"], line["probability"]) == (None, None)
    assert error in line["error"]


@pytest.mark.parametrize(
    ("on_error", "branch"), [("continue", "else"), ("skip", None)]
)
def test_on_error_decides_what_a_failed_question_means(
    server: StandIn, tmp_path: Path, on_error: str, branch: str | None
) -> None:
    server.replies = [(503, {})]
    result = _run(tmp_path, _gate(extra=f"on_error: {on_error}"), server.runtime)
    assert result.ok, result.error
    assert result.state["prime"]["gate"]["value"]["branch"] == branch
    assert "HTTP 503" in result.state["prime"]["gate"]["meta"]["error"]


def test_a_failed_question_ends_a_loop(server: StandIn, tmp_path: Path) -> None:
    server.replies = [0.9, (500, {})]
    result = _run(tmp_path, LOOP.format(name="name: fix"), server.runtime)
    assert not result.ok
    fix = result.state["prime"]["fix"]
    assert (fix["meta"]["probability"], fix["meta"]["model"]) == (None, "jev-latest")
    assert fix["meta"]["tokens_sent_total"] == 100
    assert [line["probability"] for line in _decisions(tmp_path)] == [0.9, None]


def test_no_server_is_said_plainly(tmp_path: Path) -> None:
    result = _run(tmp_path, _gate(), {})
    assert not result.ok
    assert "runtime.plugins.systemone.base_url is required" in result.error


def test_what_does_not_resolve_is_named(server: StandIn, tmp_path: Path) -> None:
    text = _gate().replace("prime.review.value", "prime.reviews.value")
    result = _run(tmp_path, text, server.runtime)
    assert not result.ok
    assert "if.state: '{from: prime.reviews.value}' did not resolve to a value." in result.error
    assert server.asked == []


def test_a_dry_run_asks_nothing(server: StandIn, tmp_path: Path) -> None:
    result = _run(tmp_path, _gate(), server.runtime, dry_run=True)
    assert result.ok, result.error
    assert result.state["prime"]["gate"]["value"]["branch"] == "then"
    result = _run(tmp_path, LOOP.format(name="name: fix"), server.runtime, dry_run=True)
    assert result.state["prime"]["fix"]["value"]["iterations"] == 1
    assert server.asked == []


def test_no_chat_model_is_needed() -> None:
    orch = load_yaml(_gate())
    orch["adapter"] = "ollama"
    assert collect_adapter_usages(orch) == {}


# ---------------------------------------------------------------------------
# What `cof check` says
# ---------------------------------------------------------------------------

CONDITION = {
    "mode": "decision",
    "model": "jev-latest",
    "question": "Is it?",
    "state": {"from": "input.text"},
}


def _compiled(condition: dict[str, Any], *, as_loop: bool = False, **effect: Any) -> Any:
    step = {"type": "yield", "name": "x", "template": "x"}
    if as_loop:
        body = {"type": "loop", "name": "again", "while": condition, "body": [step], **effect}
    else:
        body = {"type": "if", "name": "gate", "if": condition, "then": [step], **effect}
    return compile_orchestration(orch={"effects": [body]}).effects[0]


def _without(key: str) -> dict[str, Any]:
    return {k: v for k, v in CONDITION.items() if k != key}


@pytest.mark.parametrize("as_loop", [False, True])
@pytest.mark.parametrize(
    ("condition", "error"),
    [
        (_without("model"), "mode 'decision' requires a 'model' field."),
        (_without("question"), "mode 'decision' requires a 'question' field."),
        ({**CONDITION, "question": "  "}, "mode 'decision' requires a 'question' field."),
        (_without("state"), "mode 'decision' requires a 'state' field."),
        ({**CONDITION, "template": "Is it?"}, "'template' belongs to mode 'model', not 'decision'."),
        ({**CONDITION, "strict": True}, "'strict' belongs to mode 'cel', not 'decision'."),
        (
            {"mode": "model", "template": "Is it?", "threshold": 0.7},
            "'threshold' belongs to mode 'decision', not 'model'.",
        ),
        (
            {"mode": "cel", "expr": "true", "model": "jev-latest"},
            "'model' belongs to mode 'decision', not 'cel'.",
        ),
        ({**CONDITION, "criteria": {"yes": "It is"}}, "'criteria' says what a yes and a no mean"),
        ({**CONDITION, "criteria": {"true": ["It is"]}}, "'criteria' says what a yes and a no mean"),
        ({**CONDITION, "criteria": {"from": "input.x"}}, "'criteria' says what a yes and a no mean"),
        *(
            ({**CONDITION, "threshold": threshold}, "'threshold' is a number from 0 to 1.")
            for threshold in (float("nan"), float("inf"), -0.1, 1.5, True, "0.7", "high", "", [0.9])
        ),
        ({**CONDITION, "question": "Is {{it?"}, ".question: malformed Mustache template"),
        ({**CONDITION, "state": ["{{> part}}"]}, ".state[0]: malformed Mustache template"),
        ({**CONDITION, "state": {"a": {"from": "nowhere.x"}}}, ".state.a'"),
        ({**CONDITION, "state": {"a": {"secret": "env:KEY"}}}, ".state.a is a {secret: ...} value"),
    ],
)
def test_a_mistake_is_named(condition: dict[str, Any], error: str, as_loop: bool) -> None:
    with pytest.raises(ValueError) as raised:
        _compiled(condition, as_loop=as_loop)
    assert error in str(raised.value)
    assert ("Loop while at" if as_loop else "Conditional at") in str(raised.value) or (
        "effects[0]" in str(raised.value)
    )


def test_a_threshold_beside_the_if_is_refused_not_ignored() -> None:
    with pytest.raises(ValueError, match="'threshold' goes inside 'if', next to 'mode'"):
        _compiled(CONDITION, threshold=0.7)


def test_the_older_modes_still_ignore_each_others_keys() -> None:
    assert _compiled({"mode": "cel", "expr": "true", "template": "left over"}).condition.mode == "cel"


def test_the_deprecated_threshold_says_where_it_goes_now() -> None:
    orch = {"effects": [{"type": "if", "if": {"mode": "cel", "expr": "true"}, "threshold": 0.7, "then": []}]}
    assert any("'mode: decision' takes a 'threshold' inside the condition" in w for w in lint_orchestration(orch))


@pytest.mark.parametrize("key", ["question", "state", "criteria"])
def test_a_bare_input_name_is_found_in_every_text(key: str) -> None:
    value: Any = {"question": "{{text}}?", "state": [{"a": "{{text}}"}], "criteria": {"true": "{{text}}"}}[key]
    orch = {
        "interface": {"inputs": {"text": {"type": "string"}}},
        "effects": [{"type": "if", "if": {**CONDITION, key: value}, "then": []}],
    }
    with pytest.raises(ValueError, match=r"write '\{\{input\.text\}\}'"):
        validate_bare_input_refs(orch)


# ---------------------------------------------------------------------------
# It counts as using the systemone tool
# ---------------------------------------------------------------------------

_STEP = {"type": "yield", "name": "x", "template": "x"}
IF = {"type": "if", "name": "gate", "if": CONDITION, "then": [_STEP]}
WHILE = {"type": "loop", "name": "again", "while": {**CONDITION, "mode": " Decision "}, "body": [_STEP]}
PLACES: dict[str, dict[str, Any]] = {
    "an if": {"effects": [IF]},
    "a while": {"effects": [WHILE]},
    "in a dynamic's finally": {"effects": [{"type": "dynamic", "name": "d", "effects": [], "finally": [IF]}]},
    "in the other branch": {"effects": [{"type": "if", "if": {"mode": "cel", "expr": "true"}, "then": [], "else": [WHILE]}]},
    "in a loop's body": {"effects": [{"type": "loop", "each": {"in": "input.x"}, "body": [IF]}]},
    "in a reflector": {"effects": [{"type": "reflector", "name": "r", "effects": [WHILE]}]},
}


@pytest.mark.parametrize("place", PLACES)
def test_every_walk_over_a_document_sees_the_tool(place: str) -> None:
    orch = PLACES[place]
    assert walk_orchestration_refs(orch)[1] == {"systemone"}
    assert required_capabilities(orch, root_path=None, runtime=None) == {NETWORK}
    assert static_tool_providers(orch) == {"systemone"}
    (error,) = generated_document_errors(
        orch, allowed_providers=frozenset({"json"}), generating_effect_path="prime.plan"
    )
    assert "uses tool provider 'systemone'" in error and "prime.plan" in error
    assert generated_document_errors(orch, allowed_providers=frozenset({"systemone"})) == []


def test_a_compiled_document_says_the_same() -> None:
    root = compile_orchestration(orch={"effects": [IF, {**WHILE, "while": CONDITION}]})
    assert static_tool_providers_from_definitions(root) == {"systemone"}
    model = {**IF, "if": {"mode": "model", "template": "Is it?"}}
    assert static_tool_providers_from_definitions(compile_orchestration(orch={"effects": [model]})) == set()


def test_a_mode_that_renders_to_decision_is_not_the_authors_own() -> None:
    # As a tool's `provider` is: what data picked is held to what the
    # document around it may use.
    inline = "effects: [{type: if, if: {mode: '%s', model: m, question: q, state: x}, then: []}]"
    rendered = load_yaml(inline % "decision")
    assert is_generated_inline(inline % "{{input.mode}}", rendered)
    assert not is_generated_inline(inline % "decision", rendered)
    # Any other `mode`, a tool's among them, may be templated as before.
    params = "effects: [{type: tool, name: t, provider: json, params: {mode: '%s'}}]"
    assert not is_generated_inline(params % "{{input.mode}}", load_yaml(params % "parse"))


def _ask(server: StandIn, **runtime: Any) -> Any:
    return ask_decision(
        DecisionDef(model="jev-latest", question="Is it?", state="x"),
        field="if",
        effect_label="gate",
        ctx={},
        runtime_config={**server.runtime, **runtime},
        timeout_seconds=10,
    )


def test_it_is_refused_right_before_it_asks_as_the_tool_is(server: StandIn) -> None:
    server.replies = [0.9]
    assert _ask(server).probability == 0.9
    refusals: list[tuple[dict[str, Any], type[Exception], str]] = [
        ({"_allowlists": {"tools": ["json"]}}, AllowlistError, "systemone"),
        ({"_capability_ceiling": []}, CapabilityConsentError, "network"),
        (
            {
                "_document_is_generated": True,
                "_document_tool_providers": ["json"],
                "_document_generating_effect_path": "prime.plan",
            },
            ValueError,
            "add 'systemone' to allow_tools on prime.plan",
        ),
    ]
    for runtime, error, text in refusals:
        with pytest.raises(error, match=text):
            _ask(server, **runtime)
    assert len(server.asked) == 1


PLAN = """
effects:
  - type: reflector
    name: plan
    max_iterations: 1
    {allow}
    effects:
      - type: yield
        name: propose_steps
        template: |
          done: false
          effects:
            - type: if
              name: gate
              if: {{mode: decision, model: jev-latest, question: "Is it?", state: "{marker}"}}
              then: [{{type: yield, name: step, template: x}}]
"""


def test_a_plan_a_reflector_wrote_needs_the_tool_allowed(server: StandIn, tmp_path: Path) -> None:
    refused = _run(tmp_path, PLAN.format(allow="", marker=STATE_MARKER), server.runtime)
    assert not refused.ok
    assert "uses tool provider 'systemone'" in refused.error
    assert server.asked == []
    server.replies = [0.9]
    allowed = _run(
        tmp_path, PLAN.format(allow="allow_tools: [systemone]", marker=STATE_MARKER), server.runtime
    )
    assert allowed.ok, allowed.error
    assert len(server.asked) == 1
