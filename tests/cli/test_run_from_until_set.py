"""``cof run --from``, ``--set`` and ``--until``, as they are typed (#1106)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

pytest.importorskip("typer")
from typer.testing import BytesIOCopy, CliRunner

from circuitry.cli.app import app

runner = CliRunner()

DOCUMENT = """
effects:
  - {type: tool, name: a, provider: uuid}
  - {type: tool, name: b, provider: uuid}
  - {type: tool, name: c, provider: json, params: {mode: stringify, input: {b: "{{b.value}}"}}}
"""


@pytest.fixture
def document(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr("circuitry.cli.last_run.LAST_RUN_PATH", tmp_path / "home" / "last-run.json")
    monkeypatch.setattr("circuitry.cli.app._LAST_RUN_PATH", tmp_path / "home" / "last-run.json")
    path = tmp_path / "doc.yml"
    path.write_text(DOCUMENT, encoding="utf-8")
    cof("run", "doc.yml", "--out", "run.json")
    return path


def cof(*args: str, code: int = 0) -> str:
    result = runner.invoke(app, list(args), env={"COLUMNS": "400"})
    assert result.exit_code == code, result.output
    return result.output


def read(name: str) -> Any:
    return json.loads(Path(name).read_text(encoding="utf-8"))


def values(state: Any) -> dict[str, Any]:
    return {k: v["value"] for k, v in state["prime"].items() if k not in ("value", "meta")}


def test_from_reuses_what_comes_before_the_step_and_leaves_the_file(document: Path) -> None:
    before = Path("run.json").read_bytes()
    cof("run", "doc.yml", "--state", "run.json", "--from", "prime.b", "--out", "new.json")
    first, new = read("run.json"), read("new.json")
    assert Path("run.json").read_bytes() == before
    assert values(new)["a"] == values(first)["a"]
    assert values(new)["b"] != values(first)["b"]
    last_run = new["runtime"]["last_run"]
    assert last_run["run_id"] != first["runtime"]["last_run"]["run_id"]
    assert last_run["from"] == {
        "run_id": first["runtime"]["last_run"]["run_id"],
        "step": "prime.b",
        "edited": [],
    }
    assert last_run["reused"]["effects"] == 1
    ran = first["runtime"]["last_run"]["totals"]["effects_run"]
    assert last_run["totals"]["effects_run"] == ran - 1


def test_without_out_the_earlier_file_is_not_where_the_state_goes(document: Path) -> None:
    before = Path("run.json").read_bytes()
    cof("run", "doc.yml", "--state", "run.json", "--from", "prime.b")
    cof("run", "doc.yml", "--resume", "last", "--from", "prime.b", code=1)
    cof("run", "doc.yml", "--state", "run.json", "--resume", "x", "--from", "prime.b")
    assert Path("run.json").read_bytes() == before


@pytest.mark.parametrize("start", [("--from", "prime.b"), ("--from", "prime.nope"), ("--set", "prime.b.value=1")])
def test_the_earlier_file_stays_when_a_profile_or_an_option_names_it(
    document: Path, start: tuple[str, str]
) -> None:
    Path("profiles").mkdir()
    Path("profiles/fast.yml").write_text("out: run.json\n", encoding="utf-8")
    Path("link.json").symlink_to("run.json")
    before = Path("run.json").read_bytes()
    again = ("run", "doc.yml", "--state", "run.json", *start)
    for given, what in (
        (("--profile", "fast"), "The profile's 'out:'"),
        (("--out", "run.json"), "--out"),
        (("--out", "link.json"), "--out"),
        (("--out", "run.json", "--dry-run"), "--out"),
        (("--live-state", "run.json"), "--live-state"),
    ):
        said = " ".join(cof(*again, *given, code=1).split())
        assert f"{what} names" in said and "which is never changed" in said, given
        assert Path("run.json").read_bytes() == before, given
    if "prime.nope" not in start:
        cof(*again, "--profile", "fast", "--out", "new.json")
        cof(*again, "--profile", "fast", "--dry-run")
        assert Path("run.json").read_bytes() == before
        assert "prime" in read("new.json")


def test_the_header_names_the_steps(document: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: True)
    said = cof(
        "run", "doc.yml", "--state", "run.json", "--from", "prime.b", "--set", "prime.a.value=1",
        "--until", "prime.b",
    )
    for line in ("From: prime.b", "Set: prime.a", "Until: prime.b"):
        assert line in said


def test_set_takes_a_value_or_a_file_and_goes_on_after_the_step(document: Path) -> None:
    Path("reply.txt").write_text("from a file\n", encoding="utf-8")
    for given, value in (("12", "12"), ("@reply.txt", "from a file"), ("a=b", "a=b")):
        cof("run", "doc.yml", "--state", "run.json", "--set", f"prime.b.value={given}", "--out", "new.json")
        new = read("new.json")
        assert values(new)["b"] == value
        assert json.loads(values(new)["c"]) == {"b": value}
        assert new["prime"]["b"]["meta"]["edited"] is True
        assert new["runtime"]["last_run"]["from"]["edited"] == ["prime.b"]


@pytest.mark.parametrize(
    ("pair", "sentence"),
    [
        ("prime.b=1", "expected PATH.value=VALUE"),
        ("prime.b.value", "expected PATH.value=VALUE"),
        (".value=1", "expected PATH.value=VALUE"),
        ("prime.b.value=@gone.txt", "Could not read gone.txt"),
        ("prime.b.value=@", "--set prime.b.value: No file is named after the '@'."),
        ("prime.nope.value=1", "There is no step 'nope' in prime."),
    ],
)
def test_a_set_that_cannot_be_is_an_error(document: Path, pair: str, sentence: str) -> None:
    assert sentence in cof("run", "doc.yml", "--state", "run.json", "--set", pair, "--json", code=1)


def test_until_ends_the_run_as_a_success_and_resume_goes_on(document: Path) -> None:
    said = cof("run", "doc.yml", "--until", "prime.b", "--out", "part.json", "--quiet", "--print")
    assert "stopped_after" in said
    part = read("part.json")
    assert part["runtime"]["last_run"]["stopped_after"] == "prime.b"
    assert "c" not in part["prime"]
    cof("run", "doc.yml", "--state", "part.json", "--resume", "x", "--out", "whole.json")
    whole = read("whole.json")
    assert values(whole)["b"] == values(part)["b"]
    assert "stopped_after" not in whole["runtime"]["last_run"]


def test_tail_prints_the_value_of_the_step_that_the_run_stops_after(document: Path) -> None:
    said = cof(
        "run", "doc.yml", "--state", "run.json", "--from", "prime.a", "--until", "prime.a",
        "--out", "one.json", "--tail",
    )
    assert said.strip() == values(read("one.json"))["a"]


def test_from_needs_an_earlier_run(document: Path) -> None:
    assert "start from an earlier run" in cof("run", "doc.yml", "--from", "prime.b", code=1)


def test_a_document_that_changed_is_refused_without_force(document: Path) -> None:
    document.write_text(DOCUMENT + "  - {type: tool, name: d, provider: uuid}\n", encoding="utf-8")
    again = ("run", "doc.yml", "--state", "run.json", "--from", "prime.b", "--out", "new.json")
    assert "changed since the run being resumed" in cof(*again, code=1)
    cof(*again, "--force")
    assert "d" in read("new.json")["prime"]


def test_a_dry_run_saves_nothing(document: Path) -> None:
    stash = Path("home/last-run.json").read_bytes()
    cof("run", "doc.yml", "--state", "run.json", "--from", "prime.b", "--dry-run")
    assert Path("home/last-run.json").read_bytes() == stash


def test_a_dry_run_and_a_real_one_leave_nothing_of_each_other_in_a_step(document: Path) -> None:
    cof("run", "doc.yml", "--state", "run.json", "--dry-run", "--out", "dry.json")
    assert read("dry.json")["prime"]["a"]["meta"].keys() == {"completed_at", "dry_run"}
    cof("run", "doc.yml", "--state", "dry.json", "--out", "real.json")
    assert read("real.json")["prime"]["a"]["meta"].keys() == read("run.json")["prime"]["a"]["meta"].keys()


def test_beside_last_it_starts_from_what_that_one_saved(document: Path) -> None:
    before = Path("run.json").read_bytes()
    said = cof("run", "--last", "--from", "prime.b")
    assert "isn't saved" in said
    assert Path("run.json").read_bytes() == before
    # Now that one is the last run, and it saved nothing.
    assert "did not use --out" in cof("run", "--last", "--from", "prime.b", code=1)
    cof("run", "--last", "--out", "new.json")
    first, new = read("run.json"), read("new.json")
    assert values(new)["a"] == values(first)["a"]
    assert new["runtime"]["last_run"]["from"]["step"] == "prime.b"
    # From there on, until a step.
    cof("run", "--last", "--from", "prime.c", "--until", "prime.c", "--out", "third.json")
    third = read("third.json")
    assert values(third) == values(new)
    assert third["runtime"]["last_run"]["from"]["run_id"] == new["runtime"]["last_run"]["run_id"]


def test_last_repeats_a_set_from_another_folder(
    document: Path, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    Path("reply.txt").write_text("text", encoding="utf-8")
    cof("run", "doc.yml", "--state", "run.json", "--set", "prime.b.value=@reply.txt")
    (tmp_path / "elsewhere").mkdir()
    monkeypatch.chdir(tmp_path / "elsewhere")
    cof("run", "--last", "--out", "new.json")
    assert values(read("new.json"))["b"] == "text"


SECRETS = """
interface: {inputs: {token: {type: string, default: none}}}
effects:
  - {type: tool, name: token, provider: uuid}
  - {type: dynamic, name: credentials, effects: [{type: tool, name: a, provider: uuid}]}
  - {type: tool, name: base_url, provider: uuid}
  - {type: tool, name: plain, provider: uuid}
  - {type: tool, name: z, provider: uuid}
