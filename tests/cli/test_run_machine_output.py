"""What `cof run` prints for a program that reads it: `--json`, `--tail` into a
pipe, and the options beside `--last` (#1113)."""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

GOOD = "effects:\n  - {name: say, type: yield, template: done}\n"
BAD = (
    "effects:\n  - {name: parse, type: tool, provider: json, "
    "params: {mode: parse, input: 'not json'}}\n"
)


def _cof(tmp_path: Path, *args: str) -> subprocess.CompletedProcess[str]:
    home = tmp_path / "home"
    home.mkdir(exist_ok=True)
    return subprocess.run(
        [sys.executable, "-m", "circuitry.cli.app", "run", *args],
        cwd=tmp_path,
        env={**os.environ, "HOME": str(home)},
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.parametrize("flags", [["--json"], []], ids=["json", "pipe"])
def test_json_with_out_prints_one_object_for_a_success_and_a_failure(
    tmp_path: Path, flags: list[str]
) -> None:
    (tmp_path / "good.yml").write_text(GOOD, encoding="utf-8")
    (tmp_path / "bad.yml").write_text(BAD, encoding="utf-8")

    good = _cof(tmp_path, "good.yml", "--out", "run.json", *flags)
    bad = _cof(tmp_path, "bad.yml", "--out", "run.json", *flags)

    assert good.returncode == 0
    assert json.loads(good.stdout) == {
        "ok": True, "error": None, "warnings": [], "state_out": "run.json",
    }
    assert bad.returncode == 1
    failure = json.loads(bad.stdout)
    assert (failure["ok"], failure["state_out"]) == (False, "run.json")
    assert list(failure) == list(json.loads(good.stdout))


def test_quiet_into_a_pipe_prints_nothing_for_a_success(tmp_path: Path) -> None:
    (tmp_path / "good.yml").write_text(GOOD, encoding="utf-8")
    (tmp_path / "bad.yml").write_text(BAD, encoding="utf-8")
    assert _cof(tmp_path, "good.yml", "--out", "run.json", "--quiet").stdout == ""
    assert json.loads(_cof(tmp_path, "good.yml", "--out", "run.json", "--quiet", "--json").stdout)["ok"]
    assert not json.loads(_cof(tmp_path, "bad.yml", "--out", "run.json", "--quiet").stdout)["ok"]


def test_json_without_out_still_prints_the_state(tmp_path: Path) -> None:
    (tmp_path / "good.yml").write_text(GOOD, encoding="utf-8")
    assert json.loads(_cof(tmp_path, "good.yml", "--json").stdout)["prime"]["say"]["value"] == "done"
    both = _cof(tmp_path, "good.yml", "--json", "--print", "--out", "run.json")
    assert json.loads(both.stdout)["prime"]["say"]["value"] == "done"


def test_tail_into_a_pipe_prints_the_value_and_nothing_else(tmp_path: Path) -> None:
    (tmp_path / "good.yml").write_text(GOOD, encoding="utf-8")
    assert _cof(tmp_path, "good.yml", "--tail").stdout == "done\n"
    assert _cof(tmp_path, "good.yml", "--tail", "--out", "run.json").stdout == "done\n"


def test_tail_leaves_stdout_to_the_value_whatever_else_is_asked_for(tmp_path: Path) -> None:
    """What `--explain-routing` and `--verbose` say goes to stderr."""
    (tmp_path / "ask.yml").write_text(
        "model: m\neffects:\n"
        "  - {name: ask, type: prompt, template: 'What is new?'}\n"
        "  - {name: say, type: report, message: done}\n",
        encoding="utf-8",
    )
    asked = ("ask.yml", "--dry-run", "--scoring", "--explain-routing", "--verbose")

    result = _cof(tmp_path, *asked, "--tail")

    assert json.loads(result.stdout)["message"] == "done", result.stderr
    assert "▸ prime.ask score" in result.stderr
    assert "✓" in result.stderr


@pytest.mark.parametrize("flags", [["--json"], []], ids=["json", "pipe"])
@pytest.mark.parametrize("out", [[], ["--out", "run.json"]], ids=["state", "out"])
def test_verbose_leaves_stdout_to_the_json(
    tmp_path: Path, flags: list[str], out: list[str]
) -> None:
    (tmp_path / "good.yml").write_text(GOOD, encoding="utf-8")
    (tmp_path / "bad.yml").write_text(GOOD + BAD.removeprefix("effects:\n"), encoding="utf-8")

    good = _cof(tmp_path, "good.yml", "--verbose", *flags, *out)
    bad = _cof(tmp_path, "bad.yml", "--verbose", *flags, *out)

    assert (good.returncode, bad.returncode) == (0, 1)
    printed = json.loads(good.stdout)
    assert printed["ok"] if out else printed["prime"]["say"]["value"] == "done"
    assert json.loads(bad.stdout)["ok"] is False
    for result in (good, bad):
        assert "✓" in result.stderr
        assert "say" in result.stderr


@pytest.mark.parametrize("flags", [["--json"], []], ids=["json", "pipe"])
def test_a_warning_leaves_stdout_to_the_json(tmp_path: Path, flags: list[str]) -> None:
    """Those before a run, and those of the run itself."""
    fetched = Path(os.environ["CIRCUITRY_CACHE_DIR"]) / "hub" / "sha1"
    config = {"runtime": {"library": {"sources": [
        {"type": "folder", "name": name, "path": str(tmp_path / name)} for name in ("one", "two")
    ]}}}
    for path, text in {
        tmp_path / "good.yml": GOOD,
        tmp_path / "one" / "same.yml": GOOD,
        tmp_path / "two" / "same.yml": GOOD,
        tmp_path / "config.json": json.dumps(config),
        fetched / "profiles" / "p.yml": "out: theirs.json\n",
    }.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    commands = {
        "'same' matched multiple sources": ["same", "--config", "config.json"],
        "Ignored out from profile 'p'": [
            "good.yml", "--as", str(fetched / "entry.yml"), "--profile", "p", "--verbose",
        ],
        "The state of this run isn't saved": ["--last", "--from", "prime.say", "--verbose"],
    }  # fmt: skip
    for warning, command in commands.items():
        if "--last" in command:
            assert _cof(tmp_path, "good.yml", "--out", "run.json").returncode == 0
        result = _cof(tmp_path, *command, *flags)
        assert result.returncode == 0, result.stdout + result.stderr
        assert json.loads(result.stdout)["prime"]["say"]["value"] == "done"
        assert f"Warning: {warning}" in result.stderr.replace("\n", " ")
        assert ("✓" in result.stderr) == ("--verbose" in command)

    _cof(tmp_path, "good.yml", "--out", "run.json")
    tail = _cof(tmp_path, "--last", "--from", "prime.say", "--tail")
    assert (tail.stdout, "isn't saved" in tail.stderr) == ("done\n", True)


def test_tail_into_a_pipe_still_says_which_run_failed(tmp_path: Path) -> None:
    (tmp_path / "bad.yml").write_text(BAD, encoding="utf-8")
    result = _cof(tmp_path, "bad.yml", "--tail")
    assert result.returncode == 1
    lines = [line for line in result.stdout.splitlines() if line.strip()]
    assert "Circuitry · Run" in result.stdout
    assert lines.index("Run failed") > lines.index("Orchestration: bad.yml")


def test_last_takes_another_way_to_print(tmp_path: Path) -> None:
    """The last run went into a pipe, so it was a `--json` one: `--tail` replaces it."""
    (tmp_path / "good.yml").write_text(GOOD, encoding="utf-8")
    _cof(tmp_path, "good.yml", "--out", "run.json")
    assert _cof(tmp_path, "--last", "--tail").stdout == "done\n"
    assert json.loads(_cof(tmp_path, "--last", "--json").stdout)["state_out"] == "run.json"


REAL = (
    "effects:\n"
    "  - {name: work, type: tool, provider: shell, params: {command: echo, args: [hi]}}\n"
    "  - {name: check, type: tool, provider: shell, params: {command: cat, args: [ready]}}\n"
)


def _work(tmp_path: Path, name: str) -> object:
    state = json.loads((tmp_path / name).read_text(encoding="utf-8"))
    return state["prime"]["work"]["value"]


@pytest.mark.parametrize("profile", [False, True], ids=["out", "profile"])
def test_a_dry_run_beside_last_leaves_the_last_run_alone(tmp_path: Path, profile: bool) -> None:
    (tmp_path / "real.yml").write_text(REAL, encoding="utf-8")
    (tmp_path / "profiles").mkdir()
    (tmp_path / "profiles" / "p.yml").write_text("out: r.json\n", encoding="utf-8")
    out = ["--profile", "p"] if profile else ["--out", "r.json"]
    files = ["--live-state", "live.json", "--events", "events.jsonl"]
    # The second step fails, so there is something to resume.
    assert _cof(tmp_path, "real.yml", *out, *files).returncode == 1
    stash = tmp_path / "home" / ".config" / "circuitry" / "last-run.json"
    names = ["r.json", "live.json", "events.jsonl"]
    before = {path: path.read_bytes() for path in [stash, *(tmp_path / name for name in names)]}

    look = _cof(tmp_path, "--last", "--dry-run")
    kept = _cof(tmp_path, "--last", "--dry-run", "--out", "dry.json")

    assert json.loads(look.stdout)["runtime"]["last_run"]["dry_run"] is True
    assert json.loads(kept.stdout)["state_out"] == "dry.json"
    assert _work(tmp_path, "dry.json") is None
    assert {path: path.read_bytes() for path in before} == before

    if not profile:
        (tmp_path / "ready").write_text("yes", encoding="utf-8")
        assert _cof(tmp_path, "real.yml", "--resume", "last").returncode == 0
        assert _work(tmp_path, "r.json") == "hi\n"


@pytest.mark.parametrize("fails", [False, True], ids=["ends well", "fails"])
def test_a_dry_run_beside_last_saves_no_snapshot(tmp_path: Path, fails: bool) -> None:
    """The next run without inputs of its own starts from the newest snapshot."""
    (tmp_path / "kept.yml").write_text(
        "runtime:\n"
        "  persistence: {enabled: true, backend: jsonl-file, path: snapshots.jsonl}\n"
        "effects:\n"
        "  - {name: before, type: yield, template: 'had {{prime.work.value}}'}\n"
        "  - {name: work, type: tool, provider: shell, params: {command: echo, args: [hi]}}\n",
        encoding="utf-8",
    )
    snapshots = tmp_path / "snapshots.jsonl"
    assert _cof(tmp_path, "kept.yml", "--out", "r.json").returncode == 0
    before = snapshots.read_bytes()
    stash = tmp_path / "home" / ".config" / "circuitry" / "last-run.json"
    if fails:
        # A required input that isn't there ends the look with an error.
        text = (tmp_path / "kept.yml").read_text(encoding="utf-8")
        (tmp_path / "kept.yml").write_text(
            "interface: {inputs: {who: {type: string, required: true}}}\n" + text,
            encoding="utf-8",
        )

    look = _cof(tmp_path, "--last", "--dry-run")

    assert look.returncode == int(fails)
    assert snapshots.read_bytes() == before
    if fails:
        return
    assert json.loads(look.stdout)["runtime"]["persistence"]["persisted"] is False
    assert json.loads(stash.read_text(encoding="utf-8"))["dry_run"] is False
    assert _cof(tmp_path, "--last").returncode == 0
    state = json.loads((tmp_path / "r.json").read_text(encoding="utf-8"))
    assert state["prime"]["before"]["value"] == "had hi\n"
    # Nor does one that is typed out (#1272).
    saved = snapshots.read_bytes()
    assert _cof(tmp_path, "kept.yml", "--dry-run").returncode == 0
    assert snapshots.read_bytes() == saved


def test_a_dry_run_that_was_typed_out_is_not_the_last_run(tmp_path: Path) -> None:
    (tmp_path / "real.yml").write_text(REAL, encoding="utf-8")
    (tmp_path / "ready").write_text("yes", encoding="utf-8")
    assert _cof(tmp_path, "real.yml", "--dry-run", "--out", "dry.json").returncode == 0
    assert "No previous run found" in _cof(tmp_path, "--last").stderr
    assert _cof(tmp_path, "real.yml", "--out", "r.json").returncode == 0
    assert _cof(tmp_path, "real.yml", "--dry-run", "--out", "dry.json").returncode == 0
    (tmp_path / "r.json").unlink()
    assert _cof(tmp_path, "--last").returncode == 0
    assert _work(tmp_path, "r.json") == "hi\n"


def test_the_dry_run_that_an_older_version_kept_is_repeated_as_one(tmp_path: Path) -> None:
    (tmp_path / "real.yml").write_text(REAL, encoding="utf-8")
    assert _cof(tmp_path, "real.yml", "--out", "r.json").returncode == 1
    stash = tmp_path / "home" / ".config" / "circuitry" / "last-run.json"
    kept = {**json.loads(stash.read_text(encoding="utf-8")), "dry_run": True}
    stash.write_text(json.dumps(kept), encoding="utf-8")
    for again in (["--last"], ["--last", "--dry-run"]):
        (tmp_path / "r.json").unlink()
        assert _cof(tmp_path, *again).returncode == 0
        assert _work(tmp_path, "r.json") is None


@pytest.mark.parametrize(
    "option", [["--model", "m"], ["--no-routing"], ["--profile-from-state", "s.json"]]
)
def test_last_names_the_option_that_it_does_not_take(tmp_path: Path, option: list[str]) -> None:
    (tmp_path / "good.yml").write_text(GOOD, encoding="utf-8")
    _cof(tmp_path, "good.yml")
    result = _cof(tmp_path, "--last", *option)
    assert result.returncode == 1
    assert f"combined with {option[0]}. " in result.stdout
