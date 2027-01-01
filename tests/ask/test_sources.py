"""Where the answers of ``ask`` steps come from: ``--answers`` and ``--no-ask``."""

from __future__ import annotations

import json
import re
import threading
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
import yaml
from typer.testing import CliRunner

from circuitry.ask.form import Form
from circuitry.ask.sources import Answers, read_answers
from circuitry.ask.waiting import Question
from circuitry.cli.app import app
from circuitry.cli.last_run import read_last_run
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.cancellation import get_token

QUESTION = Question(Form({"title": "Go?", "single": True, "fields": []}))


def ask(name: str = "approve", **params: Any) -> dict[str, Any]:
    params = params or {"question": "Publish?", "options": ["publish", "stop"]}
    return {"type": "tool", "name": name, "provider": "ask", "params": params}


def with_default(name: str = "approve") -> dict[str, Any]:
    return ask(name, question="Publish?", options=["publish", "stop"], default="stop")


def write(path: Path, *effects: dict[str, Any]) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    document = {"adapter": "scripted", "model": "m", "effects": list(effects)}
    path.write_text(yaml.safe_dump(document, sort_keys=False))
    return path


def answered(document: Path, answers: dict[str, Any] | None = None, **request: Any) -> RunResult:
    fields: dict[str, Any] = {
        "state_path": None,
        "out_path": None,
        "dry_run": False,
        "validate_only": False,
        "no_ask": False,
        "trust_document": True,
        "initial_state": {"input": {"items": [1, 2, 3]}},
    }
    return run(RunRequest(document, answers=answers, **{**fields, **request}))


Runs = Callable[..., RunResult]


@pytest.fixture
def runs(tmp_path: Path) -> Runs:
    def run_it(
        *effects: dict[str, Any], answers: dict[str, Any] | None = None, **request: Any
    ) -> RunResult:
        return answered(write(tmp_path / "main.yml", *effects), answers, **request)

    return run_it


def test_an_answer_is_the_value_and_goes_on_record(runs: Runs, tmp_path: Path) -> None:
    events = tmp_path / "events.jsonl"
    result = runs(ask(), answers={"prime.approve": "Publish"}, events_path=events)
    node = result.state["prime"]["approve"]
    assert (result.error, node["value"]) == (None, "publish")
    question = node["meta"]["question"]
    assert list(question) == ["answered_at", "from", "waited_ms"]
    assert (question["from"], question["waited_ms"]) == ("answers", 0)
    lines = [json.loads(line) for line in events.read_text().splitlines()]
    of_step = [line for line in lines if line.get("path") == "prime.approve"]
    assert [line["ev"] for line in of_step] == ["start", "answer", "end"]
    said = {key: of_step[1][key] for key in ("id", "path", "from", "waited_ms")}
    assert said == {**said, "id": of_step[0]["id"], "from": "answers", "waited_ms": 0}
    assert list(of_step[1]) == ["v", "seq", "ts", "ev", "id", "path", "from", "waited_ms"]


def test_no_ask_takes_the_default_and_an_answer_counts_before_it(runs: Runs) -> None:
    steps = with_default(), with_default("again")
    result = runs(*steps, answers={"prime.again": "publish"}, no_ask=True)
    prime = result.state["prime"]
    assert [prime[name]["value"] for name in ("approve", "again")] == ["stop", "publish"]
    sources = [prime[name]["meta"]["question"]["from"] for name in ("approve", "again")]
    assert sources == ["default", "answers"]


def test_if_nobody_can_answer_the_step_fails_and_on_error_counts(
    runs: Runs, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (tmp_path / "file").write_text("")
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(tmp_path / "file"))
    monkeypatch.setattr("circuitry.cli.runtime_shim.stdin_lines", lambda: None)
    why = f"The folder for questions can't be used: {tmp_path / 'file'} isn't a folder."
    assert why in str(runs(with_default()).error)
    result = runs({**with_default(), "on_error": "continue"})
    assert result.ok
    node = result.state["prime"]["approve"]
    assert (node["value"], node["meta"]["error"]) == (None, why)
    assert "question" not in node["meta"]


