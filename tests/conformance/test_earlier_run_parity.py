"""Nothing of an earlier run stands beside a new error, on both engines (#1154).

A run that begins with a saved state writes into the nodes that are there. Each kind of
step gets a made-up value in every field that its ``meta`` can have, and then runs in
each of the ways in which it can end. What is there afterwards, and is still the made-up
value, is of an earlier run.
"""

from __future__ import annotations

import json
import re
import threading
from collections.abc import Iterator
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from . import harness
from .test_run_from_parity import NO_ANSWER, Engines, _Ollama

SOURCE = Path(__file__).resolve().parents[2] / "src" / "circuitry" / "core"

_ENDS = {"created_at", "completed_at", "error"}
_TOKENS = {
    f"tokens_{what}{total}"
    for what in ("sent", "received", "cached_in", "cache_write")
    for total in ("", "_total")
}
_ANSWER = {"answer", "probability", "threshold", "adapter", "model", "mode"}
#: What a group notes about the steps in it.
_NOTES = {"unnamed", "writes"}
#: Every field that ``meta`` of a kind of step can have.
FIELDS: dict[str, set[str]] = {
    "prompt": {
        *_ENDS, "label", *_TOKENS, "adapter", "model", "model_reason", "prompt_type", "prompt_sent",
        "prompt_chars", "prompt_sent_sha256", "dry_run", "fallback_attempts",
        "fallback_recovered", "retries_used", "decomposition", "answer", "attempts", "live",
        "waiting_for", "template_files", "complexity", "assets", "finish_reason",
        "warnings", "citations", "cost_usd", "error_code", "http_status",
    },
    "tool": {
        *_ENDS, "label", *_TOKENS, "provider", "stdout", "stderr", "exit_code", "binary",
        "status_code", "raw", "expect", "retries_used", "attempts", "cost_usd",
        "stdout_chars", "stdout_sha256", "template_files", "warnings", "params_rendered", "question",
        "dry_run", "live", "waiting_for",
    },
    "use": {
        *_ENDS, "label", *_NOTES, "orchestration", "inline", "resolved_path", "validation_errors",
        "child_errors", "inputs", "orchestration_sha256", "expect", "retries_used",
        "attempts", "dry_run", "library_ref", "cut_off",
    },
    "dynamic": {
        *_ENDS, "label", *_NOTES, "adapter", "model", "tokens_sent", "tokens_received", "flow",
        "dry_run", "labels", "finally_error", "failed_branches", "cut_off",
    },
    "reflector": {"completed_at", "error", "label", "iterations"},
    "yield_effect": {*_ENDS, "label", "dry_run"},
    "report": {"created_at", "completed_at", "dry_run"},
    "conditional": {
        *_ENDS, "label", *_NOTES, *_TOKENS, *_ANSWER, "labels", "condition_result", "branch",
        "branch_failed", "cut_off",
    },
    "loop": {
        *_ENDS, *_NOTES, *_TOKENS, *_ANSWER, "labels", "min_iterations", "max_iterations",
        "each_in_path", "each_as", "each_in_error", "progress", "completed_passes",
        "failed_passes", "finished_passes", "item_digests", "pass_labels", "cut_off",
    },
}

EARLIER = "of an earlier run"
#: What a field held, if it isn't a text.
_HELD: dict[str, Any] = {
    "created_at": "2001-01-01T00:00:00+00:00",
    "completed_at": "2001-01-01T00:00:01+00:00",
    "completed_passes": [7],
    "failed_passes": [7],
    "finished_passes": [7],
    "item_digests": [EARLIER],
    "pass_labels": [EARLIER],
    "iterations": [{"iteration": 7, "error": EARLIER}],
    "writes": {EARLIER: [{"by": "7", "n": 7}]},
    "unnamed": {"7": {"type": "if", "steps": [EARLIER], "branch": "then"}},
}

_GOOD = "{type: yield, name: x, template: x}"
_BAD = "{type: tool, name: x, provider: json, params: {mode: parse, input: no JSON}}"
_NO_TEXT = "{file: {from: input.nothing}, within: {from: input.nothing}}"
_NO_CEL = "{mode: cel, expr: 'state.input.text > 0'}"
_PLANS = "prime_template: Plan., plan_from_step: propose"


