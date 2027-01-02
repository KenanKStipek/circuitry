"""What a resumed run keeps and what it runs, the same on both engines (#1116).

Every document runs up to a step that fails (``stop``, whose input isn't JSON),
then goes on from the saved state with an input that is. Each engine resumes
the state of the other one too. Compared are the steps that ran, from the
event log, and the whole state at the end.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from . import harness
from .normalize import normalize

ENGINES = ("cof", "electricity")

STEP = "{{name: {name}, type: tool, provider: json, params: {{mode: parse, input: '\"{name}\"'}}}}"
STOP = "{name: stop, type: tool, provider: json, params: {mode: parse, input: '{{input.go}}'}}"


def _step(name: str) -> str:
    return STEP.format(name=name)


#: document (its effects), then what runs when it goes on.
DOCUMENTS: dict[str, tuple[str, list[str]]] = {
    "unnamed-if-is-kept": (
        f"""
  - {_step("a")}
  - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("b")}]}}
  - {_step("c")}
  - {STOP}
  - {_step("d")}
""",
        ["prime.stop", "prime.d"],
    ),
    "unnamed-if-without-a-branch-is-kept": (
        f"""
  - {{type: if, if: {{mode: cel, expr: "false"}}, then: [{_step("b")}]}}
  - {_step("c")}
  - {STOP}
""",
        ["prime.stop"],
    ),
    "goes-on-inside-an-unnamed-if": (
        f"""
  - type: if
    if: {{mode: cel, expr: "false"}}
    then: [{_step("a")}]
    else:
      - {_step("b")}
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("c")}]}}
      - {STOP}
      - {_step("d")}
""",
        ["prime.stop", "prime.d"],
    ),
    "unnamed-loops-are-kept": (
        f"""
  - {{type: loop, each: {{in: input.items, as: item}}, body: [{_step("a")}]}}
  - {{type: loop, each: {{in: input.items, as: item}}, flow: tree, body: [{_step("b")}]}}
  - {{type: loop, while: {{mode: cel, expr: "false"}}, max_iterations: 3, body: [{_step("c")}]}}
  - {STOP}
""",
        ["prime.stop"],
    ),
    "an-unfinished-unnamed-loop-starts-again": (
        f"""
  - {_step("a")}
  - {{type: loop, each: {{in: input.items, as: item}}, body: [{_step("b")}, {STOP}]}}
""",
        ["prime.b", "prime.stop", "prime.b", "prime.stop"],
    ),
    "in-a-pass-of-a-named-loop": (
        f"""
  - name: rounds
    type: loop
    each: {{in: input.items, as: item}}
    body:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("a")}]}}
      - {_step("b")}
      - {STOP}
""",
        [
            "prime.rounds",
            "prime.rounds.iter_0.stop",
            "prime.rounds.iter_1.a",
            "prime.rounds.iter_1.b",
            "prime.rounds.iter_1.stop",
        ],
    ),
    "in-a-named-if": (
        f"""
  - name: choice
    type: if
    if: {{mode: cel, expr: "true"}}
    then:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("a")}]}}
      - {STOP}
""",
        ["prime.choice", "prime.choice.stop"],
    ),
    "branches-of-a-tree": (
        f"""
  - name: both
    type: dynamic
    flow: tree
    max_concurrency: 1
    effects:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("a")}]}}
      - type: if
        if: {{mode: cel, expr: "true"}}
        then:
          - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("b")}]}}
          - {STOP}
""",
        ["prime.both", "prime.both.stop"],
    ),
    "inside-a-branch-of-a-tree": (
        f"""
  - name: both
    type: dynamic
    flow: tree
    max_concurrency: 1
    effects:
      - {_step("first")}
      - {{name: inner, type: dynamic, effects: [{_step("b")}, {STOP}, {_step("c")}]}}
""",
        [
            "prime.both",
            "prime.both.inner",
            "prime.both.inner.stop",
            "prime.both.inner.c",
        ],
    ),
    "in-a-pass-in-a-branch-of-a-tree": (
        f"""
  - name: both
    type: dynamic
    flow: tree
    max_concurrency: 1
    effects:
      - {_step("first")}
      - {{name: rounds, type: loop, each: {{in: input.items, as: item}}, body: [{_step("a")}, {STOP}]}}
