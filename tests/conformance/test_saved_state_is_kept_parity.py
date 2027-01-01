"""What an earlier run has saved isn't lost, on both engines: not by a look with
``--dry-run`` (#1272), not by a command that is refused, or whose ``--out`` can't be
written (#1275). And a run that goes on says what it keeps: a finished ``use`` whose
document has changed (#1277), or everything."""

from __future__ import annotations

import json
import os
import stat
import subprocess
import sys
import threading
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, NamedTuple

import pytest

from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.saved_state import dumps_saved_state

from . import harness
from .normalize import normalize
from .test_run_from_parity import (
    DOCUMENTS,
    SHARED_NAMES,
    Engines,
    Replies,
    electricity_binary,
    ollama,
)

__all__ = ["electricity_binary", "ollama"]

ENGINES = ("cof", "electricity")
TIMEOUT_S = 60


def _step(name: str, does: str = "true") -> str:
    """A step that writes its *name* into the file ``log``."""
    args = json.dumps(["-c", f"echo {name} >> log; {does}"])
    return (
        f"{{type: tool, name: {name}, provider: shell, "
        f"params: {{command: sh, allowed_commands: [sh], args: {args}}}}}"
    )


def _steps(*names: str) -> str:
    return ", ".join(map(_step, names))


#: Fails until there is a file ``fixed``.
CHECK = _step("check", "test -e fixed")
LINE = f"effects:\n  - {_step('fetch')}\n  - {CHECK}\n  - {_step('mail')}\n"


class Ended(NamedTuple):
    code: int
    #: What it printed: the summary of a run, or the text of an error.
    said: Any
    stderr: str


class Folder:
    def __init__(self, path: Path, binary: Path) -> None:
        self.path = path
        self.binary = binary
        (path / "home").mkdir()
        (path / "config.json").write_text("{}", encoding="utf-8")

    def write(self, name: str, text: str) -> Path:
        (self.path / name).write_text(text, encoding="utf-8")
        return self.path / name

    def run(self, engine: str, *args: str, zone: str = "UTC") -> Ended:
        program = [str(self.binary)] if engine == "electricity" else [sys.executable, "-m", "circuitry.cli.app"]
        kept = {
            name: value
            for name, value in os.environ.items()
            if name not in harness.CREDENTIAL_ENV_VARS and not name.startswith("CIRCUITRY_")
        }
        ended = subprocess.run(
            [*program, "run", *args, *(() if "--last" in args else ("--config", "config.json"))],
            cwd=self.path,
            env={**kept, "HOME": str(self.path / "home"), "TZ": zone},
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=TIMEOUT_S,
            check=False,
        )
        try:
            said = json.loads(ended.stdout)
        except ValueError:
            said = ended.stdout
        return Ended(ended.returncode, said, ended.stderr)

    def look(self, *args: str) -> Ended:
        """A dry run, which only cof has."""
        ended = self.run("cof", *args, "--dry-run")
        assert ended.code == 0, ended
        return ended

    def ran(self) -> list[str]:
        """The steps that have run since this was asked last."""
        log = self.path / "log"
        names = log.read_text(encoding="utf-8").split() if log.exists() else []
        log.unlink(missing_ok=True)
        return names

    def state(self, name: str) -> Any:
        return json.loads((self.path / name).read_text(encoding="utf-8"))

    def last_run(self) -> Any:
        return self.state("home/.config/circuitry/last-run.json")


@pytest.fixture
def folder(tmp_path: Path, electricity_binary: Path) -> Folder:
    folder = Folder(tmp_path, electricity_binary)
    folder.write("doc.yml", LINE)
    return folder


def _failed(folder: Folder, engine: str) -> bytes:
    """A run that got as far as ``check``, whose reason to fail has gone since."""
    assert folder.run(engine, "doc.yml", "--out", "out.json").code == 1
    assert folder.ran() == ["fetch", "check"]
    folder.write("fixed", "")
    return (folder.path / "out.json").read_bytes()


# A dry run (#1272)


