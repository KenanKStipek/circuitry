"""``--from``, ``--set`` and ``--until``, the same on both engines (#1106).

A small Ollama answers by the text of the prompt alone. Each document of
``tests/core/run_from_cases.py`` runs once; then both engines start from every
step in its state, go on after a value that was set there, and end after it, and
resume what they left then. Compared are the steps of the state at the end, what
``runtime.last_run`` says about it, the warnings, and the events.
"""

from __future__ import annotations

import hashlib
import json
import os
import random
import re
import subprocess
import sys
import threading
from collections.abc import Iterator, Mapping, Sequence
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.config import resolve_config
from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.saved_state import dumps_saved_state

from . import harness
from .normalize import normalize

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "core"))
from random_run_from_documents import INPUT, NO_ANSWER, document, prompts
from run_from_cases import (
    CHILD_THAT_FAILS,
    DOCUMENTS,
    FAILED_BEFORE,
    FAILED_CHILD,
    FAILED_PASS,
    ONE_FAILS,
    PLANS,
    REFLECTOR_READS_ITS_LAST_PLAN,
    SECOND_PLAN,
    SHARED_NAMES,
    STALE,
    STOPS,
    TWO_WITH_ONE_NAME,
    Replies,
    marked,
    moods,
    steps,
)
from test_run_from_step import settled

#: What is wrong with a text that isn't YAML, each engine's parser says in its own words.
RUNS = {
    **DOCUMENTS,
    **SHARED_NAMES,
    "reflector that reads its last plan": REFLECTOR_READS_ITS_LAST_PLAN,
    **{f"a second plan {what}": SECOND_PLAN.replace("WHAT", what) for what in PLANS if what != "in prose"},
    **{name: document for name, (document, _, _) in STOPS.items()},
}


class _Ollama(BaseHTTPRequestHandler):
    #: The prompts that it doesn't answer.
    fails_at: tuple[str, ...] = ()

    def do_GET(self) -> None:
        self._answer(200, {"models": [{"name": "m"}]})

    def do_POST(self) -> None:
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        prompt = asked["prompt"]
        try:
            if prompt in self.fails_at or NO_ANSWER in prompt:
                raise RuntimeError("no reply")
            text = Replies().generate(prompt=prompt).text
        except RuntimeError as e:
            self._answer(400, {"error": str(e)})
            return
        if len(text) > 200:  # An answer that has the ones before in it grows with each.
            text = hashlib.sha1(text.encode()).hexdigest()
        counts = {"prompt_eval_count": 10, "eval_count": 1}
        self._answer(200, {"response": text, "done": True, **counts})

    def _answer(self, status: int, body: dict[str, Any]) -> None:
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_: Any) -> None:
        pass


@pytest.fixture(scope="module")
def ollama() -> Iterator[str]:
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Ollama)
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


