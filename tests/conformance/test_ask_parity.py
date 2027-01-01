"""``ask`` steps with ``--answers``, ``--no-ask`` and stdin, the same on both engines (#1052).

Each document runs with the same options in both. Compared are what the program
says, its exit code, the state and the events, but for times and ids.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import time
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import IO, Any

import pytest
import yaml

from . import harness
from .normalize import assert_events_equal, normalize

ENGINES = ("cof", "electricity")

Files = dict[str, Any]


def ask(name: str = "go", *, then: Mapping[str, Any] | None = None, **params: Any) -> dict[str, Any]:
    params = params or {"question": "Publish?", "options": ["publish", "stop"]}
    return {"type": "tool", "name": name, "provider": "ask", "params": params, **(then or {})}


GO = ask()
WITH_DEFAULT = ask(question="Publish?", options=["publish", "stop"], default="stop")
#: Those that wait for a person, but not for long.
SOON = ask(question="Publish?", options=["publish", "stop"], default="stop", countdown="1s")
SOON_NOTHING = ask(question="Publish?", options=["publish", "stop"], countdown="1s")


def shell(name: str, command: str, argument: str) -> dict[str, Any]:
    params = {"command": command, "args": [argument], "allowed_commands": [command]}
    return {"type": "tool", "name": name, "provider": "shell", "params": params}


FAILS = {"type": "tool", "name": "broken", "provider": "json", "params": {"input": "{"}}


def document(*effects: Any, **keys: Any) -> dict[str, Any]:
    return {"effects": list(effects), **keys}


def loop(*body: Any, **keys: Any) -> dict[str, Any]:
    each = {"in": "input.items", "as": "item"}
    return {"type": "loop", "name": "all", "each": each, "body": list(body), **keys}


ITEMS = ["-e", "items=[1, 2, 3]"]


#: The design's example: a draft, the question, and again until the answer is "publish".
NOTES = """
name: notes
effects:
  - type: loop
    name: notes
    min_iterations: 1
    max_iterations: 5
    while: {mode: cel, expr: "state.prime.approve.value.what == 'change'"}
    body:
      - {type: yield, name: draft, template: "Draft {{iter.count}}: {{prime.notes.prev.approve.value.change}}"}
      - type: tool
        name: approve
        provider: ask
        params:
          title: Release notes
          details: "{{{prime.draft.value}}}"
          countdown: 2h
          fields:
            what:
              question: "What should happen?"
              options: [{value: publish, label: Publish}, {value: change, label: Change Something}, stop]
            change: {question: "What should change?", when: "what == 'change'"}
  - {type: yield, name: done, template: "{{{prime.notes.last.draft.value}}}"}