""",
        [
            "prime.both",
            "prime.both.rounds",
            "prime.both.rounds.iter_0.stop",
            "prime.both.rounds.iter_1.a",
            "prime.both.rounds.iter_1.stop",
        ],
    ),
    "a-branch-that-begins-again": (
        f"""
  - name: both
    type: dynamic
    flow: tree
    max_concurrency: 1
    effects:
      - {_step("first")}
      - {{name: anew, type: dynamic, resume: restart, effects: [{_step("d")}, {STOP}]}}
""",
        [
            "prime.both",
            "prime.both.anew",
            "prime.both.anew.d",
            "prime.both.anew.stop",
        ],
    ),
    "finally-leaves-no-record": (
        f"""
  - name: work
    type: dynamic
    effects: [{STOP}]
    finally:
      - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{_step("clean")}]}}
""",
        ["prime.work", "prime.work.stop", "prime.work.clean"],
    ),
}


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


def _run(
    engine: str, binary: Path, case: Path, out: str, *args: str
) -> tuple[int, dict[str, Any], list[str]]:
    """The exit code, the state, and the paths that started, in order."""
    command = (
        [sys.executable, "-m", "circuitry.cli.app", "run"]
        if engine == "cof"
        else [str(binary), "run"]
    )
    environment = {
        name: value
        for name, value in os.environ.items()
        if name not in harness.CREDENTIAL_ENV_VARS and not name.startswith("CIRCUITRY_")
    }
    result = subprocess.run(
        [
            *command, "doc.yml", "--config", "config.json",
            "--out", out, "--events", f"{out}.events", *args,
        ],
        cwd=case,
        env={**environment, "HOME": str(case / "home")},
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert (case / out).exists(), (engine, result.stdout, result.stderr)
    events = [json.loads(line) for line in (case / f"{out}.events").read_text().splitlines()]
    return (
        result.returncode,
        json.loads((case / out).read_text(encoding="utf-8")),
        [event["path"] for event in events if event["ev"] == "start"],
    )


def _case(tmp_path: Path, effects: str) -> Path:
    (tmp_path / "home").mkdir()
    (tmp_path / "config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "doc.yml").write_text(f"effects:{effects}", encoding="utf-8")
    return tmp_path


@pytest.mark.parametrize("name", DOCUMENTS)
def test_both_engines_keep_and_run_the_same(
    tmp_path: Path, electricity_binary: Path, name: str
) -> None:
    effects, expected = DOCUMENTS[name]
    case = _case(tmp_path, effects)
    inputs = ("-e", "items=[1, 2]")
    finals: list[Any] = []
    for writer in ENGINES:
        code, first, _ = _run(
            writer, electricity_binary, case, f"{writer}.json", *inputs, "-e", "go=not JSON"
        )
        assert code == 1, first["prime"]["meta"]
        for reader in ENGINES:
            code, state, started = _run(
                reader, electricity_binary, case, f"{writer}-{reader}.json",
                "--state", f"{writer}.json", "--resume", "last", *inputs, "-e", "go=1",
            )  # fmt: skip
            assert (code, started) == (0, ["prime", *expected]), (writer, reader)
            finals.append(normalize(state["prime"]))
    assert all(final == finals[0] for final in finals)


@pytest.mark.parametrize("writer", ENGINES)
def test_a_kept_step_has_its_exact_number(
    tmp_path: Path, electricity_binary: Path, writer: str
) -> None:
    """CEL counts with a double for it (#1336)."""
    case = _case(
        tmp_path,
        f"""
  - {{name: order, type: tool, provider: json, params: {{mode: parse, input: '{{"wei": 12345678901234567891}}'}}}}
  - {STOP}
  - type: if
    name: large
    if: {{mode: cel, expr: "state.prime.order.value.wei > 1e18"}}
    then: [{{type: yield, name: says, template: "{{{{prime.order.value.wei}}}}"}}]
""",
    )
    code, first, _ = _run(writer, electricity_binary, case, "first.json", "-e", "go=not JSON")
    assert (code, first["prime"]["order"]["value"]) == (1, {"wei": 12345678901234567891})
    for reader in ENGINES:
        code, state, started = _run(
            reader, electricity_binary, case, f"{reader}.json",
            "--state", "first.json", "--resume", "last", "-e", "go=1",
        )  # fmt: skip
        assert code == 0, state["prime"]["meta"]
        assert "prime.order" not in started
        assert state["prime"]["order"]["value"] == {"wei": 12345678901234567891}
        assert state["prime"]["large"]["says"]["value"] == "12345678901234567891"


NAME = "{{_timestamp}}-{{_run_id}}"
WRITE = f"{{name: write, type: tool, provider: fs, params: {{mode: write, path: 'out/{NAME}.txt', content: hi}}}}"
READ = f"{{name: read, type: tool, provider: fs, params: {{mode: read, path: 'out/{NAME}.txt'}}}}"
#: A step that has ended runs again if what it was given has changed.
USE = "{name: used, type: use, path: child.yml, inputs: {name: '" + NAME + "'}}"


@pytest.mark.parametrize("writer", ENGINES)
def test_a_resumed_run_finds_the_file_that_a_kept_step_has_named_by_the_time(
    tmp_path: Path, electricity_binary: Path, writer: str
) -> None:
    case = _case(tmp_path, f"\n  - {WRITE}\n  - {USE}\n  - {STOP}\n  - {READ}\n")
    (case / "child.yml").write_text(f"effects: [{_step('a')}]\n", encoding="utf-8")
    bad, good = ("-e", "go=not JSON"), ("-e", "go=1")

    def run(engine: str, out: str, *args: str) -> tuple[int, dict[str, Any], list[str], tuple[Any, ...]]:
        code, state, started = _run(engine, electricity_binary, case, out, *args)
        return code, state, started, (state["_timestamp"], state["_run_id"])

    code, first, _, names = run(writer, "first.json", *bad)
    assert code == 1
    ran_as = [first["runtime"]["last_run"]["run_id"]]
    assert names[1] == ran_as[0]
    for reader in ENGINES:
        saved = "first.json"
        # It fails once more, and goes on in the one that went on.
        for given, code in ((bad, 1), (good, 0)):
            out = f"{reader}-{code}.json"
            found = run(reader, out, "--state", saved, "--resume", "last", *given)
            assert found[0] == code, found[1]["prime"]["meta"]
            assert found[2] == ["prime", "prime.stop", *(["prime.read"] if code == 0 else [])]
            assert found[3] == names
            assert list(found[1]) == list(first)
            ran_as.append(found[1]["runtime"]["last_run"]["run_id"])
            saved = out
        assert found[1]["prime"]["read"]["value"] == "hi"

        code, state, started, new = run(reader, "new.json", "--state", "first.json", *good)
        assert (code, state["prime"]["read"]["value"]) == (0, "hi")
        assert "prime.write" in started
        ran_as.append(state["runtime"]["last_run"]["run_id"])
        assert new[1] == ran_as[-1]
    assert len(set(ran_as)) == 7


#: The steps of each part, of which a profile disables the first. The run ends in it, or after it.
_A_STOP = f"[{_step('a')}, {{name: stop, type: tool, provider: json, params: {{mode: parse, input: '{{{{{{item}}}}}}'}}}}]"
PARTS = {
    "each": f"{{name: part, type: loop, each: {{in: input.items, as: item}}, body: {_A_STOP}}}",
    "tree": (
        f"{{name: part, type: loop, flow: tree, each: {{in: input.items, as: item}}, body: [{_step('a')}]}}"
    ),
    "while": (
        "{name: part, type: loop, max_iterations: 2, while: {mode: cel, expr: 'true'}, body: "
        + _A_STOP.replace("{{{item}}}", "{{#_loop_index}}{{{input.go}}}{{/_loop_index}}{{^_loop_index}}1{{/_loop_index}}")
        + "}"
    ),
    "if": f"{{name: part, type: if, if: {{mode: cel, expr: 'true'}}, then: [{_step('a')}, {STOP}]}}",
}


@pytest.mark.parametrize("before", ["off", "on"])
@pytest.mark.parametrize("part", PARTS)
def test_the_record_of_a_kept_step_says_whether_it_was_disabled(
    tmp_path: Path, electricity_binary: Path, part: str, before: str
) -> None:
    case = _case(tmp_path, f"\n  - {PARTS[part]}\n  - {STOP}\n")
    (case / "profiles").mkdir()
    (case / "profiles" / "off.yml").write_text("effects: {part.a: {enabled: false}}\n")

    def options(engine: str, a: str) -> list[str]:
        profile = "off" if engine == "cof" else "profiles/off.yml"
        return ["--profile", profile] if a == "off" else []

    bad = ("-e", 'items=["1", "not JSON"]', "-e", "go=not JSON")
    good = ("-e", 'items=["1", "2"]', "-e", "go=1")

    for writer in ENGINES:
        code, _, _ = _run(
            writer, electricity_binary, case, "first.json", *bad, *options(writer, before)
        )
        assert code == 1
        for reader in ENGINES:
            for now in ("off", "on"):
                code, state, _ = _run(
                    reader, electricity_binary, case, "again.json",
                    "--state", "first.json", "--resume", "last", *good, *options(reader, now),
                )  # fmt: skip
                assert code == 0, state["prime"]["meta"]
                node = state["prime"]["part"]
                value = node["value"]
                records = (
                    [(node, value["effects"])]
                    if part == "if"
                    else [
                        (node[f"iter_{i}"], one["executed_effects"])
                        for i, one in enumerate(value["effects_by_iteration"])
                    ]
                )
                assert len(records) == (1 if part == "if" else 2)
                for nodes, (a, *_) in records:
                    assert a.get("disabled") == nodes["a"]["meta"].get("disabled"), (writer, reader, now)
                # The first pass was kept. In an `if` that goes on, a profile still counts.
                is_off = before == "off" or (part == "if" and now == "off")
                assert records[0][1][0].get("disabled") == (True if is_off else None)


_A = "{name: a, type: yield, template: ran}"


def _reads(name: str, path: str, more: str = "") -> str:
    params = f"{{mode: parse, input: '{{{{{{{path}}}}}}}'}}"
    return f"{{name: {name}, type: tool, provider: json, {more}params: {params}}}"


def _loop(*body: str, flow: str = "chain") -> str:
    each = "each: {in: input.items, as: item}, collect: a"
    return f"{{name: part, type: loop, flow: {flow}, {each}, body: [{', '.join(body)}]}}"


_BRANCH = [_reads("first", "input.items.0", "on_error: continue, "), _A, _reads("stop", "input.items.1")]
_ALL = '["1", "2"]'
#: document (its effects); then the inputs of a first run with a profile that disables ``a``,
#: and of two without it, each of which begins with the state of the one before. With True,
#: it goes on in that run.
DISABLED_ONCE: dict[str, tuple[str, list[tuple[str, bool]]]] = {
    "a loop": (
        _loop(_A, _reads("stop", "item")),
        [(_ALL, False), ('["1", "not JSON"]', False), (_ALL, True)],
    ),
    "a tree loop": (_loop(_A, flow="tree"), [(_ALL, False), (_ALL, False), (_ALL, True)]),
    "an if": (
        f"{{name: part, type: if, if: {{mode: cel, expr: 'true'}}, then: [{', '.join(_BRANCH)}]}}",
        [('["no", "no"]', False), ('["1", "no"]', True), (_ALL, True)],
    ),
}


@pytest.mark.parametrize("name", DISABLED_ONCE)
def test_a_step_that_ran_after_it_was_disabled_is_not_disabled(
    tmp_path: Path, electricity_binary: Path, name: str
) -> None:
    effect, runs = DISABLED_ONCE[name]
    case = _case(tmp_path, f"\n  - {effect}\n")
    (case / "profiles").mkdir()
    (case / "profiles" / "off.yml").write_text("effects: {part.a: {enabled: false}}\n")
    ended: list[Any] = []
    for engine in ENGINES:
        states: list[Any] = []
        for number, (items, goes_on) in enumerate(runs):
            args = ["-e", f"items={items}"]
            if number == 0:
                args += ["--profile", "off" if engine == "cof" else "profiles/off.yml"]
            else:
                args += ["--state", f"{engine}-{number - 1}.json", *(["--resume", "x"] if goes_on else [])]
            code, state, _ = _run(engine, electricity_binary, case, f"{engine}-{number}.json", *args)
            states.append(state["prime"]["part"])
        assert code == 0, state["prime"]["meta"]
        ended.append(normalize(states[-1]))
        for part, is_off in ((states[0], True), (states[-1], False)):
            passes = [part] if "loop" not in name else [part["iter_0"], part["iter_1"]]
            for nodes in passes:
                assert nodes["a"]["meta"].get("disabled") == (True if is_off else None)
                assert nodes["a"]["value"] == (None if is_off else "ran")
            value = part["value"]
            if "loop" in name:
                records = [one["executed_effects"] for one in value["effects_by_iteration"]]
                assert part["collected"]["value"] == ([] if is_off else ["ran", "ran"])
            else:
                records = [value["effects"]]
            for record in records:
                off = [one["name"] for one in record if one.get("disabled")]
                assert off == (["a"] if is_off else [])
    assert ended[0] == ended[1]


#: A run gets as far as its second step, whose input is bad.
_PARTS = [
    _reads("first", "input.first"),
    "{name: twice, type: yield, template: once}",
    _reads("stop", "input.stop"),
    f"{{name: group, type: dynamic, effects: [{_step('x')}, {{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_step('y')}]}}]}}",
    f"{{name: rounds, type: loop, each: {{in: input.items, as: item}}, body: [{_step('z')}]}}",
    f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{{name: twice, type: yield, template: again}}, {_step('w')}]}}",
]
AROUND = {
    "the document": "\n  - " + "\n  - ".join(_PARTS) + "\n",
    "an if": f"\n  - {{name: part, type: if, if: {{mode: cel, expr: 'true'}}, then: [{', '.join(_PARTS)}]}}\n",
    "an if without a name": f"\n  - {{type: if, if: {{mode: cel, expr: 'true'}}, then: [{', '.join(_PARTS)}]}}\n",
    "a pass": f"\n  - {{name: part, type: loop, while: {{mode: cel, expr: 'true'}}, max_iterations: 1, body: [{', '.join(_PARTS)}]}}\n",
}