@pytest.mark.parametrize("engine", ENGINES)
def test_after_a_look_at_what_is_left_the_run_goes_on(folder: Folder, engine: str) -> None:
    saved = _failed(folder, engine)
    last = folder.last_run()
    shown = folder.look("doc.yml", "--resume", "last").said["prime"]
    assert [shown[name]["meta"].get("dry_run") for name in ("fetch", "check", "mail")] == [None, True, True]
    folder.look("doc.yml", "--out", "dry.json")
    folder.look("doc.yml", "--state", "out.json", "--resume", "x")
    assert (folder.path / "out.json").read_bytes() == saved
    assert folder.last_run() == last

    assert folder.run(engine, "doc.yml", "--resume", "last").said["ok"] is True
    assert folder.ran() == ["check", "mail"]


#: The question of a `while` or an `if` isn't asked in a dry run.
ASKS = "mode: model, template: 'yes?'"
PLANS = (
    "{{type: reflector, name: {name}, max_iterations: 2, prime_template: Make it., plan_from_step: propose, "
    "effects: [{{type: prompt, name: propose, template: PLAN}}]}}"
)
#: In each of them `check` fails in the first run.
KINDS = {
    "a chain": f"{_step('a')}, {CHECK}, {_step('b')}",
    "groups": (
        f"{{type: dynamic, name: one, effects: [{_steps('a')}]}}, "
        f"{{type: dynamic, name: two, effects: [{_steps('b')}, {CHECK}, {_steps('c')}], finally: [{_steps('d')}]}}"
    ),
    "branches": (
        f"{{type: dynamic, name: g, flow: tree, effects: [{CHECK}, {_steps('a')}, "
        f"{{type: dynamic, name: h, effects: [{_steps('b')}]}}]}}"
    ),
    "a loop": (
        f"{{type: loop, name: l, each: {{in: input.items, as: item}}, collect: check, "
        f"body: [{_steps('a')}, {_step('check', 'test {{item}} != 2 || test -e fixed')}]}}, {_step('b')}"
    ),
    "a loop whose passes run at the same time": (
        f"{{type: loop, name: l, flow: tree, max_concurrency: 1, each: {{in: input.items, as: item}}, "
        f"body: [{_steps('a')}, {_step('check', 'test {{item}} != 2 || test -e fixed')}]}}, {_step('b')}"
    ),
    "without a name": (
        f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_steps('a')}, {CHECK}]}}, "
        f"{{type: loop, each: {{in: input.items, as: item}}, body: [{_steps('b')}]}}"
    ),
    "an if": f"{{type: if, name: i, if: {{mode: cel, expr: 'true'}}, then: [{_steps('a')}, {CHECK}, {_steps('b')}]}}",
    "a used document": f"{{type: use, name: u, path: child.yml}}, {CHECK}, {{type: use, name: v, path: child.yml}}",
    "one name twice": (
        f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_step('a', 'printf first')}]}}, "
        f"{_step('check', 'echo saw-{{prime.a.value}} >> log; test -e fixed')}, "
        f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_step('a', 'printf second')}]}}"
    ),
    "a name that is written over in the same if": (
        f"{_step('a', 'printf first')}, {{type: if, if: {{mode: cel, expr: 'true'}}, then: ["
        f"{_step('b')}, {_step('check', 'echo saw-{{a.value}} >> log; test -e fixed')}, "
        f"{_step('a', 'printf second')}]}}"
    ),
    "a loop that asks": (
        f"{{type: dynamic, name: g, flow: tree, effects: ["
        f"{{type: loop, name: l, max_iterations: 2, while: {{{ASKS}}}, body: [{_steps('a')}]}}, "
        f"{{type: loop, max_iterations: 2, while: {{{ASKS}}}, body: [{_steps('b')}]}}]}}, {CHECK}"
    ),
    "reflectors": f"{PLANS.format(name='p')}, {CHECK}, {PLANS.format(name='q')}",
}


def _of_a_run(state: Any) -> Any:
    """The steps of *state* without what tells one run from another: also how often each
    was written (``n``), and how long the passes of a loop took."""

    def cut(node: Any) -> Any:
        if isinstance(node, list):
            return [cut(below) for below in node]
        if not isinstance(node, dict):
            return node
        return {name: cut(below) for name, below in node.items() if name not in ("writes", "n", "progress")}

    return cut(normalize(state["prime"]))


