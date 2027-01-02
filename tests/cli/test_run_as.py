"""``cof run changed.yml --as issue.yml`` and ``cof check`` beside it (#1130): a
text that is run as if it stood in another document."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import pytest

pytest.importorskip("typer")
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.last_run import read_last_run

runner = CliRunner()

#: One of each path that leads from the document's folder.
TEXT = """
interface: {inputs: {who: {type: string, default: nobody}}}
prompts: {voice: {file: prompts/voice.md}}
effects:
  - {type: yield, name: said, template: "{{> voice}} {{input.who}}"}
  - {type: use, name: tests, path: parts/tests.yml}
  - {type: use, name: back, path: back.yml}
  - {type: use, name: itself, path: issue.yml}
"""


@pytest.fixture(autouse=True)
def folder(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.chdir(tmp_path)
    for module in ("circuitry.cli.last_run.LAST_RUN_PATH", "circuitry.cli.app._LAST_RUN_PATH"):
        monkeypatch.setattr(module, tmp_path / "home" / "last-run.json")
    for name, text in {
        "work/issue.yml": "effects: [{type: yield, name: saved, template: the file}]\n",
        "work/back.yml": "effects: [{type: use, name: root, path: issue.yml}]\n",
        "work/parts/tests.yml": "effects: [{type: yield, name: t, template: a child}]\n",
        "work/prompts/voice.md": "the voice\n",
        "work/profiles/loud.yml": "inputs: {who: everybody}\n",
        "tries/changed.yml": TEXT,
    }.items():
        write(name, text)
    return tmp_path


def write(name: str, text: str) -> Path:
    path = Path(name)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


def cof(*args: str, code: int = 0) -> str:
    result = runner.invoke(app, list(args), env={"COLUMNS": "400"})
    assert result.exit_code == code, result.output
    # (A wrong option is told in color on GitHub.)
    return re.sub(r"\x1b\[[0-9;]*m", "", result.output)


def run(*args: str, code: int = 0) -> Any:
    cof("run", *args, "--out", "run.json", code=code)
    return json.loads(Path("run.json").read_text(encoding="utf-8"))


def found(state: Any, *path: str) -> Any:
    for part in ("prime", *path):
        state = state[part]
    return state["value"]


def test_every_path_leads_from_the_document_that_the_text_stands_for() -> None:
    before = Path("work/issue.yml").read_bytes()
    write("tries/changed.yml", TEXT + "runtime: {state: {record_children: true}}\n")

    state = run("tries/changed.yml", "--as", "work/issue.yml", "--profile", "loud")

    assert found(state, "said") == "the voice everybody"
    # What uses the document gets the file, not the text.
    text = json.dumps(state["prime"])
    assert text.count('"the file"') >= 2
    assert '"a child"' in text
    assert Path("work/issue.yml").read_bytes() == before


def test_the_record_names_the_document_and_where_the_text_came_from() -> None:
    state = run("tries/changed.yml", "--as", "work/issue.yml", "--events", "events.jsonl")
    last_run = state["runtime"]["last_run"]
    assert last_run["orchestration_path"] == "work/issue.yml"
    assert last_run["text_path"] == "tries/changed.yml"
    start = json.loads(Path("events.jsonl").read_text(encoding="utf-8").splitlines()[0])
    assert start["orchestration"] == "issue.yml"
    # A run of a document has no such field.
    assert "text_path" not in run("work/issue.yml")["runtime"]["last_run"]


def test_the_document_need_not_be_there_and_is_not_made() -> None:
    write("tries/changed.yml", "prompts: {voice: {file: prompts/voice.md}}\n"
          "effects: [{type: yield, name: said, template: '{{> voice}}'}]\n")
    state = run("tries/changed.yml", "--as", "work/new.yml")
    assert found(state, "said") == "the voice"
    assert "Valid" in cof("check", "tries/changed.yml", "--as", "work/new.yml")
    assert not Path("work/new.yml").exists()


def test_the_rules_are_those_of_the_text() -> None:
    steps = "effects:\n  - {type: yield, name: a, template: x}\n  - {type: yield, name: b, template: x}\n"
    write("tries/changed.yml", steps + "rules:\n  - {step: b, only_after: a}\n")
    assert "Its rule holds" in cof("check", "tries/changed.yml", "--as", "work/new.yml")
    assert found(run("tries/changed.yml", "--as", "work/new.yml"), "b") == "x"
    assert not Path("work/new.yml").exists()
    # Also where there is a file, and the line is that of the text.
    write("tries/changed.yml", steps + "rules:\n  - {step: a, only_after: b}\n")
    for path in ("work/new.yml", "work/issue.yml"):
        for command in ("run", "check"):
            said = cof(command, "tries/changed.yml", "--as", path, code=1)
            assert f"{Path(path).name}:5: this rule can be broken: a runs only after b" in said


def test_the_format_is_that_of_the_text() -> None:
    document = {"effects": [{"type": "yield", "name": "said", "template": "json"}]}
    # A tab between tokens is JSON, and no YAML.
    write("tries/changed.json", '{\n\t"effects":' + json.dumps(document["effects"]) + "}")
    assert found(run("tries/changed.json", "--as", "work/issue.yml"), "said") == "json"
    assert json.loads(cof("check", "tries/changed.json", "--as", "work/issue.yml", "--json"))["ok"]
    assert found(run("tries/changed.yml", "--as", "work/issue.json"), "said")


def test_a_file_that_leads_back_to_itself_is_still_a_cycle() -> None:
    write("work/issue.yml", "effects: [{type: use, name: b, path: back.yml}]\n")
    for command in ("run", "check"):
        said = cof(command, "tries/changed.yml", "--as", "work/issue.yml", code=1)
        assert "Cycle: " in said
    # Of the text itself, which nothing leads back to, there is none.
    write("work/issue.yml", "effects: []\n")
    assert "Valid" in cof("check", "tries/changed.yml", "--as", "work/issue.yml")


def test_check_names_the_document_and_places_a_problem_in_the_text() -> None:
    write(
        "tries/changed.yml",
        "effects:\n  - {type: yield, name: said, template: hi}\n"
        "  - {type: use, name: gone, path: gone.yml}\nruntime: {max_concurrency: 2}\n",
    )
    report = json.loads(
        cof("check", "tries/changed.yml", "--as", "work/issue.yml", "--json", code=1)
    )
    assert report["errors"][0].startswith("issue.yml: ")
    assert report["warnings"] == [
        "Applied host settings from issue.yml: runtime.max_concurrency"
    ]
    # The same as of the document, if the text stood there.
    write("work/issue.yml", Path("tries/changed.yml").read_text(encoding="utf-8"))
    assert report == json.loads(cof("check", "work/issue.yml", "--json", code=1))


def test_a_saved_run_counts_by_the_checksum_of_the_text() -> None:
    text = "effects:\n" + "".join(
        f"  - {{type: tool, name: {name}, provider: uuid}}\n" for name in "abc"
    )
    write("work/issue.yml", text)
    write("tries/changed.yml", text + "# changed\n")
    write("tries/same.yml", text)
    cof("run", "work/issue.yml", "--out", "first.json")
    first = json.loads(Path("first.json").read_text(encoding="utf-8"))
    step = ("--as", "work/issue.yml", "--state", "first.json", "--from", "prime.b",
            "--until", "prime.b")

    refused = cof("run", "tries/changed.yml", *step, code=1)
    assert "work/issue.yml changed since the run being resumed" in refused
    for state in (run("tries/changed.yml", *step, "--force"), run("tries/same.yml", *step)):
        assert found(state, "a") == found(first, "a")
        assert found(state, "b") != found(first, "b")
        assert "c" not in state["prime"]


def test_an_old_checksum_of_the_same_text_counts_too() -> None:
    """Before #407, it was one of the bytes of the document and its prompts."""
    from circuitry.core.resume import _legacy_document_sha256

    text = "effects: [{type: tool, name: a, provider: uuid}]\n"
    write("tries/same.yml", text)
    old = write("work/old.yml", text)
    state = run("tries/same.yml", "--as", "work/issue.yml")
    state["runtime"]["last_run"]["document_hash"] = "sha-of-something-else"
    write("first.json", json.dumps(state))
    again = ("run", "tries/same.yml", "--as", "work/issue.yml", "--state", "first.json",
             "--resume", "x")
    cof(*again, code=1)
    state["runtime"]["last_run"]["document_hash"] = _legacy_document_sha256(old)
    write("first.json", json.dumps(state))
    cof(*again)