@pytest.mark.parametrize("around", AROUND)
def test_what_a_resumed_run_did_not_get_to_keeps_only_its_value(
    tmp_path: Path, electricity_binary: Path, around: str
) -> None:
    case = _case(tmp_path, AROUND[around])
    ended: list[Any] = []
    for engine in ENGINES:
        state: dict[str, Any] = {}
        for out, first, stop, *args in (
            ("done.json", "1", "1"),
            ("failed.json", "no", "1", "--state", "done.json"),
            ("again.json", "1", "no", "--state", "failed.json", "--resume", "last"),
        ):
            given = ("-e", "items=[1, 2]", "-e", f"first={first}", "-e", f"stop={stop}")
            code, state, _ = _run(engine, electricity_binary, case, out, *given, *args)
            assert code == (0 if out == "done.json" else 1), state["prime"]["meta"]
        steps = state["prime"].get("part", state["prime"])
        steps = steps.get("iter_0", steps)
        assert steps["first"]["meta"]["completed_at"]
        # The step that ran again counts, and not the later one with its name.
        assert (steps["twice"]["value"], bool(steps["twice"]["meta"]["completed_at"])) == ("once", True)
        for node in (steps["group"], steps["group"]["x"], steps["rounds"]["iter_1"]["z"], steps["w"]):
            assert "meta" not in node
        assert [steps["group"][name]["value"] for name in "xy"] == ["x", "y"]
        ended.append(json.dumps(normalize(state["prime"])))
    assert ended[0] == ended[1]