@pytest.mark.parametrize("since", ["a dry run saved it last", "a later run of 0.4.1 saved it"])
@pytest.mark.parametrize("kind", KINDS)
def test_a_step_that_was_only_dry_run_is_still_to_do(
    folder: Folder, ollama: str, kind: str, since: str
) -> None:
    folder.write("doc.yml", f"effects: [{KINDS[kind]}]\n")
    folder.write("child.yml", f"effects: [{_steps('in_child')}]\n")
    adapter = {"base_url": ollama, "stream": False}
    folder.write("config.json", json.dumps({
        "default_adapter": "ollama", "default_model": "m", "runtime": {"adapters": {"ollama": adapter}},
    }))
    items = ("-e", "items=[1,2,3]")
    assert folder.run("cof", "doc.yml", *items, "--out", "failed.json").code == 1
    folder.write("fixed", "")
    folder.ran()
    # 0.4.1 wrote a dry run into the file that it went on with.
    folder.look("doc.yml", "--state", "failed.json", "--resume", "x", "--out", "dry.json")
    folder.look("doc.yml", *items, "--out", "all-dry.json")
    assert folder.ran() == []
    if since.startswith("a later"):
        if kind == "a loop that asks":
            pytest.skip("nothing in such a state tells that the question wasn't asked")
        for name in ("dry.json", "all-dry.json"):
            state = folder.state(name)
            state["runtime"]["last_run"]["dry_run"] = False
            folder.write(name, json.dumps(state))

    told = {}
    for engine in ENGINES:
        for name in ("failed.json", "dry.json", "all-dry.json"):
            ended = folder.run(engine, "doc.yml", "--state", name, "--resume", "x", "--out", "new.json")
            assert ended.said["ok"] is True, ended
            told[engine, name] = (sorted(folder.ran()), _of_a_run(folder.state("new.json")))
    assert folder.run("cof", "doc.yml", *items, "--out", "new.json").code == 0
    in_one_go = (sorted(folder.ran()), _of_a_run(folder.state("new.json")))
    for engine in ENGINES:
        assert told[engine, "dry.json"] == told["cof", "failed.json"], engine
        assert told[engine, "all-dry.json"] == in_one_go, engine


def _in_process(document: Path, state: Any, **how: Any) -> tuple[Any, list[str]]:
    """The state after a run of *document* by cof, and what its model was asked."""
    replies = Replies()
    result = run(
        RunRequest(
            orchestration_path=document, adapter=replies, model_override="m", initial_state=state,
            state_path=None, out_path=None, validate_only=False, **{"dry_run": False, **how},
        )
    )
    assert result.ok, result.error
    return json.loads(dumps_saved_state(result.state)), sorted(replies.asked)


@pytest.mark.parametrize("name", [*DOCUMENTS, *SHARED_NAMES])
def test_all_of_a_dry_run_is_still_to_do(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, electricity_binary: Path, ollama: str, name: str
) -> None:
    monkeypatch.chdir(tmp_path)
    engines = Engines(tmp_path, electricity_binary, ollama, {**DOCUMENTS, **SHARED_NAMES}[name])
    document = tmp_path / "doc.yml"
    begin = {"input": {"files": ["p", "q", "r"]}}
    dry, asked = _in_process(document, begin, dry_run=True)
    assert asked == []
    told = _in_process(document, dry, resume=True)
    in_one_go = _in_process(document, begin)
    assert (_of_a_run(told[0]), told[1]) == (_of_a_run(in_one_go[0]), in_one_go[1])
    engines.both(dry, "--resume", "x", resume=True)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_run_can_start_from_a_step_that_was_only_dry_run_but_not_after_one(
    folder: Folder, engine: str
) -> None:
    _failed(folder, "cof")
    folder.look("doc.yml", "--state", "out.json", "--resume", "x", "--out", "dry.json")
    after = folder.run(engine, "doc.yml", "--state", "dry.json", "--from", "prime.mail", "--out", "new.json")
    assert (after.code, folder.ran()) == (1, [])
    assert "The run never got to prime.mail, because prime.check didn't finish. Start there." in after.said["error"]
    there = folder.run(engine, "doc.yml", "--state", "dry.json", "--from", "prime.check", "--out", "new.json")
    assert there.said["ok"] is True, there
    assert folder.ran() == ["check", "mail"]