"""


@pytest.mark.parametrize(
    ("given", "kept"),
    [
        ("prime.token.value=sesame", "prime.token.value=***REDACTED***"),
        ("prime.credentials.a.value=sesame", "prime.credentials.a.value=***REDACTED***"),
        ("prime.base_url.value=http://me:sesame@host/x", "prime.base_url.value=http://***REDACTED***@host/x"),
        ("prime.plain.value=ghp_" + "sesame" * 6, "prime.plain.value=***REDACTED***"),
    ],
)
def test_a_secret_that_is_set_stays_in_the_state_alone(
    document: Path, monkeypatch: pytest.MonkeyPatch, given: str, kept: str
) -> None:
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: True)
    document.write_text(SECRETS, encoding="utf-8")
    cof("run", "doc.yml", "--out", "run.json")
    again = ("run", "doc.yml", "--state", "run.json", "--set", given)
    said = cof(*again, "--out", "new.json", "--events", "events.jsonl", "--verbose")
    said += cof(*again, "--dry-run")
    assert "Set: prime." in said
    stash = read("home/last-run.json")
    assert stash["set"] == [kept]
    new = read("new.json")
    for text in (said, json.dumps(stash), Path("events.jsonl").read_text(encoding="utf-8")):
        assert "sesame" not in text
    assert "sesame" not in json.dumps(new["runtime"])
    assert "sesame" in json.dumps(new["prime"])
    said = cof("run", "--last", code=1)
    assert "previous run included redacted secrets in --set values" in said
    assert "or via --set for this invocation" in said


def test_a_file_with_a_secret_is_remembered_by_its_name(document: Path) -> None:
    document.write_text(SECRETS, encoding="utf-8")
    Path("secret.txt").write_text("sesame", encoding="utf-8")
    cof("run", "doc.yml", "--out", "run.json")
    cof("run", "doc.yml", "--state", "run.json", "--set", "prime.token.value=@secret.txt")
    assert read("home/last-run.json")["set"] == [f"prime.token.value=@{Path('secret.txt').absolute()}"]
    cof("run", "--last", "--out", "new.json")
    assert values(read("new.json"))["token"] == "sesame"


def test_a_secret_that_begins_as_a_file_does_is_not_in_the_error(document: Path) -> None:
    said = cof(
        "run", "doc.yml", "--state", "run.json", "--set", "prime.token.value=@sesame", code=1
    )
    assert "--set prime.token.value: Could not read ***REDACTED***: No such file" in said
    assert "sesame" not in said