def _judged(mode: str, question: str) -> str:
    if mode == "model":
        return f"{{mode: model, template: '{question}'}}"
    return f"{{mode: decision, model: jev, threshold: 0.7, state: {{}}, question: '{question}'}}"


def _if(condition: str, step: str = _GOOD, more: str = "") -> str:
    return f"type: if, if: {condition}, then: [{step}], else: [{step}]{more}"


def _loop(spec: str, step: str = _GOOD) -> str:
    return f"type: loop, {spec}, body: [{step}]"


def _while(condition: str, step: str = _GOOD, more: str = "") -> str:
    return _loop(f"max_iterations: 2, while: {condition}{more}", step)


#: The ways in which a step of each kind can end: well, before it has done anything, and
#: in the middle.
WAYS: dict[str, dict[str, str]] = {
    "prompt": {
        "well": "type: prompt, template: hello",
        "without its text": f"type: prompt, template: {_NO_TEXT}",
        "without an answer": f"type: prompt, template: {NO_ANSWER}",
        "with an answer of another type": "type: prompt, prompt_type: number, template: hello",
    },
    "tool": {
        "well": "type: tool, provider: json, params: {mode: parse, input: '1'}",
        "without its parameters": f"type: tool, provider: json, params: {{mode: parse, input: {_NO_TEXT}}}",
        "with an error": "type: tool, provider: json, params: {mode: parse, input: no JSON}",
        "other than expected": (
            "type: tool, provider: json, params: {mode: parse, input: '1'}, "
            "expect: {mode: cel, expr: 'value == 2'}"
        ),
    },
    "use": {
        "well": "type: use, path: good.yml",
        "without its inputs": "type: use, path: good.yml, inputs: {n: {from: input.text}}",
        "with an error in it": "type: use, path: bad.yml",
        "other than expected": "type: use, path: good.yml, expect: {mode: cel, expr: 'false'}",
    },
    "dynamic": {
        "well": f"type: dynamic, effects: [{_GOOD}]",
        "with an error in it": f"type: dynamic, effects: [{_BAD}]",
    },
    "reflector": {
        "well": f"type: reflector, {_PLANS}, effects: [{{type: prompt, name: propose, template: PLAN}}]",
        "without a plan": f"type: reflector, {_PLANS}, effects: [{{type: prompt, name: propose, template: {NO_ANSWER}}}]",
    },
    "yield_effect": {
        "well": "type: yield, template: x",
    },
    "report": {"well": "type: report, message: x"},
    "conditional": {
        "well, cel": _if("{mode: cel, expr: 'true'}"),
        "without an answer, cel": _if(_NO_CEL),
        "without an answer, cel, on_error skip": _if(_NO_CEL, more=", on_error: skip"),
        "decided without an answer, cel": _if(_NO_CEL, more=", on_error: continue"),
        "with an error in it, cel": _if("{mode: cel, expr: 'true'}", _BAD),
        **{
            f"{way}, {mode}": _if(_judged(mode, question), step, more)
            for mode in ("model", "decision")
            for way, question, step, more in (
                ("well", "yes?", _GOOD, ""),
                ("without an answer", NO_ANSWER, _GOOD, ""),
                ("without an answer and on_error skip", NO_ANSWER, _GOOD, ", on_error: skip"),
                ("decided without an answer", NO_ANSWER, _GOOD, ", on_error: continue"),
                ("with an error in it", "yes?", _BAD, ""),
            )
        },
    },
    "loop": {
        **{
            f"{way}, {flow}": _loop(f"flow: {flow}, max_iterations: 2, each: {{in: {items}, as: item}}", step)
            for flow in ("chain", "tree")
            for way, items, step in (
                ("well", "input.two", _GOOD),
                ("well, but without a list", "input.nothing", _GOOD),
                ("with too long a list", "input.three", _GOOD),
                ("with an error in it", "input.two", _BAD),
            )
        },
        "well, without a limit": _loop("each: {in: input.two, as: item}"),
        "well, cel": _while("{mode: cel, expr: 'true'}"),
        "without an answer, cel": _while(_NO_CEL),
        "without an answer, cel, on_error break": _while(_NO_CEL, more=", on_error: break"),
        "with an error before its question, cel": _while(_NO_CEL, _BAD, ", min_iterations: 1"),
        **{
            f"{way}, {mode}": _while(_judged(mode, question), step, more)
            for mode in ("model", "decision")
            for way, question, step, more in (
                ("well", "yes?", _GOOD, ""),
                ("without an answer", NO_ANSWER, _GOOD, ""),
                ("without an answer and on_error break", NO_ANSWER, _GOOD, ", on_error: break"),
                ("with an error before its question", "yes?", _BAD, ", min_iterations: 1"),
                ("with an error in it", "yes?", _BAD, ""),
            )
        },
    },
}