def test_a_dry_run_never_writes_over_the_state_that_it_began_with(folder: Folder) -> None:
    saved = _failed(folder, "cof")
    for goes_on in (("--resume", "last"), ("--state", "out.json", "--resume", "x"), ("--state", "out.json")):
        for written in ("--out", "--live-state"):
            ended = folder.run("cof", "doc.yml", *goes_on, "--dry-run", written, "./out.json")
            assert ended.code == 1
            assert f"{written} names out.json, the file of the run that this one starts from" in " ".join(
                ended.said.split()
            )
    assert (folder.path / "out.json").read_bytes() == saved


# A command that is refused (#1275)

REFUSED = {
    "a wrong option": ("--max-time", "5"),
    "an unknown profile": ("--profile", "gone.yml"),
    "no such step": ("--until", "prime.gone"),
    "a missing input": ("doc-input.yml",),
    "a document that isn't valid": ("doc-invalid.yml",),
    "a program that isn't there": ("doc-program.yml",),
    "an adapter that isn't set up": ("doc-adapter.yml",),
}
NEEDS_INPUT = "interface: {inputs: {page: {type: string, required: true}}}\n" + LINE
OTHERS = {
    "doc-input.yml": NEEDS_INPUT,
    "doc-invalid.yml": "effects: [{type: tool, name: a}]\n",
    "doc-program.yml": "effects: [{type: tool, name: a, provider: jq, params: {filter: ., input: '1'}}]\n",
    "doc-adapter.yml": "adapter: openai\nmodel: m\neffects: [{type: prompt, name: a, template: hello}]\n",
}


@pytest.mark.parametrize("why", REFUSED)
@pytest.mark.parametrize("engine", ENGINES)
def test_a_command_that_is_refused_leaves_the_saved_state_alone(
    folder: Folder, engine: str, why: str
) -> None:
    if why == "a program that isn't there":
        folder.write("config.json", json.dumps({"runtime": {"plugins": {"jq": {"binary": "/gone/jq"}}}}))
    for name, text in OTHERS.items():
        folder.write(name, text)
    saved = _failed(folder, engine)
    refused = REFUSED[why]
    command = refused if refused[0].endswith(".yml") else ("doc.yml", *refused)
    for out in ("out.json", "new.json"):
        ended = folder.run(engine, *command, "--out", out)
        assert (ended.code, ended.said["ok"], ended.said["state_out"]) == (1, False, None), ended
        assert ended.said["error"]
    assert (folder.path / "out.json").read_bytes() == saved
    assert not (folder.path / "new.json").exists()

    # `--resume last` means the last run that began, not the last command.
    assert folder.run(engine, "doc.yml", "--resume", "last").said["state_out"] == "out.json"
    assert folder.ran() == ["check", "mail"]


@pytest.mark.parametrize("goes_on", ENGINES)
@pytest.mark.parametrize("refuses", ENGINES)
def test_the_last_run_that_began_and_the_last_command_are_both_remembered(
    folder: Folder, refuses: str, goes_on: str
) -> None:
    _failed(folder, refuses)
    for more in (("--out", "new.json"), (), ("--out", "newer.json")):
        assert folder.run(refuses, "doc.yml", "--max-time", "5", *more).code == 1
    last = folder.last_run()
    # An older version reads the last command, as before.
    assert (last["out"], last["limits"], last["last_begun"]["out"]) == ("newer.json", {"time": "5"}, "out.json")
    assert "last_begun" not in last["last_begun"]

    again = folder.run(goes_on, "--last")
    assert "--max-time must be a duration" in again.said["error"]
    starts = folder.run(goes_on, "--last", "--from", "prime.check", "--out", "from.json")
    assert (starts.said["ok"], folder.ran()) == (True, ["check", "mail"])
    assert "last_begun" not in folder.last_run()