def test_a_wrong_answer_fails_the_step(runs: Runs) -> None:
    fields = {"what": {"options": ["publish", "stop"]}, "why": {"type": "integer"}}
    result = runs(ask(fields=fields), answers={"prime.approve": {"what": "publsh", "why": "x"}})
    assert "the answer in --answers can't be taken: what: 'publsh' isn't one" in str(result.error)
    assert "; why: " in str(result.error)
    assert ".;" not in str(result.error)


def loop(*body: dict[str, Any], **keys: Any) -> dict[str, Any]:
    each = {"in": "input.items", "as": "item"}
    return {"type": "loop", "name": "all", "each": each, "body": list(body), **keys}


def values(result: RunResult) -> list[Any]:
    passes = result.state["prime"]["all"]
    return [passes[f"iter_{n}"]["approve"]["value"] for n in range(3) if f"iter_{n}" in passes]


def test_a_list_is_one_answer_for_each_time(runs: Runs) -> None:
    given: dict[str, Any] = {"prime.all.approve": ["stop", "publish", "stop"]}
    assert values(runs(loop(ask()), answers=given)) == ["stop", "publish", "stop"]
    assert values(runs(loop(ask()), answers={"prime.all.approve": "stop"})) == ["stop"] * 3
    result = runs(loop(ask()), answers={"prime.all.approve": ["stop"]}, no_ask=True)
    assert "--answers has no answer left for prime.all.approve: 1 in the list" in str(result.error)


def test_a_pass_with_its_number_counts_before_all_passes(runs: Runs) -> None:
    given = {"prime.all.approve": "stop", "prime.all.iter_1.approve": "publish"}
    assert values(runs(loop(ask()), answers=given)) == ["stop", "publish", "stop"]


def test_passes_at_the_same_time_take_their_own_answers(runs: Runs) -> None:
    given: dict[str, Any] = {"prime.all.iter_0.approve": "stop", "prime.all.approve": ["publish"] * 2}
    assert values(runs(loop(ask(), flow="tree"), answers=given)) == ["stop", "publish", "publish"]


@pytest.mark.parametrize(
    ("meta", "next_one"),
    [
        ({"completed_at": "2026-12-31T10:00:00+00:00", "error": None}, 1),
        ({"completed_at": "2026-12-31T10:00:00+00:00", "error": "pink isn't one of them"}, 1),
        # It was cut off, so it begins again.
        ({"completed_at": None, "error": None}, 0),
        ({"completed_at": "2026-12-31T10:00:00+00:00", "error": "stopped", "cut_off": True}, 0),
        # It had failed before this try, which does it again.
        ({"completed_at": "2026-12-31T08:00:00+00:00", "error": "pink isn't one of them"}, 0),
    ],
)
def test_a_run_goes_on_behind_the_answers_that_its_steps_have_used_up(meta: dict[str, Any], next_one: int) -> None:
    answers = Answers({"prime.a": [0, 1]}, no_ask=False)
    state = {"prime": {"a": {"value": None, "meta": {**meta, "question": {"from": "answers"}}}}}
    answers.go_on_from(state, "prime", since="2026-12-31T09:00:00+00:00")
    answer = answers.take("prime.a", QUESTION)
    assert answer is not None and answer.given == next_one