class _Answers(_Ollama):
    """The Ollama, which also is a server of decision models."""

    def do_POST(self) -> None:
        if self.path != "/v1/systemone":
            super().do_POST()
            return
        asked = self.rfile.read(int(self.headers["Content-Length"])).decode()
        if NO_ANSWER in asked:
            self._answer(500, {"error": "no reply"})
            return
        answer = {"condition": {"type": "noul", "noul": 0.9 if "yes?" in asked else 0.2}}
        self._answer(200, {"model": "jev-1", "answers": answer, "usage": {"input_tokens": 10, "output_tokens": 1}})


@pytest.fixture(scope="module")
def server() -> Iterator[str]:
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Answers)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_port}"
    server.shutdown()
    server.server_close()


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


@pytest.fixture(autouse=True)
def _in_its_folder(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.chdir(tmp_path)


class _Engines(Engines):
    def __init__(self, folder: Path, binary: Path, url: str, document: str) -> None:
        files = {"good.yml": f"interface: {{inputs: {{n: {{type: integer}}}}}}\neffects: [{_GOOD}]", "bad.yml": f"effects: [{_BAD}]"}
        super().__init__(folder, binary, url, document, files=files)
        config = json.loads((folder / "config.json").read_text(encoding="utf-8"))
        config["runtime"]["plugins"] = {"systemone": {"base_url": url}}
        (folder / "config.json").write_text(json.dumps(config), encoding="utf-8")

    def now(self, document: str) -> None:
        (self.folder / "doc.yml").write_text(document, encoding="utf-8")


INPUT = {"two": ["1", "2"], "three": ["1", "2", "3"], "text": "a text"}


def test_the_fields_are_those_that_the_source_writes() -> None:
    for kind, fields in FIELDS.items():
        source = (SOURCE / f"{kind}.py").read_text(encoding="utf-8")
        written = set(re.findall(r'\bmeta\["(\w+)"\] = ', source))
        # In `meta.complexity`, not in `meta`.
        assert written - {"band"} <= fields, kind


#: What may stay in ``meta``, in the ways that begin so, and why.
STAYS: dict[tuple[str, str], dict[str, str]] = {
    # They tell about the nodes in it. Those are still there, too, because no branch, and
    # no child, has begun.
    ("conditional", "--state"): {"unnamed": "without an answer", "writes": "without an answer"},
    ("use", "--state"): {"unnamed": "without its inputs", "writes": "without its inputs"},
    ("use", "--resume"): {"unnamed": "without its inputs"},
    # The next `--resume` still goes on in the branch if the question has an answer then.
    ("conditional", "--resume"): {"unnamed": "without an answer", "branch": "without an answer"},
    # The run goes on after the steps that they tell about.
    ("dynamic", "--resume"): {"unnamed": ""},
    ("loop", "--resume"): {
        "unnamed": "",
        # The next `--resume` still keeps those passes, if the loop runs then.
        "finished_passes": "with too long a list, tree",
        "item_digests": "with too long a list, tree",
        "pass_labels": "with too long a list, tree",
    },
}


@pytest.mark.parametrize("how", ["--state", "--resume", "--from"])
@pytest.mark.parametrize("kind", WAYS)
def test_what_a_step_that_runs_leaves_of_an_earlier_run(
    tmp_path: Path, electricity_binary: Path, server: str, kind: str, how: str
) -> None:
    held = {field: _HELD.get(field, EARLIER) for field in sorted(FIELDS[kind])}
    if kind == "report":
        held["completed_at"] = None  # Otherwise it isn't made again.
    engines = _Engines(tmp_path, electricity_binary, server, "")
    left: dict[str, set[str]] = {}
    may_stay: dict[str, set[str]] = {}
    for way, step in WAYS[kind].items():
        engines.now(f"effects:\n  - {{name: s, {step}}}\n")
        new = engines.both({"input": INPUT})
        fresh = new["state"]["prime"]["s"]["meta"]
        assert (fresh.get("error") is None) == way.startswith("well"), (way, fresh)
        assert fresh.keys() <= FIELDS[kind], way

        state = {**new["state"], "prime": {"s": {"value": None, "meta": held}}}
        if how == "--resume":
            run = engines.both(state, "--resume", "x", resume=True)
        elif how == "--from":
            run = engines.both(state, from_path="prime.s")
        else:
            run = engines.both(state)
        assert run["error"] == new["error"], way
        meta = run["state"]["prime"]["s"]["meta"]
        assert fresh.keys() <= meta.keys(), way
        for field, value in meta.items():
            # A field that a new run doesn't have can be empty.
            if value == held[field] or (field not in fresh and value not in (None, [])):
                left.setdefault(field, set()).add(way)
        for field, ways in STAYS.get((kind, how), {}).items():
            if way.startswith(ways):
                may_stay.setdefault(field, set()).add(way)
    assert left == may_stay


#: The conditions of an ``if``, and what a loop goes by.
_CONDITIONS = {
    "cel": "{mode: cel, expr: 'true'}",
    "model": _judged("model", "yes?"),
    "decision": _judged("decision", "yes?"),
}
_KINDS = {
    "if": {name: _if(condition) for name, condition in _CONDITIONS.items()},
    "loop": {
        "each": _loop("each: {in: input.two, as: item}"),
        **{name: _while(condition) for name, condition in _CONDITIONS.items()},
    },
}


@pytest.mark.parametrize("group", _KINDS)
def test_a_condition_of_another_kind_leaves_nothing_of_the_one_before(
    tmp_path: Path, electricity_binary: Path, server: str, group: str
) -> None:
    kinds = _KINDS[group]
    engines = _Engines(tmp_path, electricity_binary, server, "")
    new = {}
    for name, step in kinds.items():
        engines.now(f"effects:\n  - {{name: s, {step}}}\n")
        new[name] = engines.both({"input": INPUT})
    inside = "prime.s.x" if group == "if" else "prime.s.iter_1.x"
    for now, step in kinds.items():
        engines.now(f"effects:\n  - {{name: s, {step}}}\n")
        fields = new[now]["prime"]["s"]["meta"].keys()
        same = engines.both(new[now]["state"])["prime"]["s"]["meta"]
        assert list(same) == list(fields)  # In the same order, too.
        if group == "if":
            # The decision that a step in it goes on after is the recorded one.
            goes_on = engines.both(new[now]["state"], from_path=inside)["prime"]["s"]["meta"]
            for field in ("condition_result", "answer", "probability"):
                assert goes_on.get(field) == new[now]["prime"]["s"]["meta"].get(field)
            assert list(goes_on) == [field for field in fields if field in goes_on]
        for before in kinds.keys() - {now}:
            state = new[before]["state"]
            again = engines.both(state)
            assert again["error"] is None
            assert again["prime"]["s"]["meta"].keys() == fields, (before, now)
            unfinished = json.loads(json.dumps(state))
            unfinished["prime"]["s"]["meta"]["error"] = "stopped"
            for run in (
                engines.both(unfinished, "--resume", "x", "--force", resume=True),
                engines.both(state, "--force", from_path=inside),
            ):
                assert run["error"] is None
                # A run that goes on in it may have no question to ask any more.
                assert run["prime"]["s"]["meta"].keys() <= fields, (before, now)


@pytest.mark.parametrize("now", _CONDITIONS)
def test_a_while_that_was_an_each_and_has_no_such_pass_any_more_says_that_it_is_a_while(
    tmp_path: Path, electricity_binary: Path, server: str, now: str
) -> None:
    each = f"effects:\n  - {{name: s, {_KINDS['loop']['each']}}}\n"
    engines = _Engines(tmp_path, electricity_binary, server, each)
    first = engines.both({"input": INPUT})
    engines.now(f"effects:\n  - {{name: s, {_loop(f'max_iterations: 1, while: {_CONDITIONS[now]}')}}}\n")
    refused = engines.both(first["state"], "--force", from_path="prime.s.iter_1.x")
    assert "There is no pass 1 of prime.s any more" in refused["error"]
    meta = refused["prime"]["s"]["meta"]
    assert meta["mode"] == now
    assert not {"each_in_path", "each_as"} & meta.keys()


def _pass_numbers(run: Any) -> tuple[Any, Any]:
    meta = run["prime"]["l"]["meta"]
    return meta["completed_passes"], meta.get("failed_passes")


@pytest.mark.parametrize("flow", ["chain", "tree"])
def test_a_loop_that_ends_with_an_error_lists_the_failed_passes_of_its_own_run(
    tmp_path: Path, electricity_binary: Path, server: str, flow: str
) -> None:
    read = "{type: tool, name: x, provider: json, params: {mode: parse, input: '{{{item}}}'}}"
    each = f"flow: {flow}, on_error: ON_ERROR, max_iterations: 4, each: {{in: input.items, as: item}}"
    document = f"effects:\n  - {{name: l, {_loop(each, read)}}}\n"
    engines = _Engines(tmp_path, electricity_binary, server, document.replace("ON_ERROR", "continue"))
    first = engines.both({"input": {"items": ["1", "no JSON", "3", "4"]}})
    assert _pass_numbers(first) == ([0, 2, 3], [1])

    engines.now(document.replace("ON_ERROR", "fail"))

    def given(*items: str) -> Any:
        return {**first["state"], "input": {"items": list(items)}}

    too_long = engines.both(given("1", "2", "3", "4", "5"))
    assert "max_iterations is 4" in too_long["error"]
    assert _pass_numbers(too_long) == ([], None)
    resumed = json.loads(json.dumps(given("1", "2", "3", "4", "5")))
    resumed["prime"]["l"]["meta"]["error"] = "stopped"
    stopped = engines.both(resumed, "--resume", "x", "--force", resume=True)
    # The passes of a tree all run again.
    assert _pass_numbers(stopped) == ([0] if flow == "chain" else [], None)

    # A run that goes on in pass 2 keeps the ones before it, or beside it.
    engines.now(document.replace("ON_ERROR", "continue"))
    failed = engines.both(given("1", "no JSON", "no JSON", "4"), "--force", from_path="prime.l.iter_2.x")
    assert _pass_numbers(failed) == ([0, 3], [1, 2])
    # Also if none of its passes runs.
    too_long = engines.both(given("1", "no JSON", "3", "4", "5"), "--force", from_path="prime.l.iter_2.x")
    assert "There is no pass 2 of prime.l any more" in too_long["error"]
    assert _pass_numbers(too_long) == ([0] if flow == "chain" else [0, 3], [1])
    assert too_long["prime"]["l"]["value"]["iterations"] == (1 if flow == "chain" else 2)


def test_a_loop_that_goes_on_and_gets_no_answer_keeps_the_failed_passes(
    tmp_path: Path, electricity_binary: Path, server: str
) -> None:
    step = "{type: tool, name: x, provider: json, params: {mode: parse, input: '{{{input.answer}}}'}}"
    condition = "{mode: cel, expr: 'state.iter.count < 2 || state.input.last > 0'}"
    loop = _loop(f"on_error: continue, max_iterations: 5, while: {condition}", step)
    engines = _Engines(
        tmp_path, electricity_binary, server, f"effects:\n  - {{name: l, {loop}}}\n"
    )
    first = engines.both({"input": {"answer": "no JSON", "last": 0}})
    assert _pass_numbers(first) == ([], [0, 1])
    state = {**first["state"], "input": {"answer": "1", "last": "a text"}}
    # The question after pass 1 has no answer.
    goes_on = engines.both(state, from_path="prime.l.iter_1.x")
    assert goes_on["prime"]["l"]["value"]["termination"]["reason"] == "condition_error"
    assert _pass_numbers(goes_on) == ([1], [0])
    anew = engines.both(state)
    assert _pass_numbers(anew) == ([0, 1], None)