@pytest.mark.parametrize("beside", [(), ("--allow-capabilities", "all")], ids=["alone", "allows"])
@pytest.mark.parametrize("before", [True, False], ids=["after another run", "the first run"])
@pytest.mark.parametrize("goes_on", ENGINES)
@pytest.mark.parametrize("engine", ENGINES)
def test_a_refused_command_that_begins_with_last_is_the_last_run(
    folder: Folder, engine: str, goes_on: str, before: bool, beside: tuple[str, ...]
) -> None:
    if before:
        assert folder.run(engine, "doc.yml", "--out", "a.json").code == 1
        assert folder.ran() == ["fetch", "check"]
    folder.write("doc.yml", OTHERS["doc-invalid.yml"])
    assert folder.run(engine, "doc.yml", "--out", "b.json").said["state_out"] is None
    refused = folder.last_run()
    # As long as it is refused, nothing changes.
    assert folder.run(engine, "--last", *beside).said["state_out"] is None
    assert folder.last_run() == refused
    assert folder.ran() == []

    folder.write("doc.yml", LINE)
    began = folder.run(engine, "--last", *beside)
    assert (began.code, began.said["state_out"], folder.ran()) == (1, "b.json", ["fetch", "check"])
    del refused["last_begun"]
    assert folder.last_run() == refused

    folder.write("fixed", "")
    ended = folder.run(goes_on, "doc.yml", "--resume", "last")
    assert (ended.said["ok"], ended.said["state_out"]) == (True, "b.json")
    assert folder.ran() == ["check", "mail"]


@pytest.mark.parametrize("engine", ENGINES)
def test_without_a_run_that_began_there_is_nothing_to_resume(folder: Folder, engine: str) -> None:
    assert folder.run(engine, "doc.yml", "--max-time", "5", "--out", "out.json").code == 1
    assert folder.last_run()["last_begun"] is None
    ended = folder.run(engine, "doc.yml", "--resume", "last")
    assert ended.code == 1
    said = ended.said if isinstance(ended.said, str) else ended.said["error"]
    assert "No previous run found — nothing to resume from." in said


# An `--out` that can't be written (#1275)


@pytest.mark.skipif(not hasattr(os, "geteuid") or os.geteuid() == 0, reason="root may write everywhere")
@pytest.mark.parametrize("engine", ENGINES)
def test_an_out_that_cannot_be_written_is_said_before_the_first_step(folder: Folder, engine: str) -> None:
    folder.write("fixed", "")
    (folder.path / "results").mkdir()
    folder.write("read-only.json", "{}").chmod(0o444)
    closed = folder.path / "closed"
    closed.mkdir()
    closed.chmod(0o500)
    before = sorted(folder.path.rglob("*"))
    try:
        for out, why in {
            "results": "Is a directory",
            "read-only.json": "Permission denied",
            "closed/new.json": "Permission denied",
            "closed/new/er.json": "Permission denied",
            "doc.yml/new.json": "Not a directory",
        }.items():
            ended = folder.run(engine, "doc.yml", "--out", out)
            assert ended.said == {
                "ok": False, "error": f"Could not write --out {out}: {why}. No step has run.",
                "warnings": [], "state_out": None,
            }
            assert ended.code == 1
        assert folder.ran() == []
        assert [p for p in sorted(folder.path.rglob("*")) if "home" not in p.parts] == [
            p for p in before if "home" not in p.parts
        ]
    finally:
        closed.chmod(0o700)

    profile = folder.write("fast.yml", "out: results\n")
    (folder.path / "profiles").mkdir()
    profile.rename(folder.path / "profiles" / "fast.yml")
    named = "fast" if engine == "cof" else "profiles/fast.yml"
    ended = folder.run(engine, "doc.yml", "--profile", named)
    assert ended.said["error"] == "Could not write the profile's 'out:' results: Is a directory. No step has run."

    assert folder.run(engine, "doc.yml", "--out", "state.json").code == 0
    (folder.path / "state.json").chmod(0o444)
    ended = folder.run(engine, "doc.yml", "--state", "state.json", "--resume", "x")
    assert ended.said["error"] == (
        "Could not write the state back to state.json: Permission denied. No step has run."
    )


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="there are no named pipes")
@pytest.mark.parametrize("engine", ENGINES)
def test_a_pipe_and_a_device_are_not_tried_before(folder: Folder, engine: str) -> None:
    folder.write("fixed", "")
    pipe = folder.path / "pipe"
    os.mkfifo(pipe)
    got: list[str] = []
    reader = threading.Thread(target=lambda: got.append(pipe.read_text(encoding="utf-8")), daemon=True)
    reader.start()
    ended = folder.run(engine, "doc.yml", "--out", "pipe", "--quiet")
    reader.join(TIMEOUT_S)
    assert not reader.is_alive(), "nothing came through the pipe"
    assert ended.code == 0, ended
    assert json.loads(got[0])["prime"]["mail"]["meta"]["error"] is None
    assert stat.S_ISFIFO(pipe.stat().st_mode)

    assert folder.run(engine, "doc.yml", "--out", "/dev/null").code == 0
    shown = folder.run(engine, "doc.yml", "--out", "/dev/stdout", "--quiet")
    # `--quiet` alone keeps the summary out of the pipe; a pipe turns `--json` on by itself.
    assert shown.said["prime"]["value"] is True