def test_a_list_gives_each_answer_once_to_threads() -> None:
    answers = Answers({"prime.a": list(range(400))}, no_ask=False)
    taken: list[Any] = []

    def take() -> None:
        for _ in range(100):
            answer = answers.take("prime.a", QUESTION)
            assert answer is not None
            taken.append(answer.given)

    threads = [threading.Thread(target=take) for _ in range(4)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(30)
    assert sorted(taken) == list(range(400))


@pytest.mark.parametrize(
    ("key", "says"),
    [
        ("prime.all.aprove", "at prime.all.aprove. Did you mean 'prime.all.approve'?"),
        ("prime.other", "at prime.other. There are: prime.all.approve."),
        ("prime.all.draft", "at prime.all.draft."),
        ("prime.all.iter_x.approve", "at prime.all.iter_x.approve."),
        ("prime.iter_0.all.approve", "at prime.iter_0.all.approve."),
    ],
)
def test_an_answer_for_no_question_is_an_error_before_the_run(
    runs: Runs, key: str, says: str
) -> None:
    draft = {"type": "yield", "name": "draft", "template": "x"}
    result = runs(loop(draft, ask()), answers={key: "stop"})
    assert says in str(result.error)
    assert "prime" not in result.state


def deep(folder: Path, step: dict[str, Any], **on_the_way: Any) -> Path:
    """A document whose question is two documents deeper."""
    write(folder / "sub" / "last.yml", step)
    write(folder / "sub" / "middle.yml", {"type": "use", "name": "last", "path": "last.yml"})
    use = {"type": "use", "name": "middle", "path": "sub/middle.yml", **on_the_way}
    return write(folder / "main.yml", {"type": "yield", "name": "first", "template": "x"}, use)


def test_a_missing_default_two_documents_deeper_is_found_before_the_run(tmp_path: Path) -> None:
    result = answered(deep(tmp_path, ask()), no_ask=True)
    assert result.error == (
        "Nobody is asked in this run, and these questions have no default: "
        "prime.middle.last.approve. Give each a 'default', or an answer with --answers."
    )
    assert "prime" not in result.state
    key = "prime.middle.last.approve"
    result = answered(deep(tmp_path, ask()), {key: "stop"}, no_ask=True)
    assert result.error is None
    assert "No step asks a question at" in str(answered(tmp_path / "main.yml", {key + "s": 1}).error)


def test_a_resumed_run_that_had_ended_well_still_needs_the_defaults(tmp_path: Path) -> None:
    path = write(tmp_path / "main.yml", with_default())
    first = answered(path, no_ask=True)
    write(path, with_default(), ask("new"))
    again = answered(path, no_ask=True, resume=True, initial_state=first.state)
    assert "have no default: prime.new." in str(again.error)


def test_an_on_error_makes_a_missing_default_a_warning(tmp_path: Path, runs: Runs) -> None:
    for result in (
        answered(deep(tmp_path, ask(), on_error="skip"), no_ask=True),
        runs({**ask(), "on_error": "skip"}, no_ask=True),
    ):
        assert result.ok
        assert "have no default: prime." in " ".join(result.warnings)


def test_a_missing_field_is_named(runs: Runs) -> None:
    fields = {
        "what": {"options": ["a", "b"], "default": "a"},
        "why": {},
        "never": {"when": "what == 'b'"},
    }
    assert "prime.approve (why)." in str(runs(ask(fields=fields), no_ask=True).error)


def test_who_says_nothing_asks_nobody(tmp_path: Path) -> None:
    path = write(tmp_path / "main.yml", with_default())
    result = run(RunRequest(path, None, None, dry_run=False, validate_only=False))
    assert result.state["prime"]["approve"]["value"] == "stop"


def test_a_profile_switches_a_step_to_ask_and_off(tmp_path: Path) -> None:
    path = write(tmp_path / "main.yml", {**ask(), "provider": "json", "params": {"question": "Go?"}})
    (tmp_path / "profiles").mkdir()
    profile = tmp_path / "profiles" / "p.yml"
    profile.write_text(yaml.safe_dump({"effects": {"approve": {"provider": "ask"}}}))
    missing = answered(path, no_ask=True, profile_name="p")
    assert "have no default: prime.approve." in str(missing.error)
    result = answered(path, {"prime.approve": "go"}, profile_name="p")
    assert result.state["prime"]["approve"]["value"] == "go"
    write(path, ask())
    profile.write_text(yaml.safe_dump({"effects": {"approve": {"enabled": False}}}))
    assert answered(path, no_ask=True, profile_name="p").error is None


def test_a_resumed_run_needs_no_default_for_what_is_answered(tmp_path: Path) -> None:
    broken = {"type": "tool", "name": "then", "provider": "json", "params": {"input": "{"}}
    path = write(tmp_path / "main.yml", ask(), broken)
    first = answered(path, {"prime.approve": "stop"})
    assert not first.ok
    write(path, ask(), {"type": "yield", "name": "then", "template": "{{prime.approve.value}}"})
    second = answered(path, no_ask=True, resume=True, initial_state=first.state)
    assert (second.error, second.state["prime"]["then"]["value"]) == (None, "stop")


def test_a_run_from_a_later_step_takes_the_same_answers(tmp_path: Path) -> None:
    then = {"type": "yield", "name": "then", "template": "{{prime.approve.value}}"}
    path = write(tmp_path / "main.yml", ask(), then)
    given = {"prime.approve": "stop"}
    first = answered(path, given)
    for answers, no_ask in ((given, False), (None, True)):
        state = json.loads(json.dumps(first.state))
        again = answered(
            path, answers, no_ask=no_ask, initial_state=state, from_path="prime.then"
        )
        assert (again.error, again.state["prime"]["then"]["value"]) == (None, "stop")


def test_a_dry_run_asks_nothing(runs: Runs) -> None:
    result = runs(ask(), dry_run=True, no_ask=True)
    assert (result.error, result.state["prime"]["approve"]["value"]) == (None, None)


def test_what_cleans_up_after_a_stop_takes_the_default() -> None:
    answers = Answers(no_ask=False)
    token = get_token()
    with token.cleanup():
        assert answers.take("prime.approve", QUESTION) is None
        token.request()
        try:
            taken = answers.take("prime.approve", QUESTION)
        finally:
            token.reset()
    assert taken is not None and taken.source == "default"


@pytest.mark.parametrize(
    ("text", "says"),
    [
        ("- a", "must have the path of a step and its answer on each line"),
        ("", "must have the path of a step"),
        ("1: a", "must have the path of a step"),
        ("a: [", "isn't valid YAML or JSON: "),
        ("a: 1\na: 2", "isn't valid YAML or JSON: "),
    ],
)
def test_a_file_without_answers_is_an_error(tmp_path: Path, text: str, says: str) -> None:
    file = tmp_path / "answers.yml"
    file.write_text(text)
    with pytest.raises(ValueError, match=re.escape(says)):
        read_answers(file)
    with pytest.raises(ValueError, match="Could not read"):
        read_answers(tmp_path / "nothere.yml")


def cof(*args: str) -> tuple[int, str]:
    result = CliRunner().invoke(app, ["run", *args])
    text = re.sub(r"\x1b\[[0-9;]*m", "", result.output)
    return result.exit_code, " ".join(text.split())


def test_cof_run_reads_the_answers_and_last_uses_them_again(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    steps = [ask(), with_default("again")]
    (tmp_path / "main.yml").write_text(yaml.safe_dump({"effects": steps}))
    (tmp_path / "answers.json").write_text('{"prime.approve": "publish"}')
    out = tmp_path / "out.json"
    code, said = cof("main.yml", "--answers", "answers.json", "--no-ask", "--out", "out.json")
    assert code == 0, said
    assert (code, json.loads(out.read_text())["prime"]["approve"]["value"]) == (0, "publish"), said
    out.unlink()
    # The run view would leave the answers out.
    stash = read_last_run()
    assert stash is not None and "answers from a file" in stash.blocked_reason
    code, said = cof("--last")
    assert (code, json.loads(out.read_text())["prime"]["again"]["value"]) == (0, "stop"), said
    code, said = cof("main.yml", "--no-ask")
    assert (code, "have no default: prime.approve." in said) == (1, True)
    code, said = cof("main.yml", "--answers", "nothere.yml")
    assert (code, "--answers: Could not read nothere.yml" in said) == (1, True)