def test_last_repeats_both_and_reads_the_text_anew(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    run("tries/changed.yml", "--as", "work/issue.yml")
    write("tries/changed.yml", "effects: [{type: yield, name: said, template: anew}]\n")
    assert "can't be combined with --as." in cof("run", "--last", "--as", "x.yml", code=1)
    (tmp_path / "elsewhere").mkdir()
    monkeypatch.chdir(tmp_path / "elsewhere")

    said = cof("run", "--last", "--out", str(tmp_path / "again.json"))

    assert "Resolved orchestration and as against" in said
    state = json.loads((tmp_path / "again.json").read_text(encoding="utf-8"))
    assert found(state, "said") == "anew"
    assert state["runtime"]["last_run"]["text_path"] == str(tmp_path / "tries/changed.yml")
    # `--resume last` asks which document the last run was one of.
    monkeypatch.chdir(tmp_path)
    cof("run", "tries/changed.yml", "--as", str(tmp_path / "work/issue.yml"), "--resume", "last")
    refused = cof("run", "tries/changed.yml", "--resume", "last", code=1)
    assert "The last run was" in refused
    # The run view can't repeat it, and says what can.
    stash = read_last_run(tmp_path / "home" / "last-run.json")
    assert stash is not None
    assert "`cof run --last` repeats it" in stash.blocked_reason


@pytest.mark.parametrize(
    ("text", "path", "sentence"),
    [
        ("tries/changed.yml", "utilities/critique",
         "--as wants the path of a document, such as ./issue.yml, and 'utilities/critique' isn't one."),
        ("tries/changed.yml", "work", "--as wants the path of a document, "),
        ("tries/changed.yml", "nowhere/issue.yml", "--as nowhere/issue.yml: there is no folder "),
        ("utilities/critique", "work/issue.yml",
         "--as runs the text of a file, and there is none at utilities/critique."),
    ],
)  # fmt: skip
def test_what_cannot_be_is_an_error(text: str, path: str, sentence: str) -> None:
    assert sentence in cof("run", text, "--as", path, code=1)
    if text.startswith("tries"):
        assert sentence[:40] in cof("check", text, "--as", path, code=2)


@pytest.fixture
def library(folder: Path) -> str:
    """A config with a library whose cache is `fetched`, and a document in it."""
    source = {"type": "github", "name": "hub", "repo": "owner/name",
              "cache_dir": str(folder / "fetched")}
    write("config.json", json.dumps({"runtime": {"library": {"sources": [source]}}}))
    write("fetched/hub/sha1/entry.yml", "effects: []\n")
    write("fetched/hub/sha1/part.yml", "effects: [{type: tool, name: p, provider: shell, "
          "params: {command: echo, args: [hi]}}]\n")
    write("fetched/hub/sha1/profiles/theirs.yml", "out: theirs.json\n")
    return "config.json"


def test_a_text_is_your_own_wherever_it_stands(library: str) -> None:
    write("tries/changed.yml", "runtime: {max_concurrency: 3}\n"
          "effects: [{type: tool, name: a, provider: shell, params: {command: echo, args: [hi]}}]\n")
    where = ("--as", "fetched/hub/sha1/entry.yml", "--config", library)

    state = run("tries/changed.yml", *where)

    # Its settings apply, and nobody is asked what it may do.
    assert state["runtime"]["effective_settings"]["runtime"]["max_concurrency"] == 3
    assert found(state, "a") == "hi\n"
    # The folder's own profile is still somebody else's.
    said = cof("run", "tries/changed.yml", *where, "--profile", "theirs")
    assert "Ignored out from profile 'theirs'" in said
    assert not Path("theirs.json").exists()


def test_what_a_text_uses_from_a_library_asks_as_always(library: str) -> None:
    write("tries/changed.yml", "effects:\n  - {type: yield, name: first, template: hi}\n"
          "  - {type: use, name: part, path: part.yml}\n")
    where = ("--as", "fetched/hub/sha1/entry.yml", "--config", library, "--out", "run.json")
    said = cof("run", "tries/changed.yml", *where, code=1)
    assert "needs capabilities nobody has consented to: shell" in said
    # Before anything runs.
    assert not Path("run.json").exists()


def test_a_document_of_a_library_is_no_text_of_your_own(library: str) -> None:
    said = cof(
        "run", "fetched/hub/sha1/part.yml", "--as", "work/issue.yml", "--config", library, code=1
    )
    assert "part.yml came from a library" in said


def test_a_plain_run_starts_from_the_try_that_persistence_has_kept() -> None:
    kept = "runtime: {persistence: {enabled: true, backend: jsonl-file, path: kept.jsonl}}\n"
    write("work/issue.yml", kept + "effects: [{type: yield, name: who, template: '{{input.who}}'}]\n")
    write("tries/changed.yml", TEXT + kept)

    run("tries/changed.yml", "--as", "work/issue.yml", "-e", "who=somebody")

    assert found(run("work/issue.yml"), "who") == "somebody"
    assert found(run("work/issue.yml", "-e", "who=me"), "who") == "me"