# A run that finds everything done (#1275)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_resumed_run_with_nothing_left_to_do_says_when_the_run_was(folder: Folder, engine: str) -> None:
    folder.write("fixed", "")
    folder.write("doc.yml", LINE + "  - {type: report, message: done}\n")
    first = folder.run(engine, "doc.yml", "--out", "out.json")
    assert first.said["warnings"] == []
    folder.ran()

    ended_at = datetime.fromisoformat(folder.state("out.json")["prime"]["mail"]["meta"]["completed_at"])
    here = ended_at.astimezone(timezone(timedelta(hours=3)))
    texts = [f"Nothing to do: this run had finished at {here:%H:%M}."]
    if datetime.now(here.tzinfo).date() != here.date():  # It is just midnight there.
        texts = [f"Nothing to do: this run had finished on {here:%Y-%m-%d} at {here:%H:%M}."]
    # The second one doesn't mean the first one, which did nothing.
    for _ in range(2):
        ended = folder.run(engine, "doc.yml", "--resume", "last", zone="XYZ-3")
        assert (ended.said["ok"], ended.said["warnings"], folder.ran()) == (True, texts, [])
        assert ended.stderr.count("Nothing to do") == 1

    long_ago = json.dumps(folder.state("out.json")).replace(f"{ended_at:%Y-%m-%d}T", "2026-01-02T")
    folder.write("old.json", long_ago)
    ended = folder.run(engine, "doc.yml", "--state", "old.json", "--resume", "x")
    assert ended.said["warnings"] == [
        f"Nothing to do: this run had finished on 2026-01-02 at {ended_at:%H:%M}."
    ]


@pytest.mark.parametrize("engine", ENGINES)
def test_what_always_runs_at_the_end_is_not_something_left_to_do(folder: Folder, engine: str) -> None:
    folder.write("fixed", "")
    inner = f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_steps('inner')}]}}"
    folder.write("doc.yml", f"{LINE}finally:\n  - {_step('clean')}\n  - {inner}\n")
    assert folder.run(engine, "doc.yml", "--out", "out.json").said["warnings"] == []
    folder.ran()
    ended_at = datetime.fromisoformat(folder.state("out.json")["prime"]["mail"]["meta"]["completed_at"])
    ended = folder.run(engine, "doc.yml", "--resume", "last")
    assert folder.ran() == ["clean", "inner"]
    [said] = ended.said["warnings"]
    assert said.startswith("Nothing to do: this run had finished ")
    assert said.endswith(f"at {ended_at:%H:%M}.")

    # With a step left, there is something to do.
    folder.write("doc.yml", f"{LINE}  - {_step('more')}\nfinally:\n  - {_step('clean')}\n  - {inner}\n")
    ended = folder.run(engine, "doc.yml", "--resume", "last", "--force")
    assert (folder.ran(), "Nothing to do" in ended.stderr) == (["more", "clean", "inner"], False)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_step_with_the_name_of_one_that_always_runs_was_left_to_do(folder: Folder, engine: str) -> None:
    again = f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_step('check')}]}}"
    folder.write("doc.yml", f"effects:\n  - {_step('a')}\n  - {CHECK}\nfinally:\n  - {again}\n")
    assert folder.run(engine, "doc.yml", "--out", "out.json").code == 1
    folder.write("fixed", "")
    folder.ran()
    ended = folder.run(engine, "doc.yml", "--resume", "last")
    assert (ended.code, folder.ran()) == (0, ["check", "check"])
    assert "Nothing to do" not in ended.stderr