"""


def planned(
    *, own: Sequence[Any] = (), before: Sequence[Any] = (), plan: Sequence[Any] = (GO,), **keys: Any
) -> Files:
    """A reflector whose *plan* asks. *before* are its own steps before the one that plans."""
    plans = {"done": False, "effects": list(plan)}, {"done": True, "effects": []}
    replies = [{"text": yaml.safe_dump(plan), "tokens_sent": 1, "tokens_received": 1} for plan in plans]
    inner = {"type": "prompt", "name": "propose_steps", "template": "x"}
    reflector = {
        "type": "reflector", "name": "plan", "prime_template": "Plan it.", "max_repairs": 0,
        "effects": [*before, inner], **keys,
    }  # fmt: skip
    scripted = {"replies_file": "replies.yml"}
    return {
        "doc.yml": document(*own, reflector, adapter="scripted", model="m"),
        "replies.yml": {"prime.plan.inner.propose_steps": replies},
        "config.json": {"runtime": {"adapters": {"scripted": scripted}}},
    }


def deep(step: Any, **on_the_way: Any) -> Files:
    """A document whose question is two documents deeper."""
    first = {"type": "yield", "name": "first", "template": "x"}
    return {
        "doc.yml": document(first, {"type": "use", "name": "middle", "path": "sub/middle.yml", **on_the_way}),
        "sub/middle.yml": document({"type": "use", "name": "last", "path": "last.yml"}),
        "sub/last.yml": document(step),
    }


def profiled(step: Any, **change: Any) -> Files:
    runtime = {"concurrency_groups": {"g": 1}}
    return {"doc.yml": document(step, runtime=runtime), "profiles/p.yml": {"effects": {"go": change}}}


X = {"type": "yield", "name": "x", "template": "x"}
TYPO = ask(question="Publish?", optoins=["publish", "stop"])
OF_ANOTHER = {**GO, "provider": "json", "params": {"question": "Go?"}}
TREE = {"runtime": {"max_concurrency": 1}}
EXPECTS = {"mode": "cel", "expr": "value == 'publish'"}

#: What a run is of, its answers, and its other options.
RUNS: dict[str, tuple[Files, Any, Sequence[str]]] = {
    "a loop until the answer is publish": (
        {"doc.yml": NOTES},
        {
            "prime.notes.approve": [
                {"what": "change", "change": "Shorter"},
                {"what": "Change Something", "change": "Longer"},
                {"what": "publish"},
            ]
        },
        (),
    ),
    "the defaults": ({"doc.yml": document(WITH_DEFAULT)}, None, ["--no-ask"]),
    "an answer before the defaults": (
        {"doc.yml": document(WITH_DEFAULT, {**WITH_DEFAULT, "name": "again"})},
        {"prime.again": "publish"},
        ["--no-ask"],
    ),
    "the countdown ends": ({"doc.yml": document(SOON)}, None, ()),
    "the countdown ends without a default": (
        {"doc.yml": document({**SOON_NOTHING, "on_error": "continue"}, X)}, None, (),
    ),
    "the countdown ends at the same time": (
        {"doc.yml": document({"type": "dynamic", "name": "both", "flow": "tree", "effects": [SOON, {**SOON, "name": "too"}]})},
        None,
        (),
    ),
    "no default": ({"doc.yml": document(GO)}, None, ["--no-ask"]),
    "fields without a default": (
        {"doc.yml": document(ask(fields={"a": {"default": "x"}, "b": {}, "c": {"when": "a == 'y'"}}))},
        None,
        ["--no-ask"],
    ),
    "no default that an on_error takes": (
        {"doc.yml": document({**GO, "on_error": "skip"})}, None, ["--no-ask"],
    ),
    "no default two documents deeper": (deep(GO), None, ["--no-ask"]),
    "no default two documents deeper, and an on_error": (
        deep(GO, on_error="skip"), None, ["--no-ask"],
    ),
    "an answer two documents deeper": (deep(GO), {"prime.middle.last.go": "stop"}, ["--no-ask"]),
    "a list that has run out": (
        {"doc.yml": document(loop(WITH_DEFAULT))}, {"prime.all.go": ["stop", "publish"]}, ["--no-ask", *ITEMS],
    ),
    # All of its passes write into one node of the state.
    "a list that has run out, in a loop without a name": (
        {"doc.yml": document({key: value for key, value in loop(GO).items() if key != "name"})}, {"prime.go": ["stop"]}, ITEMS,
    ),
    "passes at the same time, each with its answer": (
        {"doc.yml": document(loop(GO, flow="tree"))},
        {f"prime.all.iter_{n}.go": answer for n, answer in enumerate(("stop", "publish", "stop"))},
        ITEMS,
    ),
    "a pass before all passes": (
        {"doc.yml": document(loop(GO))}, {"prime.all.go": "stop", "prime.all.iter_1.go": "Publish"}, ITEMS,
    ),
    "a wrong answer": (
        {"doc.yml": document(ask(fields={"a": {"options": ["x", "y"]}, "b": {"type": "integer"}}))},
        {"prime.go": {"a": "xx", "b": "many", "d": 1}},
        (),
    ),
    "an answer to no question": ({"doc.yml": document(loop(GO))}, {"prime.all.og": "stop"}, ITEMS),
    "an answer where nobody asks": (
        {"doc.yml": document({"type": "yield", "name": "a", "template": "x"})}, {"prime.a": 1}, (),
    ),
    "an answer that YAML makes a date of": (
        {"doc.yml": document(ask(question="When?", format="date"))}, "prime.go: 2026-12-30", (),
    ),
    "a plan that may ask": (
        planned(allow_tools=["ask"]), {"prime.plan.generated.iter_0.go": "publish"}, (),
    ),
    "a plan that may ask, with the defaults": (planned(allow_tools=["ask"]), None, ["--no-ask"]),
    "a plan that may not ask": (planned(), {"prime.plan.generated.iter_0.go": "publish"}, ()),
    "a plan that may not ask, though its document does": (
        planned(own=[GO]), {"prime.go": "stop", "prime.plan.generated.iter_0.go": "publish"}, (),
    ),
    "no default in the own steps of a reflector": (
        planned(own=[X], before=[GO], plan=[X]), None, ["--no-ask"],
    ),
    "a default in the own steps of a reflector": (
        planned(before=[WITH_DEFAULT], plan=[X]), None, ["--no-ask"],
    ),
    "an answer for the own steps of a reflector": (
        planned(before=[GO], plan=[X]), {"prime.plan.inner.go": ["publish", "stop"]}, ["--no-ask"],
    ),
    "no default in a document that the own steps of a reflector use": (
        {
            **planned(own=[X], before=[{"type": "use", "name": "deeper", "path": "deeper.yml"}], plan=[X]),
            "deeper.yml": document(GO),
        },
        None,
        ["--no-ask"],
    ),
    "a plan with a mistake in its form": (
        planned(plan=[X, TYPO], allow_tools=["ask"]), None, ["--no-ask"],
    ),
    "a profile that makes a step in a loop ask, without a default": (
        {"doc.yml": document(X, loop(OF_ANOTHER)), "profiles/p.yml": {"effects": {"all.go": {"provider": "ask"}}}},
        None,
        ["--profile", "p", "--no-ask", *ITEMS],
    ),
    "a profile that makes a step of a reflector ask, without a default": (
        {
            **planned(own=[X], before=[OF_ANOTHER], plan=[X]),
            "profiles/p.yml": {"effects": {"plan.go": {"provider": "ask"}}},
        },
        None,
        ["--profile", "p", "--no-ask"],
    ),
    "a profile that makes a step ask": (
        profiled(OF_ANOTHER, provider="ask"), {"prime.go": "yes"}, ["--profile", "p"],
    ),
    "a profile that makes a step ask, without a default": (
        profiled(OF_ANOTHER, provider="ask"), None, ["--profile", "p", "--no-ask"],
    ),
    "a profile that makes a step ask that can't": (
        profiled(
            {**OF_ANOTHER, "timeout_ms": 9, "retries": {"max_attempts": 2, "backoff_ms": 0}, "group": "g"},
            provider="ask", model="m",
        ),
        {"prime.go": "yes"},
        ["--profile", "p"],
    ),
    "a profile that makes a step ask that has one attempt": (
        profiled({**OF_ANOTHER, "retries": {"max_attempts": 1}}, provider="ask"),
        {"prime.go": "yes"},
        ["--profile", "p"],
    ),
    "a profile that switches it off": (
        profiled(GO, enabled=False), None, ["--profile", "p", "--no-ask"],
    ),
    "in the finally of a run that failed": (
        {"doc.yml": document(FAILS, **{"finally": [{**WITH_DEFAULT, "name": "clean"}]})},
        {"prime.clean": "publish"},
        (),
    ),
    "in the finally of a run that failed, without an answer": (
        {"doc.yml": document(FAILS, **{"finally": [{**SOON, "name": "clean"}]})}, None, (),
    ),
    "an answer that passes its expect": (
        {"doc.yml": document({**GO, "expect": EXPECTS})}, {"prime.go": "publish"}, (),
    ),
    "an answer that fails its expect": (
        {"doc.yml": document({**GO, "expect": EXPECTS})}, {"prime.go": "stop"}, (),
    ),
    "files and folders": (
        {
            "doc.yml": document(
                *(
                    ask(name, question="Where?", format=kind, then={"on_error": "continue"})
                    for name, kind in (
                        ("a", "file"), ("b", "file"), ("c", "folder"), ("d", "folder"), ("e", "file"),
                        ("f", "file"),
                    )
                )
            ),
            "sub/x.txt": "x",
            "home/own.txt": "x",
        },
        {
            "prime.a": "sub/x.txt", "prime.b": "sub", "prime.c": "sub", "prime.d": "nothere",
            "prime.e": "~/own.txt", "prime.f": "x\0y",
        },
        (),
    ),
    "a form that is known when it runs": (
        {
            "doc.yml": document(
                {"type": "tool", "name": "found", "provider": "json", "params": {"input": '["a", "b"]'}},
                ask(question="Which of {{input.x}}?", options={"from": "prime.found.value"}, default="{{input.x}}"),
                {
                    "type": "tool", "name": "more", "provider": "ask", "on_error": "continue",
                    "params": {"question": "Which?"}, "params_json": '{"options": ["{{input.x}}"], "max_output_mb": 1}',
                },
                {
                    "type": "tool", "name": "wrong", "provider": "ask", "on_error": "continue",
                    "params": {"question": "Which?", "default": "{{input.x}}", "type": "integer"},
                },
            )
        },
        {"prime.more": "B"},
        ["--no-ask", "-e", "x=b"],
    ),
}  # fmt: skip


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


class Engines:
    def __init__(self, folder: Path, binary: Path, files: Files) -> None:
        self.folder = folder
        self.binary = binary
        (folder / "home").mkdir(exist_ok=True)
        for name, content in {"config.json": {}, **files}.items():
            text = content if isinstance(content, str) else yaml.safe_dump(content, sort_keys=False)
            if name.endswith(".json"):
                text = json.dumps(content)
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            (folder / name).write_text(text, encoding="utf-8")

    def answers(self, given: Any) -> list[str]:
        """The option that gives them."""
        if given is None:
            return []
        text = given if isinstance(given, str) else json.dumps(given)
        (self.folder / "answers.yml").write_text(text, encoding="utf-8")
        return ["--answers", "answers.yml"]

    def program(self, engine: str, *options: str) -> tuple[list[str], dict[str, str]]:
        """*engine* with ``run`` and *options*, and its environment; ``--profile p`` is
        the file for electricity."""
        program = [sys.executable, "-m", "circuitry.cli.app"]
        if engine == "electricity":
            program = [str(self.binary)]
            options = tuple(
                "profiles/p.yml" if before == "--profile" else option
                for before, option in zip(("", *options), options, strict=False)
            )
        kept = {
            name: value
            for name, value in os.environ.items()
            if name not in harness.CREDENTIAL_ENV_VARS and not name.startswith("CIRCUITRY_")
        }
        return [*program, "run", *options], {**kept, "HOME": str(self.folder / "home")}

    def start(
        self, engine: str, *options: str, stdin: IO[bytes] | int = subprocess.DEVNULL
    ) -> subprocess.Popen[str]:
        program, env = self.program(engine, *options)
        return subprocess.Popen(
            program,
            cwd=self.folder,
            env=env,
            stdin=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

    def begun(
        self, engine: str, *options: str, stdin: IO[bytes] | int = subprocess.DEVNULL
    ) -> subprocess.Popen[str]:
        """A run of the document, just started."""
        return self.start(engine, *self.of_document(*options), stdin=stdin)

    def of_document(self, *options: str) -> list[str]:
        """What a run of the document is started with; nothing is there of the last one."""
        for name in ("out.json", "events.jsonl"):
            (self.folder / name).unlink(missing_ok=True)
        saved = ["--config", "config.json", "--out", "out.json", "--events", "events.jsonl"]
        return ["doc.yml", *saved, *options]

    def told(self, engine: str, *options: str, stdin: bytes = b"") -> dict[str, Any]:
        """What a run of the document comes to."""
        given = self.folder / "stdin"
        given.write_bytes(stdin)
        with open(given, "rb") as stream:
            return self.ended(self.begun(engine, *options, stdin=stream))

    def ended(self, process: subprocess.Popen[str]) -> dict[str, Any]:
        try:
            said, _ = process.communicate(timeout=60)
        finally:
            process.kill()
        return self.saved(process.returncode, said)

    def saved(self, code: int, said: str) -> dict[str, Any]:
        """What a run has come to that has ended with *code*, and *said* this on stdout."""
        out, events = self.folder / "out.json", self.folder / "events.jsonl"
        return {
            "code": code,
            "said": json.loads(said),
            # A run that never began writes none.
            "state": json.loads(out.read_text(encoding="utf-8")) if out.exists() else {},
            "events": events.read_text(encoding="utf-8") if events.exists() else "",
        }

    def both(self, *options: str, stdin: bytes = b"") -> dict[str, Any]:
        """What both engines tell, once it is the same."""
        cof, electricity = (self.told(engine, *options, stdin=stdin) for engine in ENGINES)
        assert_same(cof, electricity)
        return cof


def assert_same(cof: dict[str, Any], electricity: dict[str, Any]) -> None:
    assert (cof["code"], cof["said"]) == (electricity["code"], electricity["said"])
    states = [normalize(told["state"]) for told in (cof, electricity)]
    assert states[0] == states[1]
    prime = [json.dumps(state.get("prime")) for state in states]
    assert prime[0] == prime[1], "the keys are in another order"
    assert bool(cof["events"]) == bool(electricity["events"])
    if cof["events"]:
        assert_events_equal(electricity["events"], cof["events"])


@pytest.mark.parametrize("name", RUNS)
def test_both_engines_ask_alike(tmp_path: Path, electricity_binary: Path, name: str) -> None:
    files, answers, options = RUNS[name]
    engines = Engines(tmp_path, electricity_binary, files)
    engines.both(*engines.answers(answers), *options)


def test_the_loop_goes_on_until_the_answer_is_publish(
    tmp_path: Path, electricity_binary: Path
) -> None:
    files, answers, _ = RUNS["a loop until the answer is publish"]
    engines = Engines(tmp_path, electricity_binary, files)
    told = engines.both(*engines.answers(answers))
    prime = told["state"]["prime"]
    assert prime["done"]["value"].startswith("Draft ")
    assert [prime["notes"][f"iter_{n}"]["approve"]["value"] for n in range(3)] == [
        {"what": "change", "change": "Shorter"},
        {"what": "change", "change": "Longer"},
        {"what": "publish", "change": None},
    ]
    events = [json.loads(line) for line in told["events"].splitlines()]
    assert [each["path"] for each in events if each["ev"] == "answer"] == [
        f"prime.notes.iter_{n}.approve" for n in range(3)
    ]


def test_a_plan_asks_only_with_allow_tools(tmp_path: Path, electricity_binary: Path) -> None:
    for number, (keys, says) in enumerate(
        (({}, "'allow_tools: [ask]' on prime.plan"), ({"allow_tools": ["ask"]}, None))
    ):
        folder = tmp_path / str(number)
        folder.mkdir()
        engines = Engines(folder, electricity_binary, planned(own=[GO], **keys))
        answers = {"prime.go": "stop", "prime.plan.generated.iter_0.go": "publish"}
        told = engines.both(*engines.answers(answers))
        error = told["said"]["error"]
        assert error is None if says is None else says in error


@pytest.mark.parametrize(
    ("name", "step"),
    [
        ("no default in the own steps of a reflector", "prime.plan.inner.go"),
        (
            "no default in a document that the own steps of a reflector use",
            "prime.plan.inner.deeper.go",
        ),
        ("a profile that makes a step in a loop ask, without a default", "prime.all.go"),
        ("a profile that makes a step of a reflector ask, without a default", "prime.plan.inner.go"),
    ],
)
def test_a_missing_default_is_found_before_the_first_step(
    tmp_path: Path, electricity_binary: Path, name: str, step: str
) -> None:
    files, _, options = RUNS[name]
    told = Engines(tmp_path, electricity_binary, files).both(*options)
    assert f"these questions have no default: {step}. " in told["said"]["error"]
    assert "x" not in told["state"].get("prime", {})


def test_no_step_of_a_plan_with_a_mistake_in_its_form_runs(
    tmp_path: Path, electricity_binary: Path
) -> None:
    files, _, options = RUNS["a plan with a mistake in its form"]
    told = Engines(tmp_path, electricity_binary, files).both(*options)
    assert "Did you mean 'options'?" in told["said"]["error"]
    assert "prime.plan.generated.iter_0.x" not in told["events"]
    plan = told["state"]["prime"]["plan"]
    assert "x" not in plan["generated"]["iter_0"]
    assert plan["inner"]["propose_steps"]["value"]


def test_a_question_takes_no_place_from_other_steps(
    tmp_path: Path, electricity_binary: Path
) -> None:
    slow = shell("slow", "sleep", "1")
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [slow, GO]}
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(tree, **TREE)})
    for engine in ENGINES:
        told = engines.told(engine, *engines.answers({"prime.both.go": "stop"}))
        events = [json.loads(line) for line in told["events"].splitlines()]
        ended = [each["path"] for each in events if each["ev"] == "end"]
        assert ended[:2] == ["prime.both.go", "prime.both.slow"], engine


def test_a_resumed_run_asks_nothing_twice(tmp_path: Path, electricity_binary: Path) -> None:
    steps = document(GO, shell("then", "cat", "there"))
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": steps})
    first = engines.both(*engines.answers({"prime.go": "stop"}))
    assert first["code"] == 1
    (tmp_path / "there").write_text("x", encoding="utf-8")
    (tmp_path / "saved.json").write_text(json.dumps(first["state"]), encoding="utf-8")
    second = engines.both("--state", "saved.json", "--resume", "x", "--no-ask")
    assert (second["code"], second["state"]["prime"]["go"]["value"]) == (0, "stop")


@pytest.mark.parametrize(
    ("files", "step"),
    [
        (
            {"doc.yml": document(shell("then", "cat", "there"), **{"finally": [GO]})},
            "prime.go",
        ),
        (
            planned(before=[GO], plan=[shell("then", "cat", "there")], allow_tools=["shell"]),
            "prime.plan.inner.go",
        ),
    ],
    ids=["a finally", "the own steps of a reflector"],
)
def test_a_resumed_run_needs_a_default_for_what_it_asks_again(
    tmp_path: Path, electricity_binary: Path, files: Files, step: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, files)
    first = engines.both(*engines.answers({step: "stop"}))
    assert first["code"] == 1
    (tmp_path / "there").write_text("x", encoding="utf-8")
    (tmp_path / "saved.json").write_text(json.dumps(first["state"]), encoding="utf-8")
    second = engines.both("--state", "saved.json", "--resume", "x", "--no-ask")
    assert f"these questions have no default: {step}. " in second["said"]["error"]
    assert "prime.then" not in second["events"]


@pytest.mark.skipif(os.name == "nt", reason="Windows has no SIGINT for one process")
def test_what_cleans_up_after_a_stop_takes_the_default(
    tmp_path: Path, electricity_binary: Path
) -> None:
    in_a_document = {"type": "use", "name": "deeper", "path": "clean.yml"}
    files = {
        "doc.yml": document(shell("waits", "sleep", "50"), **{"finally": [in_a_document, {**GO, "name": "last"}]}),
        "clean.yml": document(
            {"type": "yield", "name": "x", "template": "x"}, **{"finally": [WITH_DEFAULT]}
        ),
    }
    engines = Engines(tmp_path, electricity_binary, files)
    ends = []
    for engine in ENGINES:
        events = tmp_path / "events.jsonl"
        for file in (events, tmp_path / "out.json"):
            file.unlink(missing_ok=True)
        saved = ("--config", "config.json", "--out", "out.json", "--events", "events.jsonl")
        process = engines.start(engine, "doc.yml", *saved)
        deadline = time.monotonic() + 30
        while not (events.exists() and "prime.waits" in events.read_text(encoding="utf-8")):
            if time.monotonic() > deadline or process.poll() is not None:
                process.kill()
                pytest.fail(f"{engine} never got to its first step")
            time.sleep(0.05)
        time.sleep(0.3)
        process.send_signal(signal.SIGINT)
        told = engines.ended(process)
        prime = told["state"]["prime"]
        asked = prime["deeper"]["state"]["prime"]["go"] if "state" in prime["deeper"] else prime["deeper"]
        ends.append((told["code"], told["said"], normalize(asked), normalize(prime["last"])))
    assert ends[0] == ends[1]
    code, _, _, last = ends[0]
    assert code == 130
    # `last` has no default, and nobody is asked.
    assert "the defaults are no answer" in last["meta"]["error"]


@pytest.mark.parametrize("replays", ENGINES)
@pytest.mark.parametrize("writes", ENGINES)
def test_last_takes_the_same_answers(
    tmp_path: Path, electricity_binary: Path, writes: str, replays: str
) -> None:
    steps = document(GO, {**WITH_DEFAULT, "name": "again"})
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": steps})
    first = engines.told(writes, *engines.answers({"prime.go": "publish"}), "--no-ask")
    (tmp_path / "out.json").unlink()
    again = engines.ended(engines.start(replays, "--last"))
    for told in (first, again):
        prime = told["state"]["prime"]
        assert [prime[name]["value"] for name in ("go", "again")] == ["publish", "stop"]
    refused = engines.start(replays, "--last", "--answers", "answers.yml", "--no-ask")
    said, _ = refused.communicate(timeout=60)
    assert "can't be combined with --answers, --no-ask." in " ".join(said.split())


@pytest.mark.parametrize("text", [None, "- a", "", "1: a", "a: 1\na: 2"])
def test_a_file_without_answers_is_the_same_error(
    tmp_path: Path, electricity_binary: Path, text: str | None
) -> None:
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(GO)})
    if text is not None:
        (tmp_path / "wrong.yml").write_text(text, encoding="utf-8")
    ends = []
    for engine in ENGINES:
        process = engines.start(engine, "doc.yml", "--answers", "./wrong.yml")
        said, _ = process.communicate(timeout=60)
        ends.append((process.returncode, " ".join(said.split())))
    assert ends[0] == ends[1]
    assert ends[0][1].startswith("Error: --answers: ")


def test_the_form_of_electricity_that_has_no_such_options_asks_nobody(
    tmp_path: Path, electricity_binary: Path
) -> None:
    Engines(tmp_path, electricity_binary, {"doc.yml": document(WITH_DEFAULT)})
    ended = subprocess.run(
        [str(electricity_binary), "config.json", "doc.yml"],
        cwd=tmp_path,
        env={"PATH": os.environ["PATH"], "HOME": str(tmp_path / "home")},
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert json.loads(ended.stdout)["prime"]["go"]["value"] == "stop", ended.stderr