class Engines:
    def __init__(
        self,
        folder: Path,
        binary: Path,
        url: str,
        document: str,
        *,
        files: Mapping[str, str] = {},
        library: Sequence[Mapping[str, str]] = (),
    ) -> None:
        self.folder = folder
        self.binary = binary
        (folder / "home").mkdir()
        adapter = {"base_url": url, "stream": False}
        config = {
            "default_adapter": "ollama",
            "default_model": "m",
            "runtime": {
                "adapters": {"ollama": adapter},
                **({"library": {"sources": list(library)}} if library else {}),
            },
        }
        (folder / "config.json").write_text(json.dumps(config), encoding="utf-8")
        for name, text in {"doc.yml": document, **files}.items():
            (folder / name).parent.mkdir(exist_ok=True)
            (folder / name).write_text(text, encoding="utf-8")

    def both(self, state: Any, *extra: str, **how: Any) -> Any:
        """What both engines tell of a run ``from_path``, ``set_values`` or
        ``until_path``, once it is the same."""
        options = [
            *extra,
            *(["--from", how["from_path"]] if "from_path" in how else []),
            *(o for path, value in how.get("set_values", ()) for o in ("--set", f"{path}.value={value}")),
            *(["--until", how["until_path"]] if "until_path" in how else []),
        ]
        told = [self.cof(state, **how), self.electricity(state, *options)]
        assert not list(_differences(*told))
        cof, electricity = (json.dumps(engine["prime"]) for engine in told)
        assert cof == electricity, "the keys are in another order"
        return told[0]

    def environment(self) -> dict[str, str]:
        kept = {
            name: value
            for name, value in os.environ.items()
            if name not in harness.CREDENTIAL_ENV_VARS and not name.startswith("CIRCUITRY_")
        }
        return {**kept, "HOME": str(self.folder / "home")}

    def cof(self, state: Any, **how: Any) -> Any:
        events = self.folder / "cof.jsonl"
        result = run(
            RunRequest(
                orchestration_path=Path("doc.yml"),
                config=resolve_config(explicit_path=self.folder / "config.json"),
                initial_state=json.loads(json.dumps(state)),
                state_path=None,
                out_path=None,
                dry_run=False,
                validate_only=False,
                events_path=events,
                **how,
            )
        )
        # What was refused before its first step saves nothing.
        saved = json.loads(dumps_saved_state(result.state, pretty=False)) if result.began else {}
        return self._told(saved, result.error, result.warnings, events)

    def electricity(self, state: Any, *options: str) -> Any:
        events, out = self.folder / "electricity.jsonl", self.folder / "out.json"
        out.unlink(missing_ok=True)
        (self.folder / "state.json").write_text(json.dumps(state), encoding="utf-8")
        result = subprocess.run(
            [
                str(self.binary), "run", "doc.yml", "--config", "config.json", "--out", "out.json",
                "--events", events.name, "--state", "state.json", *options,
            ],
            cwd=self.folder,
            env=self.environment(),
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        self.stderr = result.stderr
        told = json.loads(result.stdout)
        saved = json.loads(out.read_text(encoding="utf-8")) if out.exists() else {}
        return self._told(saved, told["error"], told["warnings"], events)

    @staticmethod
    def _told(state: Any, error: Any, warnings: list[str], events: Path) -> Any:
        last_run = state["runtime"]["last_run"] if state else {}
        written = events.read_text(encoding="utf-8") if events.exists() else ""
        events.unlink(missing_ok=True)
        lines = [json.loads(line) for line in written.splitlines()]
        kept = ("ev", "path", "error", "tokens_sent", "effects", "ms", "from")
        lines = [
            {k: v for k, v in line.items() if k in kept and (k != "ms" or line["ev"] == "reused")}
            for line in lines
        ]
        return {
            "prime": normalize(state.get("prime")),
            "last_run": {k: last_run.get(k) for k in ("from", "reused", "stopped_after")},
            "spent": {k: v for k, v in last_run.get("totals", {}).items() if k != "wall_time_s"},
            "error": error,
            "warnings": warnings,
            # The branches of a tree end in any order.
            "events": sorted(json.dumps(line, sort_keys=True) for line in lines),
            "state": state,
        }


def _differences(cof: Any, electricity: Any, path: str = "") -> Iterator[str]:
    if isinstance(cof, dict) and isinstance(electricity, dict):
        for key in sorted({*cof, *electricity} - ({"state"} if not path else set())):
            yield from _differences(cof.get(key, "-"), electricity.get(key, "-"), f"{path}.{key}")
    elif cof != electricity:
        yield f"{path[1:]}: cof {json.dumps(cof)}, electricity {json.dumps(electricity)}"


@pytest.mark.parametrize("name", RUNS)
def test_a_run_from_and_up_to_any_step(
    tmp_path: Path, electricity_binary: Path, ollama: str, name: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, RUNS[name])
    inputs = {"input": {"files": ["p", "q"]}}
    begun = engines.cof(inputs)
    assert begun["error"] is None, begun["error"]
    first = begun["state"]
    problems = []
    for path in steps(first["prime"]):
        for what, cof, electricity in (
            ("from", {"from_path": path}, ["--from", path]),
            ("set", {"set_values": ((path, "mine"),)}, ["--set", f"{path}.value=mine"]),
            (
                "from and until",
                {"from_path": path, "until_path": path},
                ["--from", path, "--until", path],
            ),
        ):
            found = _differences(engines.cof(first, **cof), engines.electricity(first, *electricity))
            problems += [f"{what} {path}: {found}" for found in found]
        for before, state in (("", inputs), (", after a finished run", marked(first))):
            stopped = engines.cof(state, until_path=path)
            found = _differences(stopped, engines.electricity(state, "--until", path))
            problems += [f"until {path}{before}: {found}" for found in found]
            if stopped["error"] is None:
                found = _differences(
                    engines.cof(stopped["state"], resume=True),
                    engines.electricity(stopped["state"], "--resume", "x"),
                )
                problems += [f"until {path}{before}, then --resume: {found}" for found in found]
    assert not problems, f"{len(problems)} differences\n" + "\n".join(problems[:6])


@pytest.mark.parametrize("name", STALE)
def test_what_a_run_up_to_a_step_makes_stale(
    tmp_path: Path, electricity_binary: Path, ollama: str, name: str
) -> None:
    document, step, fails_first, fails_then = STALE[name]
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    whole = engines.both(moods())
    first = engines.both(moods(*fails_first))
    if fails_first:
        assert first["error"] is not None
        left = {**first["state"], **moods(*fails_then)}
        second = engines.both(left, "--resume", "x", resume=True, until_path=step)
    else:
        left = {**marked(first["state"]), **moods(*fails_then)}
        second = engines.both(left, until_path=step)
    assert second["last_run"]["stopped_after"] == step
    third = engines.both({**second["state"], **moods()}, "--resume", "x", resume=True)
    assert third["error"] is None
    # What the steps say, not what they were asked with or how often.
    for path in steps(whole["state"]["prime"]):
        ends = []
        for told in (third, whole):
            node = told["state"]
            for part in path.split("."):
                node = node[part]
            ends.append(node["value"])
        assert ends[0] == ends[1], path


def test_two_steps_with_one_name_after_a_run_that_got_to_the_first(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, TWO_WITH_ONE_NAME)
    for until in ("prime.x", "prime.y"):
        state = engines.both({"input": {}}, until_path=until)["state"]
        mine = (("prime.s", "mine"),)
        ends = [
            engines.both(state, "--resume", "x", resume=True),
            engines.both(state, from_path="prime.s"),
            engines.both(state, from_path="prime.x"),
            engines.both(state, set_values=mine),
            engines.both(state, set_values=mine, from_path=until),
        ]
        for end in ends:
            assert end["error"] is None
            assert end["state"]["prime"]["z"]["value"] == "<z <outer>>"


def _broken(engines: Engines, state: Any, *fails_at: str, **how: Any) -> Any:
    """A run in which these prompts get no answer."""
    _Ollama.fails_at = fails_at
    try:
        return engines.both(state, *(["--resume", "x"] if how else []), **how)
    finally:
        _Ollama.fails_at = ()


def test_a_reflector_that_reads_its_last_plan(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, REFLECTOR_READS_ITS_LAST_PLAN)
    inputs = {"input": {}}
    whole = engines.both(inputs)["state"]
    planned_once = engines.both(inputs, until_path="prime.plan.generated.iter_0.p1")["state"]
    broken = _broken(engines, inputs, "p2")["state"]
    resumed = engines.both(broken, "--resume", "x", resume=True)["state"]
    planning = engines.both(inputs, until_path="prime.plan.inner.propose")["state"]
    assert engines.both(planning, "--resume", "x", resume=True)["error"] is None
    lost = "Start at prime.plan."
    for name, state, path, refused in (
        ("whole", whole, "inner.propose", True),
        ("whole", whole, "generated.iter_0.p1", True),
        ("whole", whole, "generated.iter_1.p1", False),
        ("in the first planning", planning, "inner.propose", False),
        ("planned once", planned_once, "inner.propose", False),
        ("planned once", planned_once, "generated.iter_0.p1", False),
        ("resumed", resumed, "inner.propose", True),
        ("resumed", resumed, "generated.iter_1.p1", False),
    ):
        told = engines.both(state, from_path=f"prime.plan.{path}")
        assert (lost in str(told["error"])) == refused, (name, path, told["error"])
        assert refused or told["error"] is None, (name, path, told["error"])


def test_a_reflector_that_begins_again_finds_no_plan_of_the_run_before(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    """Its first planning reads the last plan, and there is none yet (#1276)."""
    document = REFLECTOR_READS_ITS_LAST_PLAN.replace("max_iterations: 2", "max_iterations: 1")
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    whole = engines.both({"input": {}})["state"]
    for fails_at in ("p1", "p2"):
        broken = _broken(engines, {"input": {}}, fails_at)
        assert broken["error"] is not None
        resumed = engines.both(broken["state"], "--resume", "x", resume=True)["state"]
        assert settled(resumed["prime"]) == settled(whole["prime"]), fails_at


@pytest.mark.parametrize("on_error", ["continue", "break"])
def test_a_pass_whose_failure_was_passed_over(
    tmp_path: Path, electricity_binary: Path, ollama: str, on_error: str
) -> None:
    document = FAILED_PASS.replace("on_error: continue", f"on_error: {on_error}")
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    inputs = {"input": {"files": ONE_FAILS}}
    stopped = engines.both(inputs, until_path="prime.l.iter_0.mail")
    for state in (engines.both(inputs)["state"], stopped["state"]):
        again = engines.both(state, set_values=(("prime.l.iter_0.mail", "mine"),))
        assert again["error"] is None, again["error"]
        assert again["prime"]["l"]["meta"]["failed_passes"] == [1]
        assert again["last_run"]["reused"]["effects"] >= 4


def test_a_child_that_failed_or_was_refused_after_one_that_ran(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(
        tmp_path, electricity_binary, ollama, FAILED_CHILD, files={"child.yml": CHILD_THAT_FAILS}
    )
    failed = engines.both({"input": {"files": ONE_FAILS}})
    assert "a" not in failed["prime"]["child"]
    told = engines.both(failed["state"], from_path="prime.child.b")
    assert "The state has no steps of what prime.child ran." in told["error"]
    child = CHILD_THAT_FAILS.replace("mood: {type: string}", "mood: {type: integer}")
    (tmp_path / "child.yml").write_text(child, encoding="utf-8")
    files = [{"name": "p", "mood": 1}, {"name": "q", "mood": "none"}]
    refused = engines.both({"input": {"files": files}})
    told = engines.both(refused["state"], from_path="prime.child.b")
    assert "prime.child failed before its first step." in told["error"]


def _passes(*lines: str, more: str = "") -> str:
    loop = ["name: l", "on_error: continue", "max_iterations: 60", *lines]
    body = """      - {type: yield, name: a, template: "a {{file}}"}
      - {type: yield, name: b, template: "b {{file}}"}
"""
    text = "effects:\n  - type: loop\n" + "".join(f"    {line}\n" for line in loop)
    return f"{text}    body:\n{body}  - {{type: yield, name: z, template: z}}\n{more}"


EACH_FILE = "each: {in: input.files, as: file}"
THREE_TIMES = 'while: {mode: cel, expr: "state.iter.count < 3"}'


@pytest.mark.parametrize(
    ("document", "step", "change"),
    [
        (_passes(EACH_FILE), "l.iter_2.b", ["p"]),
        (_passes(EACH_FILE), "l.iter_0.b", []),
        (_passes(EACH_FILE), "l.iter_0.b", None),
        (_passes(EACH_FILE), "l.iter_1.b", ["p"] * 61),
        (_passes(EACH_FILE, "flow: tree"), "l.iter_2.b", ["p"]),
        (_passes(EACH_FILE).replace("    name: l\n", ""), "b", ["p"]),
        (_passes(EACH_FILE.replace("file}", "file, truncate: true}")), "l.iter_2.b", 2),
        (_passes(THREE_TIMES), "l.iter_2.b", 2),
        (REFLECTOR_READS_ITS_LAST_PLAN, "plan.generated.iter_1.p2", 1),
    ],
    ids=[
        "each", "nothing", "no list", "too many", "tree", "without a name", "truncated", "while",
        "reflector",
    ],
)  # fmt: skip
def test_a_pass_that_is_not_there_any_more(
    tmp_path: Path, electricity_binary: Path, ollama: str, document: str, step: str, change: Any
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    first = engines.both({"input": {"files": ["p", "q", "r"]}})
    assert first["error"] is None, first["error"]
    state, forced = first["state"], []
    if isinstance(change, int):
        lower = re.sub("max_iterations: [0-9]+", f"max_iterations: {change}", document)
        (tmp_path / "doc.yml").write_text(lower, encoding="utf-8")
        forced = ["--force"]
    else:
        state["input"] = {"files": change}
    told = engines.both(state, *forced, from_path=f"prime.{step}")
    assert re.match("There is no (pass|iteration) [0-9] of .* any more[.] ", told["error"])


@pytest.mark.parametrize(
    ("around", "path"),
    [
        ("{type: dynamic, name: g, on_error: continue, effects: [BODY], finally: [LAST]}", "g"),
        ('{type: if, name: g, on_error: continue, if: {mode: cel, expr: "true"}, then: [BODY]}', "g"),
        ('{type: if, on_error: continue, if: {mode: cel, expr: "true"}, then: [BODY]}', ""),
        ("{type: loop, name: g, on_error: continue, OUTER, body: [BODY]}", "g.iter_1"),
        ("{type: loop, name: g, flow: tree, on_error: continue, OUTER, body: [BODY]}", "g.iter_1"),
        ("{type: loop, on_error: continue, OUTER, body: [BODY]}", ""),
    ],
    ids=["group", "if", "if without a name", "loop", "tree loop", "loop without a name"],
)
def test_nothing_around_a_pass_that_is_not_there_any_more_passes_it_over(
    tmp_path: Path, electricity_binary: Path, ollama: str, around: str, path: str
) -> None:
    body = "[{type: yield, name: a, template: a}, {type: yield, name: b, template: b}]"
    loop = f"{{type: loop, name: l, on_error: continue, {EACH_FILE}, body: {body}}}"
    inside = (
        around.replace("BODY", f"{loop}, {{type: yield, name: y, template: y}}")
        .replace("LAST", "{type: yield, name: last, template: last}")
        .replace("OUTER", "each: {in: input.two, as: n}")
    )
    document = f"effects:\n  - {inside}\n  - {{type: yield, name: z, template: z}}\n"
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    state = engines.both({"input": {"files": ["p", "q", "r"], "two": [1, 2]}})["state"]
    state["input"]["files"] = ["p"]
    place = ".".join(part for part in ("prime", path, "l") if part)
    told = engines.both(state, from_path=f"{place}.iter_2.b")
    assert told["error"] == f"There is no pass 2 of {place} any more. It has 1 now."
    assert "z" not in told["prime"]


def test_a_pass_that_is_not_there_any_more_in_a_child(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    """Neither the ``retries`` nor the ``on_error`` of the ``use`` passes that over."""
    child = "interface: {inputs: {files: {type: array}}, outputs: {}}\n" + _passes(EACH_FILE)
    document = """
runtime: {state: {record_children: true}}
effects:
  - type: dynamic
    name: g
    flow: tree
    on_error: continue
    effects:
      - type: use
        name: child
        path: child.yml
        inputs: {files: {from: input.files}}
        retries: {max_attempts: 2, backoff_ms: 0}
        on_error: skip
      - {type: yield, name: y, template: y}
  - {type: yield, name: z, template: z}
"""
    engines = Engines(tmp_path, electricity_binary, ollama, document, files={"child.yml": child})
    state = engines.both({"input": {"files": ["p", "q", "r"]}})["state"]
    state["input"] = {"files": ["p"]}
    told = engines.both(state, from_path="prime.g.child.l.iter_2.b")
    assert told["error"] == "There is no pass 2 of prime.g.child.l any more. It has 1 now."
    assert "z" not in told["prime"]


@pytest.mark.parametrize("number", ["pass", "passes"])
def test_a_pass_that_no_run_can_have_got_to(
    tmp_path: Path, electricity_binary: Path, ollama: str, number: str
) -> None:
    document = _passes(EACH_FILE).replace("    name: l\n", "")
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    state = engines.both({"input": {"files": ["p", "q", "r"]}})["state"]
    for value in (50, 2**31, 2**40, -1, "2", True, 2.0, None):
        state["prime"]["meta"]["unnamed"]["0"][number] = value
        told = engines.both(state, from_path="prime.b")
        assert (told["error"] is None) == (number == "passes"), value


def test_a_profile_that_disables_a_step_that_is_reused(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(
        tmp_path,
        electricity_binary,
        ollama,
        RUNS["group and tree"],
        files={"profiles/off.yml": "effects: {g.a: {enabled: false}, t.x: {enabled: false}}\n"},
    )
    first = engines.both({"input": {}})
    how = {"profile_name": "off"}
    for step in ("prime.g.b", "prime.t.y"):
        told = engines.both(
            first["state"], "--profile", "profiles/off.yml", from_path=step, **how
        )
        assert told["error"] is None, told["error"]
        assert told["prime"]["g"]["a"] == first["prime"]["g"]["a"]
        assert ("disabled" in told["prime"]["t"]["x"]["meta"]) == (step == "prime.g.b")


#: The steps of each part, all in one place. A profile disables the first and the last one.
_ABC = ", ".join(f"{{type: yield, name: {name}, template: {name}}}" for name in "abc")
_THREE_STEPS = f"""
effects:
  - {{type: loop, name: l, each: {{in: input.files, as: file}}, max_iterations: 9, body: [{_ABC}]}}
  - {{type: loop, name: t, flow: tree, each: {{in: input.files, as: file}}, body: [{_ABC}]}}
  - {{type: if, name: gate, if: {{mode: cel, expr: "true"}}, then: [{_ABC}]}}
"""


@pytest.mark.parametrize("part", ["l", "t", "gate"])
def test_a_reused_step_that_a_profile_disables_is_not_disabled_in_the_record(
    tmp_path: Path, electricity_binary: Path, ollama: str, part: str
) -> None:
    off = "{enabled: false}"
    profile = f"effects: {{{part}.a: {off}, {part}.c: {off}}}\n"
    engines = Engines(
        tmp_path, electricity_binary, ollama, _THREE_STEPS, files={"profiles/off.yml": profile}
    )
    first = engines.both({"input": {"files": ["p", "q"]}})
    step = "prime.gate.b" if part == "gate" else f"prime.{part}.iter_1.b"
    told = engines.both(
        first["state"], "--profile", "profiles/off.yml", from_path=step, profile_name="off"
    )
    assert told["error"] is None, told["error"]

    def record(run: Any) -> Any:
        value = run["prime"][part]["value"]
        return value["effects"] if part == "gate" else value["effects_by_iteration"][1]["executed_effects"]

    a, b, c = record(first)
    assert record(told) == [a, b, {**c, "disabled": True}]


@pytest.mark.parametrize("now", ["off", "on"])
@pytest.mark.parametrize("part", ["l", "t", "gate"])
def test_the_record_says_that_a_reused_step_was_disabled(
    tmp_path: Path, electricity_binary: Path, ollama: str, part: str, now: str
) -> None:
    off = "{enabled: false}"
    profile = f"effects: {{{part}.a: {off}, {part}.c: {off}}}\n"
    engines = Engines(
        tmp_path, electricity_binary, ollama, _THREE_STEPS, files={"profiles/off.yml": profile}
    )
    disabled = ("--profile", "profiles/off.yml"), {"profile_name": "off"}
    options, how = disabled
    first = engines.both({"input": {"files": ["p", "q"]}}, *options, **how)
    step = "prime.gate.b" if part == "gate" else f"prime.{part}.iter_1.b"
    options, how = disabled if now == "off" else ((), {})
    told = engines.both(first["state"], *options, from_path=step, **how)
    assert told["error"] is None, told["error"]

    def records(run: Any) -> list[str]:
        value = run["prime"][part]["value"]
        passes = value["effects_by_iteration"] if part != "gate" else [{"executed_effects": value["effects"]}]
        return [
            " ".join(("-" if step.get("disabled") else "") + step["name"] for step in one["executed_effects"])
            for one in passes
        ]

    ran_now = "-a b -c" if now == "off" else "-a b c"
    assert records(first) == ["-a b -c"] * (1 if part == "gate" else 2)
    assert records(told) == [*records(first)[1:], ran_now]


def test_a_value_that_is_set_and_a_run_of_the_step_take_the_marks_away(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    """Neither ``disabled`` nor ``edited`` says something about an earlier run."""
    document = _THREE_STEPS.replace("name: l,", "name: l, collect: a,")
    profile = "effects: {l.a: {enabled: false}}\n"
    engines = Engines(
        tmp_path, electricity_binary, ollama, document, files={"profiles/off.yml": profile}
    )

    def of_a(run: Any) -> tuple[Any, ...]:
        loop = run["prime"]["l"]
        passes = loop["value"]["effects_by_iteration"]
        marks = [
            sorted({"disabled", "edited"} & loop[f"iter_{n}"]["a"]["meta"].keys())
            + (["off"] if one["executed_effects"][0].get("disabled") else [])
            for n, one in enumerate(passes)
        ]
        return (*marks, loop["collected"]["value"])

    state = {"input": {"files": ["p", "q"]}}
    first = engines.both(state, "--profile", "profiles/off.yml", profile_name="off")
    assert of_a(first) == (["disabled", "off"], ["disabled", "off"], [])
    told = engines.both(first["state"], set_values=(("prime.l.iter_1.a", "mine"),))
    assert of_a(told) == (["disabled", "off"], ["edited"], ["mine"])
    for how in ({}, {"from_path": "prime.l"}, {"from_path": "prime.l.iter_0.a"}):
        assert of_a(engines.both(told["state"], **how)) == ([], [], ["a", "a"])


#: Steps that end in another way once their files or inputs are others.
_TWO_WAYS = """
effects:
  - {type: dynamic, name: group, on_error: continue, effects: [IS_THERE], finally: [IS_THERE_TOO]}
  - {type: loop, name: list, each: {in: input.files, as: file}, body: [{type: yield, name: x, template: x}]}
  - {type: prompt, name: file, on_error: continue, template: {file: {from: input.file}, within: {from: input.folder}}}
  - {type: tool, name: params, on_error: continue, provider: json, params: {mode: parse, input: {from: input.text}}}
"""
_ASKS = """
effects:
  - type: loop
    name: asks
    max_iterations: 2
    while: {mode: model, template: "yes?"}
    body: [{type: tool, name: stop, provider: json, params: {mode: parse, input: "no JSON"}}]
"""


def _spent(run: Any) -> tuple[int, int]:
    return run["spent"]["tokens_sent"], run["spent"]["tokens_received"]


def test_a_loop_that_goes_on_without_a_question_has_spent_nothing(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, _ASKS)
    first = engines.both({"input": {}})
    assert _spent(first) == (10, 1)
    # It goes on in the pass, which fails again.
    again = engines.both(first["state"], "--resume", "x", resume=True)
    assert again["error"] == first["error"]
    assert _spent(again) == (0, 0)
    assert not {"tokens_sent_total", "answer"} & again["prime"]["asks"]["meta"].keys()


def test_a_step_that_runs_says_nothing_about_an_earlier_run(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    is_there = _shell("a", "test -e ok"), _shell("b", "test -e ok")
    document = _TWO_WAYS.replace("IS_THERE_TOO", is_there[1]).replace("IS_THERE", is_there[0])
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    (tmp_path / "f.md").write_text("read", encoding="utf-8")
    inputs = {"file": "f.md", "folder": str(tmp_path), "text": "1"}

    def metas(run: Any) -> dict[str, Any]:
        return {name: run["prime"][name]["meta"] for name in ("group", "list", "file", "params")}

    first = engines.both({"input": inputs})
    before = metas(first)
    assert "finally_error" in before["group"] and "each_in_error" in before["list"]
    assert "params_rendered" in before["params"]
    assert _spent(first) == (10, 1)

    (tmp_path / "ok").touch()
    (tmp_path / "f.md").unlink()
    state = {**first["state"], "input": {**inputs, "text": None, "files": ["p"]}}
    second = engines.both(state)
    after = metas(second)
    assert "finally_error" not in after["group"] and "each_in_error" not in after["list"]
    assert sorted(after["file"]) == ["completed_at", "created_at", "error"]
    assert "params_rendered" not in after["params"]
    assert _spent(second) == (0, 0)

    # A list that isn't there any more has no progress.
    gone = {**second["state"], "input": inputs}
    assert "progress" in after["list"]
    assert "progress" not in metas(engines.both(gone))["list"]


def _shell(name: str, script: str, *args: str, more: str = "") -> str:
    given = json.dumps(["-c", script, *args])
    params = f"{{command: sh, allowed_commands: [sh], args: {given}}}"
    return f"{{type: tool, name: {name}, provider: shell, {more}params: {params}}}"


def _mark(name: str, line: str) -> str:
    """A step that leaves a *line* in a file, as a mail or a payment would."""
    return _shell(name, 'echo "$0" >> marks', line)


_NAME = "{{_timestamp}}-{{_run_id}}"


def _names(state: Any) -> tuple[Any, Any]:
    return state["_timestamp"], state["_run_id"]


def _is_new(state: Any) -> bool:
    """Whether the run has a time and an id of its own."""
    is_time = re.fullmatch(r"\d{8}_\d{6}", state["_timestamp"])
    return bool(is_time) and state["_run_id"] == state["runtime"]["last_run"]["run_id"]


def test_a_step_finds_the_file_that_a_reused_one_has_named_by_the_time(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    effects = [
        _shell("a", 'echo "$1" > "$0"', _NAME, "hi"),
        _shell("b", 'cat "$0"', _NAME),
        _shell("c", 'cat "$0"', _NAME),
    ]
    engines = Engines(
        tmp_path, electricity_binary, ollama, f"effects: [{', '.join(effects)}]\n"
    )
    ran_as = set()

    def values(state: Any, *options: str, **how: Any) -> Iterator[tuple[Any, dict[str, Any]]]:
        """The state after a run of each engine, and the value of each step."""
        for told in (engines.cof(state, **how), engines.electricity(state, *options)):
            assert told["error"] is None, told["error"]
            ran_as.add(told["state"]["runtime"]["last_run"]["run_id"])
            yield told["state"], {name: told["state"]["prime"][name]["value"].strip() for name in "abc"}

    for first, _ in list(values({"input": {}})):
        assert _is_new(first)
        for again, found in values(first, "--from", "prime.b", from_path="prime.b"):
            assert _names(again) == _names(first)
            assert found == {"a": "", "b": "hi", "c": "hi"}
            # One after the other, all have those of the first.
            for third, found_then in values(
                again, "--set", "prime.b.value=x", "--until", "prime.c",
                set_values=(("prime.b", "x"),), until_path="prime.c",
            ):  # fmt: skip
                assert _names(third) == _names(first)
                assert found_then == {"a": "", "b": "x", "c": "hi"}
        for other, _ in values(first):
            assert _is_new(other), "it only begins with the state"
            assert list(other) == list(first)
        for other, _ in values(first, "--until", "prime.c", until_path="prime.c"):
            assert _is_new(other)
    assert len(ran_as) == 2 + 2 * (2 + 4 + 2 + 2), "each run has an id of its own"


@pytest.mark.parametrize("kept", [{}, {"_timestamp": 20261227, "_run_id": None}, {"_timestamp": {"a": "b"}}])
def test_a_state_without_the_time_and_the_id_as_text_gets_new_ones(
    tmp_path: Path, electricity_binary: Path, ollama: str, kept: dict[str, Any]
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, "effects: [{type: yield, name: a, template: a}]\n")
    state = engines.cof({"input": {}})["state"]
    del state["_timestamp"], state["_run_id"]
    state |= kept
    told = [
        engines.cof(state, from_path="prime.a"),
        engines.electricity(state, "--from", "prime.a"),
    ]
    assert all(_is_new(run["state"]) for run in told)
    assert list(told[0]["state"]) == list(told[1]["state"])


#: Waits until the step of both passes has got here, so that they end at about the same time.
_TOGETHER = (
    'touch "here.$0"; n=0; '
    'while [ "$(ls here.* | wc -l)" -lt 2 ] && [ $n -lt 500 ]; do n=$((n+1)); sleep 0.01; done'
)
_IN_A_PASS = "{type: loop, FLOWeach: {in: input.files, as: file}, body: [BODY]}"
_IN_A_BRANCH = "{type: dynamic, name: t, flow: tree, effects: [BODY]}"
_GROUP = "{type: dynamic, name: g, effects: [BODY]}"
_IF = '{type: if, if: {mode: cel, expr: "true"}, then: [BODY]}'
_B = "{type: yield, name: b, template: b}"

#: A document, and commands: the first ones, and the lines that there are after each.
MARKS: dict[str, tuple[str, list[tuple[list[str], list[str]]]]] = {
    "passes that end the step at the same time": (
        _IN_A_PASS.replace("FLOW", "flow: tree, ").replace(
            "BODY", f"{_shell('x', _TOGETHER, '{{file}}')}, {_mark('pay', 'pay {{file}}')}"
        ),
        [(["--until", "prime.x"], [])],
    ),
    "branches that end the step at the same time": (
        _IN_A_BRANCH.replace(
            "BODY",
            ", ".join(
                _IF.replace("BODY", f"{_shell('x', _TOGETHER, n)}, {_mark('pay', n)}") for n in "pq"
            ),
        ),
        [(["--until", "prime.t.x"], [])],
    ),
    "a pass whose failure was passed over": (
        _IN_A_PASS.replace("type: loop", "type: loop, name: l, on_error: continue")
        .replace("FLOW", "flow: tree, ")
        .replace("BODY", f"{_mark('mail', '{{file}}')}, {_shell('x', 'test $0 != q', '{{file}}')}"),
        [
            (["--until", "prime.l.iter_0.mail"], ["p", "q"]),
            (["--set", "prime.l.iter_0.mail.value=x"], ["p", "q"]),
        ],
    ),
    "a branch that --until left": (
        _IN_A_BRANCH.replace("BODY", _GROUP.replace("BODY", f"{_mark('mail', 'mail')}, {_B}")),
        [
            (["--until", "prime.t.g.mail"], ["mail"]),
            (["--set", "prime.t.g.mail.value=x"], ["mail"]),
            # It goes on inside the branch.
            (["--resume", "x"], ["mail"]),
        ],
    ),
    "a loop without a name that --until left": (
        _IN_A_PASS.replace("FLOW", "").replace("BODY", f"{_mark('mail', '{{file}}')}, {_B}"),
        [
            (["--until", "prime.mail"], ["p"]),
            (["--set", "prime.mail.value=x"], ["p", "q"]),
            (["--resume", "x"], ["p", "p", "q", "q"]),
        ],
    ),
    "a step after a failure that was passed over": (
        f"{_shell('a', 'exit 1', more='on_error: skip, ')}, {_mark('mail', 'mail')}, {_B}",
        [
            (["--until", "prime.mail"], ["mail"]),
            (["--set", "prime.mail.value=x"], ["mail"]),
            (["--resume", "x"], ["mail", "mail"]),
        ],
    ),
    "a use that tries again": (
        "{type: use, name: child, path: child.yml, retries: {max_attempts: 2, backoff_ms: 0}}",
        [
            (["--until", "prime.child.b"], ["pay"]),
            (["--from", "prime.child.b"], ["pay", "pay"]),
        ],
    ),
}


@pytest.mark.parametrize("engine", ["cof", "electricity"])
@pytest.mark.parametrize("name", MARKS)
def test_which_steps_run_again(
    tmp_path: Path, electricity_binary: Path, ollama: str, name: str, engine: str
) -> None:
    """The real programs, with steps that can't be undone. All commands but the first start
    from the state that this one saved."""
    effects, commands = MARKS[name]
    document = f"runtime: {{state: {{record_children: true}}}}\neffects: [{effects}]\n"
    fails_later = "if test -e state.json && ! test -e failed; then touch failed; exit 1; fi"
    child = f"effects: [{_mark('pay', 'pay')}, {_shell('b', fails_later)}]\n"
    engines = Engines(
        tmp_path, electricity_binary, ollama, document, files={"child.yml": child}
    )
    (tmp_path / "input.json").write_text('{"input": {"files": ["p", "q"]}}', encoding="utf-8")
    program = [sys.executable, "-m", "circuitry.cli.app"] if engine == "cof" else [str(electricity_binary)]
    for options, lines in commands:
        first = options == commands[0][0]
        result = subprocess.run(
            [
                *program, "run", "doc.yml", "--config", "config.json", *options,
                "--state", "input.json" if first else "state.json",
                "--out", "state.json" if first else "again.json",
            ],
            cwd=tmp_path,
            env=engines.environment(),
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )  # fmt: skip
        assert result.returncode == 0, result.stdout + result.stderr
        marks = tmp_path / "marks"
        found = marks.read_text(encoding="utf-8").split("\n")[:-1] if marks.exists() else []
        assert sorted(found) == lines, options


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_what_branches_note_is_in_the_order_of_the_branches(
    tmp_path: Path, electricity_binary: Path, ollama: str, engine: str
) -> None:
    """Whichever of them gets to a step first: here the first one waits for the second."""
    waits = 'n=0; while [ "$0" = p ] && ! [ -e go ] && [ $n -lt 500 ]; do n=$((n+1)); sleep 0.01; done'
    twice = _IN_A_PASS.replace("FLOW", "").replace("BODY", "{type: yield, name: NAME, template: x}")
    goes = _shell("goes", "touch go")
    body = f"{_shell('waits', waits, '{{file}}')}, {twice.replace('NAME', 'x')}, {goes}"
    passes = _IN_A_PASS.replace("type: loop", "type: loop, name: l").replace("FLOW", "flow: tree, ")
    first = _IF.replace("BODY", f"{_shell('waits', waits, 'p')}, {twice.replace('NAME', 'a')}")
    second = _IF.replace("BODY", f"{twice.replace('NAME', 'b')}, {goes}")
    branches = _IN_A_BRANCH.replace("BODY", f"{first}, {second}")
    document = f"effects: [{passes.replace('BODY', body)}, {_shell('again', 'rm go')}, {branches}]\n"
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    prime = getattr(engines, engine)({"input": {"files": ["p", "q"]}})["state"]["prime"]
    notes = {name: {key: list(prime[name]["meta"][key]) for key in ("unnamed", "writes")} for name in "lt"}
    assert notes == {
        "l": {
            "unnamed": ["iter_0.1", "iter_1.1"],
            "writes": [f"iter_{n}.{name}" for n in (0, 1) for name in ("waits", "x", "goes")],
        },
        "t": {"unnamed": ["0", "0.then.1", "1", "1.then.0"], "writes": ["waits", "a", "b", "goes"]},
    }


def _random_runs(folder: Path, binary: Path, url: str, seed: int, starts: int = 1) -> None:
    """Both engines run a random document, let it break somewhere, and go on from what is
    left: from steps in it, up to one, and after that with ``--resume`` or from another."""
    rng = random.Random(seed)
    folder.mkdir(exist_ok=True)
    text = document(rng, folder)
    engines = Engines(folder, binary, url, text)
    whole = engines.both({"input": INPUT})
    assert whole["error"] is None, whole["error"]
    asked = dict(prompts(whole["state"]["prime"]))
    there = sorted(asked)
    broken = _broken(engines, {"input": INPUT}, rng.choice(sorted(asked.values())))["state"]
    engines.both(broken, "--resume", "x", resume=True)
    left = [whole["state"], broken]
    part = engines.both(broken if rng.random() < 0.3 else {"input": INPUT}, until_path=rng.choice(there))
    if part["error"] is None:
        engines.both(part["state"], "--resume", "x", resume=True)
        left.append(part["state"])
    for state in left:
        for how in rng.choices(["from", "from, until, from", "set"], k=starts):
            step = rng.choice(there)
            if how == "set":
                engines.both(state, set_values=((step, "mine"),))
            elif how == "from":
                engines.both(state, from_path=step)
            else:
                told = engines.both(state, from_path=step, until_path=step)
                if told["error"] is None:
                    engines.both(told["state"], from_path=rng.choice(there))


@pytest.mark.parametrize("seeds", [range(n, n + 5) for n in range(75, 100, 5)], ids=str)
def test_random_documents(
    tmp_path: Path,
    electricity_binary: Path,
    ollama: str,
    seeds: range,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    for seed in seeds:
        (tmp_path / str(seed)).mkdir()
        monkeypatch.chdir(tmp_path / str(seed))
        try:
            _random_runs(tmp_path / str(seed), electricity_binary, ollama, seed)
        except AssertionError as e:
            raise AssertionError(f"seed {seed}: {e}") from e


#: A step that fails the first time: after it, nothing is kept.
_FIRST = "effects:\n- {type: prompt, name: first, template: P0, on_error: skip}\n"
_OTHER_INPUTS = ({"one": [], "two": ["y"]}, {"one": ["y", "x"], "two": ["z", "x"]}, {"one": ["x"], "two": []})


def _goes_on_like_a_run_in_one_go(folder: Path, binary: Path, url: str, seed: int) -> None:
    """Its conditions depend on what the steps before have left, and on the inputs."""
    rng = random.Random(seed)
    text = document(rng, folder, asks_state=True).replace("effects:\n", _FIRST, 1)
    engines = Engines(folder, binary, url, text)
    whole = engines.both({"input": INPUT})
    assert whole["error"] is None, whole["error"]
    end = settled(whole["state"]["prime"])
    questions = sorted(asked for _, asked in prompts(whole["state"]["prime"]))
    # Everything runs again, with other inputs.
    broken = _broken(engines, {"input": rng.choice(_OTHER_INPUTS)}, "P0", rng.choice(questions))
    state = {**broken["state"], "input": INPUT}
    assert settled(engines.both(state, "--resume", "x", resume=True)["state"]["prime"]) == end
    # It goes on where it failed, once or twice.
    broken = _broken(engines, {"input": INPUT}, rng.choice(questions))
    for _ in range(2):
        if broken["error"] is None:
            return
        state = broken["state"]
        assert settled(engines.both(state, "--resume", "x", resume=True)["state"]["prime"]) == end
        broken = _broken(engines, state, rng.choice(questions), resume=True)


@pytest.mark.parametrize("seeds", [range(n, n + 5) for n in range(0, 40, 5)], ids=str)
def test_random_documents_go_on_like_a_run_in_one_go(
    tmp_path: Path,
    electricity_binary: Path,
    ollama: str,
    seeds: range,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """What begins again finds what was there before it, and nothing that it had left (#1273)."""
    for seed in seeds:
        folder = tmp_path / str(seed)
        folder.mkdir()
        monkeypatch.chdir(folder)
        try:
            _goes_on_like_a_run_in_one_go(folder, electricity_binary, ollama, seed)
        except AssertionError as e:
            raise AssertionError(f"seed {seed}: {e}") from e


#: One field of the parameters is hidden, and the answer has the same secret in it.
SECRETS = """
effects:
  - type: loop
    each: {in: input.files, as: file}
    body:
      - type: tool
        name: send
        provider: json
        params: {mode: stringify, input: {password: "{{input.word}}", file: "{{file}}"}}
"""


def _places_of(secret: str, node: Any, path: str = "") -> Iterator[str]:
    if isinstance(node, dict):
        for key, value in node.items():
            yield from _places_of(secret, value, f"{path}.{key}")
    elif secret in str(node):
        yield path


def test_what_is_hidden_in_a_node_is_hidden_in_its_earlier_versions(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, SECRETS)
    state = {"input": {"files": ["p", "q", "r"], "word": "sesame"}}
    electricity = engines.electricity(state, "--live-state", "electricity.live.json")
    # Only cof has a persistence so far.
    path = tmp_path / "config.json"
    config = json.loads(path.read_text(encoding="utf-8"))
    config["runtime"]["persistence"] = {"enabled": True, "backend": "jsonl-file", "path": "kept"}
    path.write_text(json.dumps(config), encoding="utf-8")
    cof = engines.cof(state, live_state_path=tmp_path / "cof.live.json")
    kept = json.loads((tmp_path / "kept").read_text(encoding="utf-8"))
    for engine, end in (("cof", cof), ("electricity", electricity)):
        live = json.loads((tmp_path / f"{engine}.live.json").read_text(encoding="utf-8"))
        for saved in (end["state"], live, kept["state"]):
            send = saved["prime"]["send"]
            assert send["meta"]["params_rendered"]["input"]["password"] == "***REDACTED***"
            assert list(_places_of("sesame", send)) == [".value"]
            versions = saved["prime"]["meta"]["writes"]["send"]["before"]
            assert [list(_places_of("sesame", v["node"])) for v in versions] == [[".value"]]


def _library_refs(told: Any) -> list[str]:
    return [pin["ref"] for pin in told["state"]["runtime"].get("library_refs", [])]


def test_the_record_of_library_documents_goes_on_with_those_of_the_reused_steps(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    one = "effects: [{type: yield, name: a, template: a}]"
    outer = "effects: [{type: use, name: deep, ref: 'shelf:inner'}]"
    document = "effects:\n" + "".join(
        f"  - {{type: use, name: {name}, ref: 'shelf:{name}'}}\n"
        for name in ("one", "outer", "three")
    )
    engines = Engines(
        tmp_path,
        electricity_binary,
        ollama,
        document,
        files={
            "shelf/one.yml": one,
            "shelf/outer.yml": outer,
            "shelf/inner.yml": one,
            "shelf/three.yml": one,
        },
        library=[{"type": "folder", "name": "shelf", "path": str(tmp_path / "shelf")}],
    )
    first = engines.both({})
    assert first["error"] is None, first["error"]
    everything = ["shelf:one", "shelf:outer", "shelf:inner", "shelf:three"]
    assert _library_refs(first) == everything

    def refs(**how: Any) -> list[str]:
        told = engines.both(first["state"], **how)
        assert told["error"] is None, told["error"]
        return _library_refs(told)

    # What `outer` used inside isn't among its steps, and stays while it does.
    assert refs(from_path="prime.three", until_path="prime.three") == everything
    assert refs(from_path="prime.one", until_path="prime.one") == ["shelf:one"]
    assert refs(from_path="prime.outer") == everything
    only_one = engines.both(first["state"], set_values=[("prime.one", "x")], until_path="prime.one")
    assert _library_refs(only_one) == ["shelf:one"]


NEEDS_AWK = """
effects:
  - {type: tool, name: before, provider: awk, on_error: skip, params: {args: ["{print}"], stdin: x}}
  - type: if
    name: gate
    if: {mode: cel, expr: "true"}
    then:
      - {type: tool, name: a, provider: awk, params: {args: ["{print}"], stdin: x}}
      - {type: yield, name: b, template: b}
  - {type: yield, name: z, template: z}
"""


@pytest.mark.parametrize(
    ("path", "needed"),
    [
        ("prime.gate.b", False),
        ("prime.z", False),
        ("prime.gate.a", True),
        ("prime.gate", True),
        ("prime.before", True),
    ],
)
def test_only_the_tools_of_steps_that_still_run_have_to_be_there(
    tmp_path: Path, electricity_binary: Path, ollama: str, path: str, needed: bool
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, NEEDS_AWK)
    config = json.loads((tmp_path / "config.json").read_text(encoding="utf-8"))
    config["runtime"]["plugins"] = {"awk": {"binary": "/does/not/exist/awk"}}
    (tmp_path / "config.json").write_text(json.dumps(config), encoding="utf-8")
    at = "2026-01-01T00:00:00+00:00"
    done = {"created_at": at, "completed_at": at, "error": None}
    step = {"value": "x", "meta": done}
    gate = {"value": "then", "meta": {**done, "branch": "then"}, "a": step, "b": step}
    state = {"prime": {"value": True, "meta": done, "before": step, "gate": gate, "z": step}}
    result = engines.both(state, "--force", from_path=path)
    if needed:
        assert "Preflight failed: tool:awk: not ready" in result["error"]
    else:
        assert result["error"] is None, result["error"]


CHILD = """
prompts: {style: "the style of {{input.word}} after {{prime.one.value}}"}
interface: {inputs: {word: {type: string}}, outputs: {out: prime.deep.value.out}}
effects:
  - {type: yield, name: one, template: "one"}
  - type: use
    name: deep
    inline: |
      interface: {inputs: {}, outputs: {out: prime.b.value}}
      effects:
        - {type: yield, name: a, template: "a in {{> style}}"}
        - {type: yield, name: b, template: "b {{prime.a.value}}"}
"""
USES_A_FILE = """
runtime: {state: {record_children: true}}
effects:
  - {type: use, name: child, path: child.yml, inputs: {word: w}}
  - {type: yield, name: z, template: "z {{prime.child.value.out}}"}
"""


def test_a_step_in_a_nested_use_whose_text_has_a_prompt_and_values_of_its_own_document(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(
        tmp_path, electricity_binary, ollama, USES_A_FILE, files={"child.yml": CHILD}
    )
    first = engines.both({})
    assert first["prime"]["z"]["value"] == "z b a in the style of w after one"
    again = engines.both(first["state"], set_values=[("prime.child.deep.a", "mine")])
    assert again["error"] is None, again["error"]
    assert again["prime"]["z"]["value"] == "z b mine"


def test_a_used_file_that_changed_has_no_step_to_start_from(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    child = "effects: [{type: yield, name: one, template: a}, {type: yield, name: two, template: b}]"
    engines = Engines(
        tmp_path, electricity_binary, ollama, USES_A_FILE, files={"child.yml": child}
    )
    first = engines.both({})
    assert first["error"] is None, first["error"]
    (tmp_path / "child.yml").write_text(child.replace("a}", "c}"), encoding="utf-8")
    within = engines.both(first["state"], from_path="prime.child.two")
    assert "What prime.child runs has changed since" in within["error"]
    whole = engines.both(first["state"], from_path="prime.child")
    assert whole["error"] is None, whole["error"]
    assert whole["prime"]["child"]["one"]["value"] == "c"


def test_a_run_from_a_step_warns_once_that_a_path_is_two_files(
    tmp_path: Path, electricity_binary: Path, ollama: str, caplog: pytest.LogCaptureFixture
) -> None:
    """The place of the step is looked for in the used documents before the run
    reads them itself."""
    kid = "effects: [{type: yield, name: a, template: a}, {type: yield, name: b, template: b}]"
    engines = Engines(
        tmp_path,
        electricity_binary,
        ollama,
        """
runtime: {state: {record_children: true}}
effects:
  - {type: use, name: child, path: parts/child.yml}
""",
        files={
            "parts/child.yml": "effects: [{type: use, name: kid, path: kid.yml}]",
            "parts/kid.yml": kid,
            "kid.yml": kid,
        },
    )
    first = engines.both({})
    caplog.clear()
    again = engines.both(first["state"], from_path="prime.child.kid.b")
    assert again["error"] is None, again["error"]
    for said in (caplog.text, engines.stderr):
        assert said.count("use 'kid': 'kid.yml' is beside") == 1


_FAILS_FIRST = """
effects:
  - {type: loop, each: {in: input.items, as: n}, body: [{name: q, type: yield, template: "{{n}}"}]}
  - {name: stop, type: tool, provider: json, params: {mode: parse, input: "{{{input.go}}}"}}
"""


def test_the_failed_try_of_the_step_that_a_run_starts_from_is_not_reused(
    tmp_path: Path, electricity_binary: Path, ollama: str
) -> None:
    engines = Engines(tmp_path, electricity_binary, ollama, _FAILS_FIRST)
    failed = engines.both({"input": {"items": ["1"], "go": "no"}})
    assert failed["error"]
    state = {**failed["state"], "input": {"items": ["1"], "go": "1"}}
    went_on = engines.both(state, "--resume", "x", resume=True)
    assert went_on["error"] is None, went_on["error"]
    reused = engines.both(went_on["state"], from_path="prime.stop")["last_run"]["reused"]
    assert (reused["effects"], reused["tokens_sent"]) == (1, 0)


@pytest.mark.parametrize("place", FAILED_BEFORE)
def test_what_a_prompt_had_spent_before_it_failed_is_not_reused(
    tmp_path: Path, electricity_binary: Path, ollama: str, place: str
) -> None:
    document, step, steps = FAILED_BEFORE[place]
    engines = Engines(tmp_path, electricity_binary, ollama, document)
    config = {
        "default_adapter": "scripted",
        "default_model": "m",
        "runtime": {"adapters": {"scripted": {"replies_file": "replies.json"}}},
    }
    (tmp_path / "config.json").write_text(json.dumps(config), encoding="utf-8")
    second_pass = step.replace("iter_0", "iter_1")

    def answers(*to_stop: str) -> None:
        other = {"text": "a", "tokens_sent": 10, "tokens_received": 1}
        stop = [{"text": text, "tokens_sent": 100, "tokens_received": 5} for text in to_stop]
        paths = [*steps, *(path.replace("iter_0", "iter_1") for path in steps)]
        ends = [f"{path.removesuffix('stop')}z" for path in (step, second_pass)]
        replies = {**{path: [other] * 3 for path in (*paths, *ends)}, step: stop, second_pass: stop}
        (tmp_path / "replies.json").write_text(json.dumps(replies), encoding="utf-8")

    answers("no", "no")
    failed = engines.both({"input": INPUT})
    assert failed["error"]
    assert failed["spent"]["tokens_sent"] == 200 + 10 * len(steps)
    answers("1", "2")
    went_on = engines.both(failed["state"], "--resume", "x", resume=True)
    assert went_on["error"] is None, went_on["error"]
    again = engines.both(went_on["state"], from_path=step)
    assert again["error"] is None, again["error"]
    reused = {**again["last_run"]["reused"], "ms": 0}
    told = {"effects": len(steps), "tokens_sent": 10 * len(steps), "tokens_received": len(steps)}
    assert reused == {**told, "ms": 0}