# A finished `use` whose document has changed (#1277)

USES = f"effects:\n  - {{type: use, name: write, path: child.yml}}\n  - {CHECK}\n"


def _changed(step: str) -> str:
    return (
        f"child.yml changed since the run that this one goes on with. {step} had finished, so its "
        "result is kept. To run it again, start there with --from."
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_a_finished_use_is_kept_and_the_run_says_that_its_document_has_changed(
    folder: Folder, engine: str
) -> None:
    folder.write("doc.yml", USES)
    folder.write("child.yml", f"effects: [{_steps('old')}]\n")
    assert folder.run(engine, "doc.yml", "--out", "out.json").code == 1
    folder.write("fixed", "")
    folder.ran()

    goes_on = ("doc.yml", "--state", "out.json", "--out", "new.json")
    ways = (("--resume", "x"), ("--from", "prime.check"))
    for way in ways:
        assert folder.run(engine, *goes_on, *way).said["warnings"] == []
    folder.ran()
    folder.write("child.yml", f"effects: [{_steps('new')}]\n")
    for way in ways:
        ended = folder.run(engine, *goes_on, *way)
        assert (ended.said["warnings"], folder.ran()) == ([_changed("prime.write")], ["check"])
        assert ended.stderr.count("changed since") == 1
    # What runs again needs no word.
    assert folder.run(engine, *goes_on, "--from", "prime.write").said["warnings"] == []
    assert folder.ran() == ["new", "check"]


@pytest.mark.parametrize("engine", ENGINES)
def test_each_changed_document_is_named_once_and_only_where_it_is_kept(folder: Folder, engine: str) -> None:
    child = "{type: use, name: write, path: child.yml}"
    folder.write(
        "doc.yml",
        "effects:\n"
        f"  - {{type: loop, name: l, each: {{in: input.items, as: item}}, body: [{child}]}}\n"
        f"  - {{type: dynamic, name: g, flow: tree, effects: [{child}, "
        "{type: use, name: other, path: other.yml}]}\n"
        f"  - {CHECK}\n"
        "  - {type: use, name: later, path: later.yml}\n",
    )
    for name in ("child", "other", "later"):
        folder.write(f"{name}.yml", f"effects: [{_steps('old')}]\n")
    assert folder.run(engine, "doc.yml", "-e", "items=[1,2]", "--out", "out.json").code == 1
    for name in ("child", "later"):
        folder.write(f"{name}.yml", f"effects: [{_steps('new')}]\n")
    # It fails once more, and says it all the same.
    for code in (1, 0):
        ended = folder.run(engine, "doc.yml", "--resume", "last")
        assert (ended.code, ended.said["warnings"]) == (code, [_changed("prime.l.iter_0.write")])
        folder.write("fixed", "")


@pytest.mark.parametrize("engine", ENGINES)
def test_an_unfinished_use_begins_again_without_a_word(folder: Folder, engine: str) -> None:
    folder.write("config.json", json.dumps({"runtime": {"state": {"record_children": True}}}))
    folder.write("doc.yml", "effects:\n  - {type: use, name: write, path: child.yml}\n")
    folder.write("child.yml", f"effects: [{_steps('one')}, {CHECK}]\n")
    assert folder.run(engine, "doc.yml", "--out", "out.json").code == 1
    folder.write("fixed", "")
    folder.write("child.yml", f"effects: [{_steps('one')}, {CHECK}, {_steps('two')}]\n")
    folder.ran()
    ended = folder.run(engine, "doc.yml", "--resume", "last")
    assert (ended.said["ok"], ended.said["warnings"]) == (True, [])
    assert folder.ran() == ["one", "check", "two"]
