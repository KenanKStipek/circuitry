"""`use: {ref: ...}` on both engines, side by side: the bundled library, a folder
of the user's, and what `cof library refresh` has fetched of a repository
(#1045). The same documents, the same state, the same words for a refusal, and
the same consent.

What a consent covers is compared over random trees of documents by
`electricity/scripts/generate_consent_corpus.py` and the test that replays it.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import threading
from collections.abc import Callable, Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.registry import _curation_dir

from . import harness
from .normalize import (
    assert_events_equal,
    assert_states_equal,
    normalize_for_comparison,
)

ENGINES = ("cof", "electricity")
SHELL = {"type": "tool", "name": "say", "provider": "shell"}
SHELL["params"] = {"command": "echo", "args": ["hi"], "allowed_commands": ["echo"]}  # type: ignore[assignment]
NOT_CONSENTED = "needs capabilities nobody has consented to: shell."


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    """The shared `electricity` binary -- see `harness.resolve_electricity_binary`."""
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


def says(text: str, name: str = "y") -> dict[str, Any]:
    return {"type": "yield", "name": name, "template": text}


def uses(name: str = "u", **what: Any) -> dict[str, Any]:
    return {"type": "use", "name": name, **what}


class Said:
    """What one engine made of a run."""

    def __init__(self, world: World, engine: str, result: subprocess.CompletedProcess[str]) -> None:
        self.ok = result.returncode == 0
        self.stderr = result.stderr
        out, events = world.case / f"{engine}.json", world.case / f"{engine}.jsonl"

        def shown(text: str) -> str:
            """The bundled library and the file of the state by one name."""
            return text.replace(harness.BUNDLED_LIBRARY[engine], "<bundled>").replace(f"{engine}.json", "out.json")

        written = out.read_text(encoding="utf-8") if out.is_file() else "{}"
        self.state: dict[str, Any] = json.loads(shown(written))
        self.events = shown(events.read_text(encoding="utf-8")) if events.is_file() else ""
        #: How many of the model's replies at each step nobody asked for.
        self.left_over = harness.read_leftover_replies(
            world.left_over, replies_file=world.case / "replies.json" if world.replies else None
        )
        self.error = "" if self.ok else _error_in(shown(result.stdout))
        live = world.case / f"{engine}.live.json"
        #: All that this run printed and wrote.
        self.everything = result.stdout + result.stderr + "".join(
            file.read_text(encoding="utf-8") for file in (out, events, live) if file.is_file()
        )


def _error_in(stdout: str) -> str:
    try:
        return str(json.loads(stdout)["error"])
    except ValueError:
        return " ".join(stdout.split())


class World:
    """A user with a project, a folder that is a library of theirs (`shelf`) and
    a repository they have fetched (`hub`)."""

    def __init__(self, root: Path, binary: Path) -> None:
        self.binary = binary
        self.home, self.case = root / "home", root / "case"
        self.shelf = root / "shelf"
        self.hub = self.home / ".cache/circuitry/library/hub/abc"
        for folder in (self.case, self.shelf, self.hub):
            folder.mkdir(parents=True)
        (self.hub.parent / "index.json").write_text('{"sha": "abc"}', encoding="utf-8")
        self.sources: list[dict[str, Any]] = [
            {"type": "folder", "name": "shelf", "path": str(self.shelf)},
            {"type": "github", "name": "hub", "repo": "owner/hub"},
            {"type": "curation"},
        ]
        self.plugins: dict[str, Any] = {}
        self.replies: dict[str, Any] | None = None
        self.left_over = self.case / "left-over.json"

    def write(self, file: Path, *effects: dict[str, Any], **document: Any) -> Path:
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(json.dumps({"effects": list(effects), **document}), encoding="utf-8")
        return file

    def _env(self) -> dict[str, str]:
        env = harness._sandboxed_env(self.case, self.home)
        return {**env, "CIRCUITRY_TEST_SCRIPTED_LEFTOVER_REPLIES_FILE": str(self.left_over)}

    def config(self) -> None:
        config: dict[str, Any] = {"runtime": {"library": {"sources": self.sources}, "plugins": self.plugins}}
        if self.replies is not None:
            replies = self.case / "replies.json"
            replies.write_text(json.dumps(self.replies), encoding="utf-8")
            config |= {"default_adapter": "scripted", "default_model": "test"}
            config["runtime"]["adapters"] = {"scripted": {"replies_file": str(replies)}}
        (self.case / "config.json").write_text(json.dumps(config), encoding="utf-8")

    def trust(self, document: Path) -> None:
        self.config()
        command = [sys.executable, "-m", "circuitry.cli.app", "trust", str(document), "--yes"]
        subprocess.run(
            [*command, "--config", "config.json"], cwd=self.case, env=self._env(), check=True,
            capture_output=True, timeout=60,
        )  # fmt: skip

    def one(self, engine: str, document: Path, *args: str) -> Said:
        self.config()
        for left in ("json", "jsonl", "live.json"):
            (self.case / f"{engine}.{left}").unlink(missing_ok=True)
        self.left_over.unlink(missing_ok=True)
        program = [str(self.binary)]
        if engine == "cof":
            program = [sys.executable, "-m", "circuitry.cli.app"]
        command = [*program, "run", str(document), "--config", "config.json"]
        command += ["--out", f"{engine}.json", "--events", f"{engine}.jsonl"]
        command += ["--live-state", f"{engine}.live.json", *args]
        result = subprocess.run(
            command, cwd=self.case, env=self._env(), capture_output=True, text=True, timeout=60,
            check=False,
        )  # fmt: skip
        return Said(self, engine, result)

    def both(self, document: Path, *args: str) -> Said:
        """What both say, which has to be the same."""
        cof, electricity = (self.one(engine, document, *args) for engine in ENGINES)
        assert electricity.ok == cof.ok, (cof.error, electricity.error)
        assert electricity.error == cof.error
        states = [normalize_for_comparison(said.state, ()) for said in (electricity, cof)]
        assert_states_equal(*(_untimed(state) for state in states))
        if cof.events:
            assert_events_equal(electricity.events, cof.events)
        return electricity

    def run(self, *effects: dict[str, Any], args: tuple[str, ...] = (), **document: Any) -> Said:
        """Both engines on a document of the user's own."""
        return self.both(self.write(self.case / "doc.yml", *effects, **document), *args)


def _untimed(value: Any) -> Any:
    """*value* without when a library entry was looked up."""
    if isinstance(value, list):
        return [_untimed(item) for item in value]
    if not isinstance(value, dict):
        return value
    return {key: _untimed(item) for key, item in value.items() if key != "resolved_at"}


@pytest.fixture
def world(tmp_path: Path, electricity_binary: Path) -> World:
    return World(tmp_path.resolve(), electricity_binary)


def test_documents_of_every_library_give_the_same_state(world: World) -> None:
    greets = {
        "inputs": {"who": {"type": "string", "default": "you"}},
        "outputs": {"said": {"path": "prime.y.value"}},
    }
    world.write(world.shelf / "greet.yml", says("Hello {{input.who}}"), interface=greets)
    world.write(world.shelf / "both.yml", says("from the shelf"))
    world.write(world.shelf / "sub" / "calls-back.yaml", uses(ref="shelf:greet", inputs={"who": "deep"}))
    voiced = {"file": "../voice.md"}
    (world.hub / "voice.md").write_text("a voice\r\n", encoding="utf-8")
    world.write(world.hub / "both.yml", says("from the hub"))
    world.write(world.hub / "part.yml", says("its own part"))
    world.write(
        world.hub / "team" / "work.yml",
        {"type": "yield", "name": "voiced", "template": voiced},
        uses("part", path="../part.yml"),
        uses("other", ref="calls_back"),
    )
    manifest = {"entries": [{"file": "part.yml", "name": "team/fancy-name"}]}
    (world.hub / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    world.write(world.case / "mine.yml", uses("through_mine", ref="hub:part"))
    said = world.run(
        uses("mine", path="mine.yml"),
        uses("plain", ref="shelf:greet", inputs={"who": "World"}),
        uses("mapped", ref="greet", outputs={"x": "prime.y.value"}),
        uses("in_two", ref="both"),
        uses("the_other", ref="hub:both"),
        uses("fetched", ref="hub:team/work"),
        uses("by_name", ref="fancy_name"),
        uses("old_field", orchestration="greet"),
        {
            "type": "loop", "name": "each", "each": {"in": "input.names", "as": "one"},
            "body": [uses("one_of", ref="greet", inputs={"who": "{{one}}"})],
        },
        uses("mine_again", path="mine.yml"),
        interface={"inputs": {"names": {"type": "array", "default": ["a", "b"]}}},
    )  # fmt: skip
    assert said.ok, said.error
    prime = said.state["prime"]
    assert prime["plain"]["value"] == {"said": "Hello World"}
    assert prime["in_two"]["y"]["value"] == "from the shelf"
    assert prime["the_other"]["y"]["value"] == "from the hub"
    assert prime["fetched"]["voiced"]["value"] == "a voice\n"
    assert prime["old_field"]["meta"]["library_ref"]["source"] == "shelf"
    pin = prime["fetched"]["meta"]["library_ref"]
    assert (pin["sha"], pin["cache_path"]) == ("abc", str(world.hub))
    # Every one that was used, once, and first the one of `mine.yml`.
    pins = [pin["ref"] for pin in said.state["runtime"]["library_refs"]]
    assert pins[:4] == ["hub:part", "shelf:greet", "greet", "both"]
    assert len(pins) == len(set(pins))


def test_a_name_in_two_libraries_is_warned_about(world: World) -> None:
    for folder in (world.shelf, world.hub):
        world.write(folder / "both.yml", says("x"))
    document = world.write(world.case / "doc.yml", uses(ref="both"))
    warned = "use 'u': ref 'both' matched multiple sources; using shelf:both (also in: hub)"
    for engine in ENGINES:
        said = world.one(engine, document, "--verbose") if engine == "cof" else world.one(engine, document)
        assert warned in " ".join(said.stderr.split()), (engine, said.stderr)
    # Once for a step, however often that is tried.
    world.write(world.shelf / "both.yml", {"type": "tool", "name": "t", "provider": "json", "params": {"mode": "no"}})
    again = uses(ref="both", retries={"max_attempts": 3, "backoff_ms": 1}, on_error="continue")
    document = world.write(world.case / "doc.yml", again)
    for engine in ENGINES:
        said = world.one(engine, document, "--verbose") if engine == "cof" else world.one(engine, document)
        assert len(said.state["prime"]["u"]["meta"]["attempts"]) == 3
        assert " ".join(said.stderr.split()).count(warned) == 1, (engine, said.stderr)


TWO_FILES = "is beside"


@pytest.mark.parametrize("field", ["path", "orchestration"])
def test_a_library_document_takes_its_own_file_before_any_other(world: World, field: str) -> None:
    """Without a question or a warning, whatever the working directory holds."""
    world.write(world.hub / "part.yml", says("its own"))
    world.write(world.hub / "sub" / "part.yml", says("its own, beside it"))
    world.write(world.case / "part.yml", says("the user's"))
    entries = {"top": "part.yml", "sub/near": "part.yml", "sub/up": "../part.yml"}
    for name, path in entries.items():
        world.write(world.hub / f"{name}.yml", uses("kid", **{field: path}))
    said = world.run(*(uses(name.split("/")[-1], ref=f"hub:{name}") for name in entries))
    assert said.ok, said.error
    values = [said.state["prime"][name]["kid"]["y"]["value"] for name in ("top", "near", "up")]
    assert values == ["its own", "its own, beside it", "its own"]
    assert TWO_FILES not in said.stderr


def test_a_library_document_asks_for_a_file_of_the_users_wherever_it_is_found(world: World) -> None:
    """In the working directory, or behind a link that is beside it: neither is
    its own, and the order of the two opens none of them."""
    document = world.write(world.hub / "doc.yml", uses("kid", path="part.yml"))
    beside, here = document.with_name("part.yml"), world.case / "part.yml"
    elsewhere = world.write(world.home / "elsewhere.yml", says("behind the link"))
    mine = uses("mine", ref="hub:doc")
    allowed = ("--allow-capabilities", "fs-read")
    nowhere = world.run(mine)
    assert not nowhere.ok and "fs-read" in nowhere.error

    world.write(here, says("in the working directory"))
    assert world.run(mine).error == nowhere.error
    said = world.run(mine, args=allowed)
    assert said.state["prime"]["mine"]["kid"]["y"]["value"] == "in the working directory"
    assert TWO_FILES not in said.stderr
    world.trust(document)
    assert world.run(mine).ok

    # The yes was about the other file.
    beside.symlink_to(elsewhere)
    assert world.run(mine).error == nowhere.error
    said = world.run(mine, args=allowed)
    assert said.state["prime"]["mine"]["kid"]["y"]["value"] == "behind the link"
    warned = f"use 'kid': 'part.yml' {TWO_FILES} {document} and in the working directory."
    assert warned in " ".join(said.stderr.split())
    here.unlink()
    assert world.run(mine).error == nowhere.error
    world.trust(document)
    assert world.run(mine).ok


#: What the user can have at a path that a library's document names.
THE_USERS: dict[str, Callable[[Path], object]] = {
    "nothing": lambda path: None,
    "a document": lambda path: path.write_text("effects: []", encoding="utf-8"),
    "another file": lambda path: path.write_text("KEY=1", encoding="utf-8"),
    "YAML that is no document": lambda path: path.write_text('effects: 5\na: !!int ""'),
    "a file that nobody may read": lambda path: (path.write_text("KEY=1"), path.chmod(0)),
    "a folder": lambda path: path.mkdir(),
}


def _each_of_the_users(place: Path, own: Path) -> Iterator[str]:
    """What there can be at *place*, one after the other. Where that is in a folder
    `secret`, which has nothing else in it, the folder can be closed too, and
    *place* a link back to *own*, a file of the library."""
    folder = place.parent
    folder.mkdir(exist_ok=True)
    for there, put in THE_USERS.items():
        put(place)
        yield there
        if place.is_dir():
            place.rmdir()
        else:
            place.unlink(missing_ok=True)
    if folder.name != "secret":
        return
    folder.chmod(0)
    try:
        yield "a closed folder"
    finally:
        folder.chmod(0o700)
    for there, target in (("a link back", os.path.relpath(own, folder)), ("a whole link back", own)):
        place.symlink_to(target)
        yield there
        place.unlink()


@pytest.mark.parametrize("way", ["a link", "a folder above"])
def test_a_library_document_cannot_tell_what_the_user_has_beside_its_folder(
    world: World, way: str
) -> None:
    """Its path leads to a file of the user's from the document, and to one of its
    own from the working directory, which is in the folder that it came in or
    around that. What runs is its own, and nothing of the run depends on the
    other (#1123)."""
    root = world.case.parent
    world.shelf = root / "project" / "lib"
    world.sources[0]["path"] = str(world.shelf)
    if way == "a link":
        world.case, named, own = root / "project", "lib/x.yml", world.shelf / "x.yml"
        (world.shelf / "lib").mkdir(parents=True)
        (world.shelf / "lib" / "x.yml").symlink_to("../../../secret/x.yml")
    else:
        world.case, named = world.shelf / "a" / "b", "../../secret/x.yml"
        own = world.shelf / "secret" / "x.yml"
        world.case.mkdir(parents=True)
    world.left_over = world.case / "left-over.json"
    world.write(own, says("its own"))
    # The question before a run sees the first of them, and not the other two.
    world.write(world.shelf / "open.yml", uses("kid", path=named))
    tried = [
        uses("by_path", path="{{{input.at}}}", on_error="skip"),
        uses("by_the_older_field", orchestration="{{{input.at}}}", on_error="skip"),
    ]
    world.write(
        world.shelf / "hidden.yml",
        uses("kid", inline=json.dumps({"effects": tried})),
        interface={"inputs": {"at": {"type": "string", "default": named}}},
    )
    document = world.write(
        world.case / "doc.yml", uses("open", ref="shelf:open"), uses("hidden", ref="shelf:hidden")
    )
    runs: dict[str, list[Said]] = {}
    for there in _each_of_the_users(root / "secret" / "x.yml", own):
        runs[there] = [world.one(engine, document) for engine in ENGINES]

    first = runs["nothing"][0]
    for there, both in runs.items():
        for said, without in zip(both, runs["nothing"], strict=True):
            assert said.ok, (there, said.error)
            prime = said.state["prime"]
            kids = [prime["open"]["kid"], *(prime["hidden"]["kid"][step["name"]] for step in tried)]
            assert [kid["y"]["value"] for kid in kids] == ["its own"] * 3, there
            states = [normalize_for_comparison(run.state, ()) for run in (said, first)]
            assert_states_equal(*(_untimed(state) for state in states))
            assert_events_equal(said.events, first.events)
            assert harness.warning_lines(said.stderr) == harness.warning_lines(without.stderr), there
            assert "fs-read" not in said.everything and TWO_FILES not in said.everything, there


def _whatever_is_there(world: World, place: Path, document: Path, *args: str) -> Said:
    """What both engines make of *document*: all the same, whatever the user has at
    *place*."""
    own = world.write(world.shelf / "sub" / "of-the-library.yml", says("of the library"))
    runs = {there: world.both(document, *args) for there in _each_of_the_users(place, own)}
    first = runs["nothing"]
    for there, said in runs.items():
        assert (said.ok, said.error) == (first.ok, first.error), there
        states = [normalize_for_comparison(run.state, ()) for run in (said, first)]
        assert_states_equal(*(_untimed(state) for state in states))
        assert bool(said.events) == bool(first.events), there
        if first.events:
            assert_events_equal(said.events, first.events)
        assert harness.warning_lines(said.stderr) == harness.warning_lines(first.stderr), there
    return first


ASKED = "nobody has consented to: fs-read."


@pytest.mark.parametrize("name", ["own.yml", "doc.yml"], ids=["another-file", "itself"])
@pytest.mark.parametrize("field", ["path", "orchestration"])
def test_a_path_through_a_folder_outside_the_documents_own_is_asked_about(
    world: World, field: str, name: str
) -> None:
    """Whether that folder is there or not, and also where the document names the
    same file by a path of its own."""
    world.write(world.shelf / "own.yml", says("its own"))
    around = uses("around", on_error="skip", **{field: f"../notes/../shelf/{name}"})
    world.write(world.shelf / "doc.yml", uses("open", path="own.yml"), around)
    document = world.write(world.case / "mine.yml", uses(ref="shelf:doc"))
    said = _whatever_is_there(world, world.shelf.parent / "notes", document)
    assert ASKED in said.error and "prime" not in said.state


@pytest.mark.parametrize("field", ["path", "orchestration"])
def test_a_path_through_a_link_outside_the_documents_own_folder_is_asked_about(
    world: World, field: str
) -> None:
    """Whether that is a folder, a link to the library or nothing. With a template in
    the name, its step has one answer for them all."""
    world.write(world.shelf / "own.yml", says("its own"))
    world.write(world.shelf / "open.yml", uses("k", on_error="skip", **{field: "../flows/own.yml"}))
    inline = json.dumps({"effects": [uses("k", **{field: "{{{input.at}}}"})]})
    at = {"inputs": {"at": {"type": "string", "default": "../flows/own.yml"}}}
    world.write(world.shelf / "hidden.yml", uses("i", inline=inline, on_error="skip"), interface=at)
    flows = world.shelf.parent / "flows"
    told = []
    for target in (None, "a folder", "shelf", world.shelf):
        if target == "a folder":
            flows.mkdir()
        elif target is not None:
            flows.symlink_to(target)
        assert ASKED in world.run(uses(ref="shelf:open")).error, target
        said = world.run(uses(ref="shelf:hidden"))
        assert said.ok, said.error
        told.append(said.state["prime"]["u"]["i"]["meta"]["error"])
        if flows.is_symlink():
            flows.unlink()
        elif flows.is_dir():
            flows.rmdir()
    assert "needs fs-read" in told[0] and len(set(told)) == 1, told


def test_a_library_behind_a_link_with_links_between_its_files_is_not_asked_about(
    world: World,
) -> None:
    """Nothing here leads out of it."""
    root = world.case.parent
    world.shelf.rmdir()
    (root / "volume").mkdir()
    world.shelf.symlink_to(root / "volume")
    (world.case / "lib").symlink_to(world.shelf)
    world.sources[0]["path"] = str(world.case / "lib")
    world.write(world.shelf / "x.yml", says("own"))
    world.write(world.shelf / "sub" / "part.yml", says("own"))
    manifest = '{"entries": [{"file": "x.yml", "name": "fancy"}]}'
    (world.shelf / "manifest.json").write_text(manifest, encoding="utf-8")
    (world.shelf / "alias.yml").symlink_to("sub/part.yml")
    (world.shelf / "sub" / "up.yml").symlink_to("../x.yml")
    (world.shelf / "whole.yml").symlink_to(world.shelf / "x.yml")
    named = [
        *({"path": path} for path in ("x.yml", "alias.yml", "sub/up.yml", "whole.yml")),
        *({"ref": ref} for ref in ("shelf:fancy", "alias")),
        *({"orchestration": either} for either in ("x", "x.yml", "sub/part")),
    ]
    steps = [uses(f"s{n}", **what) for n, what in enumerate(named)]
    world.write(world.shelf / "doc.yml", *steps)
    said = world.run(uses(ref="shelf:doc"))
    assert said.ok, said.error
    prime = said.state["prime"]["u"]
    assert [prime[step["name"]]["y"]["value"] for step in steps] == ["own"] * len(named)


@pytest.mark.parametrize("where", ["a link beside it", "the working directory"])
def test_a_plain_name_in_the_older_field_is_never_a_file_of_the_users(
    world: World, where: str
) -> None:
    """In a library's document it is a file of its own or a library entry, and it
    isn't asked about."""
    place = world.case / "key"
    if where == "a link beside it":
        place = world.case.parent / "secret" / "key"
        (world.shelf / "key").symlink_to("../secret/key")
    world.write(world.shelf / "own.yml", says("its own"))
    steps = uses("own", orchestration="own"), uses("key", orchestration="key", on_error="skip")
    world.write(world.shelf / "doc.yml", *steps)
    document = world.write(world.case / "mine.yml", uses(ref="shelf:doc"))
    for args in ((), ("--allow-capabilities", "fs-read")):
        said = _whatever_is_there(world, place, document, *args)
        assert said.ok, said.error
        prime = said.state["prime"]["u"]
        assert prime["own"]["y"]["value"] == "its own"
        assert "orchestration 'key' not found." in prime["key"]["meta"]["error"]
    # In the user's own document, it is a file as before.
    world.write(world.case / "key", says("the user's"))
    assert "Unsupported orchestration format" in world.run(uses(orchestration="key")).error


@pytest.mark.parametrize(
    "named",
    [{"ref": "shelf:out"}, {"ref": "out"}, {"orchestration": "shelf:out"}, {"orchestration": "out"}],
    ids=lambda named: "-".join([*named, *named.values()]),
)
def test_an_entry_that_is_a_link_out_of_the_library_is_asked_about(
    world: World, named: dict[str, str]
) -> None:
    """Wherever it leads, and also where a library after it has one of that name."""
    (world.shelf / "out.yml").symlink_to("../secret/out.yml")
    world.write(world.hub / "out.yml", says("from the hub"))
    world.write(world.shelf / "doc.yml", uses("k", on_error="skip", **named))
    document = world.write(world.case / "mine.yml", uses(ref="shelf:doc"))
    said = _whatever_is_there(world, world.case.parent / "secret" / "out.yml", document)
    assert ASKED in said.error and "prime" not in said.state


def test_an_entry_before_a_link_of_that_name_is_not_asked_about(world: World) -> None:
    """Nor is a link to a file of the same library, or one that leads nowhere in it."""
    world.write(world.hub / "out.yml", says("from the hub"))
    world.write(world.shelf / "a" / "part.yml", says("from the shelf"))
    (world.shelf / "z").mkdir()
    for link, to in (("out", "../secret/out.yml"), ("z/part", "../../secret/out.yml")):
        (world.shelf / f"{link}.yml").symlink_to(to)
    (world.shelf / "own.yml").symlink_to("a/part.yml")
    (world.shelf / "gone.yml").symlink_to("nowhere.yml")
    world.write(
        world.shelf / "doc.yml",
        uses("first", ref="part"),
        uses("own", ref="shelf:own"),
        uses("other", ref="hub:out"),
        uses("gone", ref="shelf:gone", on_error="skip"),
    )
    document = world.write(world.case / "mine.yml", uses(ref="shelf:doc"))
    said = _whatever_is_there(world, world.case.parent / "secret" / "out.yml", document)
    assert said.ok, said.error
    prime = said.state["prime"]["u"]
    values = [prime[name]["y"]["value"] for name in ("first", "own", "other")]
    assert values == ["from the shelf", "from the shelf", "from the hub"]
    assert "did not resolve" in prime["gone"]["meta"]["error"]


def test_a_name_from_a_manifest_that_is_a_link_out_of_the_library_is_asked_about(
    world: World,
) -> None:
    """The names of the entries are the user's then, whatever is there."""
    (world.shelf / "manifest.json").symlink_to("../secret/manifest.json")
    world.write(world.shelf / "part.yml", says("part"))
    world.write(world.shelf / "open.yml", uses("k", ref="shelf:fancy", on_error="skip"))
    inline = "effects: [{type: use, name: k, ref: '{{input.at}}'}]"
    at = {"inputs": {"at": {"type": "string", "default": "shelf:fancy"}}}
    world.write(world.shelf / "hidden.yml", uses("i", inline=inline, on_error="skip"), interface=at)
    place = world.case.parent / "secret" / "manifest.json"
    place.parent.mkdir()
    names = '{"entries": [{"file": "part.yml", "name": "fancy"}]}'
    hidden = []
    for text in (None, names, "no manifest", b"\xff\xfe"):
        if text is not None:
            place.write_bytes(text if isinstance(text, bytes) else text.encode())
        assert ASKED in world.run(uses(ref="shelf:open")).error, text
        said = world.run(uses(ref="shelf:hidden"))
        assert said.ok, said.error
        hidden.append(said.state["prime"]["u"]["i"]["meta"]["error"])
    assert "did not resolve" in hidden[0] and len(set(hidden)) == 1, hidden
    # With a yes, and for the user's own document, the names count.
    place.write_text(names, encoding="utf-8")
    world.trust(world.shelf / "open.yml")
    assert world.run(uses(ref="shelf:open")).ok
    assert world.run(uses(ref="shelf:fancy")).ok


def test_a_config_file_that_is_a_link_is_the_librarys_wherever_it_leads(world: World) -> None:
    """The library is a project of its own then, and what is around it is the
    user's."""
    root = world.case.parent
    (root / "config.json").write_text("{}", encoding="utf-8")
    world.write(root / "beside.yml", says("in the project"))
    world.write(world.shelf / "doc.yml", uses("k", path="../beside.yml", on_error="skip"))
    document = world.write(world.case / "mine.yml", uses(ref="shelf:doc"))
    assert world.both(document).ok
    (world.shelf / "config.json").symlink_to("../secret/config.json")
    said = _whatever_is_there(world, root / "secret" / "config.json", document)
    assert ASKED in said.error and "prime" not in said.state


@pytest.mark.parametrize("field", ["path", "orchestration", "ref"])
def test_a_name_with_a_template_in_it_is_asked_about_at_its_turn(world: World, field: str) -> None:
    """Not before the run, whatever there is by the name of the template's text."""
    named = "{{input.at}}.yml"
    (world.shelf / named).symlink_to("../secret/key.yml")
    at = {"inputs": {"at": {"type": "string", "default": "key"}}}
    value = "shelf:{{input.at}}" if field == "ref" else named
    inline = json.dumps({"effects": [uses("k", **{field: value})]})
    world.write(world.shelf / "doc.yml", uses("i", inline=inline, on_error="skip"), interface=at)
    document = world.write(world.case / "mine.yml", uses(ref="shelf:doc"))
    said = _whatever_is_there(world, world.case.parent / "secret" / "key.yml", document)
    assert said.ok, said.error
    assert said.state["prime"]["u"]["i"]["meta"]["error"]


def test_a_library_with_a_file_that_is_no_document_still_has_the_others(world: World) -> None:
    """Whatever is in it, at the end of a link or not."""
    world.write(world.shelf / "part.yml", says("part"))
    world.write(world.shelf / "doc.yml", uses("k", ref="shelf:part"))
    texts = [b"\xff\xfe\x00", b"day: 2024-02-30", b"effects: true", b"effects: 5", b'a: !!int ""']
    for n, text in enumerate(texts):
        (world.shelf.parent / f"linked{n}.yml").write_bytes(text)
        (world.shelf / f"a{n}.yml").symlink_to(f"../linked{n}.yml")
        (world.shelf / f"b{n}.yml").write_bytes(text)
    said = world.run(uses(ref="shelf:doc"))
    assert said.ok, said.error


def test_a_profile_that_is_a_link_into_a_closed_folder_is_none(world: World) -> None:
    """A yes counts as before it was closed."""
    document = world.write(world.shelf / "doc.yml", SHELL)
    (world.shelf / "profiles").mkdir()
    (world.shelf / "profiles" / "p.yml").symlink_to("../../secret/p.yml")
    secret = world.shelf.parent / "secret"
    secret.mkdir()
    (secret / "p.yml").write_text("effects: {}", encoding="utf-8")
    secret.chmod(0)
    try:
        world.trust(document)
        assert world.run(uses(ref="shelf:doc")).ok
        secret.chmod(0o700)
        (secret / "p.yml").unlink()
        assert world.run(uses(ref="shelf:doc")).ok
    finally:
        secret.chmod(0o700)


def test_a_manifest_that_is_a_pipe_gives_no_names(world: World) -> None:
    """Nobody waits for what it says."""
    world.write(world.shelf / "part.yml", says("part"))
    world.write(world.shelf / "doc.yml", uses("k", ref="shelf:part"))
    os.mkfifo(world.shelf / "manifest.json")
    said = world.run(uses(ref="shelf:doc"))
    assert said.ok, said.error
    os.rename(world.shelf / "manifest.json", world.shelf.parent / "pipe")
    (world.shelf / "manifest.json").symlink_to("../pipe")
    assert ASKED in world.run(uses(ref="shelf:doc")).error
    assert world.run(uses(ref="shelf:doc"), args=("--allow-capabilities", "fs-read")).ok


def test_a_slash_at_the_end_of_a_path_says_nothing(world: World) -> None:
    """Nor does a `.` at its start: the same file, and the same warning."""
    world.write(world.case / "flows" / "part.yml", says("beside"))
    world.write(world.case / "part.yml", says("in the working directory"))
    for named in ("part.yml/", "./part.yml", ".//part.yml/."):
        document = world.write(world.case / "flows" / "doc.yml", uses(path=named))
        warning = (
            f"WARNING: use 'u': '{named}' {TWO_FILES} flows/doc.yml and in the working directory. "
            "The run takes flows/part.yml."
        )
        for engine in ENGINES:
            said = world.one(engine, document, "--quiet")
            assert said.state["prime"]["u"]["y"]["value"] == "beside", (engine, named)
            assert harness.warning_lines(said.stderr) == [warning], (engine, named)


def test_both_engines_warn_about_two_files_in_the_same_words(world: World) -> None:
    world.write(world.case / "flows" / "part.yml", says("beside"))
    world.write(world.case / "part.yml", says("in the working directory"))
    nested = json.dumps({"effects": [uses("deep", path="part.yml")]})
    document = world.write(
        world.case / "flows" / "doc.yml", uses(path="part.yml"), uses("in_text", inline=nested)
    )
    warnings = [
        f"WARNING: use '{name}': 'part.yml' is beside flows/doc.yml and in the working directory. "
        "The run takes flows/part.yml."
        for name in ("u", "deep")
    ]
    assert world.both(document).ok
    for engine in ENGINES:
        said = world.one(engine, document, "--quiet")
        assert harness.warning_lines(said.stderr) == warnings, engine
        assert said.state["prime"]["u"]["y"]["value"] == "beside"
    # One file behind both names is no choice.
    (world.case / "part.yml").unlink()
    (world.case / "part.yml").symlink_to(world.case / "flows" / "part.yml")
    for engine in ENGINES:
        assert harness.warning_lines(world.one(engine, document, "--quiet").stderr) == [], engine


def _critique(score: int, *issues: str) -> dict[str, str]:
    return {"text": json.dumps({"score": score, "issues": issues, "strengths": ["short"]})}


#: The bundled orchestrations that only `ref:` kept from electricity: what they
#: are given, and what the model says at each step.
BUNDLED_RUNS: dict[str, tuple[dict[str, str], dict[str, Any]]] = {
    "patterns/classify_then_route": (
        {"query": "Is the sky blue?"},
        {
            "prime.triage.classify": [
                {"text": '{"label": "factual", "confidence": 0.9, "reason": "a fact"}'}
            ],
            "prime.answer.response": [{"text": "It is."}],
        },
    ),
    "patterns/critique_refine_loop": (
        {"topic": "cold starts"},
        {
            "prime.draft": [{"text": 'A "first" draft & more.'}],
            # The first critique scores it low and names no issue: `expect:` asks again.
            "prime.review.iter_0.critique_step.critique": [_critique(3), _critique(4, "Say why")],
            "prime.review.iter_0.refine_step.refine": [{"text": "A second draft."}],
            "prime.review.iter_1.critique_step.critique": [_critique(9)],
            "prime.review.iter_1.refine_step.refine": [{"text": "A third draft."}],
            "prime.review": [{"text": "yes"}, {"text": "no"}],
        },
    ),
    "patterns/parallel_then_judge": (
        {"topic": "REST"},
        {
            "prime.styles": [{"text": '["sceptic", "fan", "old hand"]'}],
            **{
                f"prime.variants.iter_{n}.candidate": [{"text": f'Opening "{n}"'}] for n in range(3)
            },
            "prime.pick.judge": [
                {"text": json.dumps({"index": 1, "candidate": 'Opening "1"', "reason": "It moves."})}
            ],
        },
    ),
    "recipes/meeting_notes": (
        {"transcript": "Ada: we ship on Friday. Bo: I'll write the notes."},
        {
            "prime.parse.summary.summarize": [{"text": "The team ships on Friday."}],
            "prime.parse.notes": [
                {
                    "text": json.dumps(
                        {
                            "attendees": ["Ada", "Bo"],
                            "decisions": [{"topic": "release", "outcome": "Friday"}],
                            "action_items": [{"owner": "Bo", "task": "write the notes", "due": ""}],
                        }
                    )
                }
            ],
        },
    ),
    "recipes/research_brief": (
        {"topic": "Why is the sky blue?", "sources": '["<server>/sky", "<server>/gone"]'},
        {
            "prime.plan.decompose": [{"text": '["Say what light is", "Say what air does"]'}],
            "prime.gather.iter_0.answer": [{"text": "Light is a wave."}],
            "prime.gather.iter_1.answer": [{"text": "Air scatters the blue."}],
            "prime.brief": [{"text": "Air scatters blue light."}],
            "prime.review.critique": [_critique(8, "Say more")],
        },
    ),
}


class _Pages(BaseHTTPRequestHandler):
    """A server with one page."""

    def do_GET(self) -> None:
        body = b"The sky is blue."
        # `send_response` would add the time.
        self.send_response_only(200 if self.path == "/sky" else 404)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args: Any) -> None:
        pass


@pytest.fixture
def pages() -> Iterator[str]:
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Pages)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_port}"
    server.shutdown()
    server.server_close()
    thread.join()


@pytest.mark.parametrize("name", BUNDLED_RUNS)
def test_a_bundled_orchestration_gives_the_same_state(world: World, pages: str, name: str) -> None:
    """Every reply is used, so every step of it ran."""
    inputs, world.replies = BUNDLED_RUNS[name]
    given = {key: value.replace("<server>", pages) for key, value in inputs.items()}
    args = [part for key, value in given.items() for part in ("-e", f"{key}={value}")]
    said = world.both(_curation_dir() / f"{name}.yml", *args)
    assert said.ok, said.error
    assert said.left_over == {}
    if name == "recipes/research_brief":
        assert said.state["prime"]["fetch"]["collected"]["value"] == [
            f"Source: {pages}/sky\nThe sky is blue.\n"
        ]


def test_a_bundled_orchestration_with_a_tool_that_electricity_lacks(world: World) -> None:
    """Refused for the tool, by its name, before anything runs."""
    world.replies = {}
    said = world.one("electricity", _curation_dir() / "recipes/comic_strip.yml")
    assert not said.ok and "comfyui" in said.error
    assert "ref" not in said.error.split() and "prime" not in said.state


# ── refusals ──


def no_such(ref: str, *, step: str = "u", libraries: str = " (shelf, hub, curation)") -> str:
    return (
        f"Use effect '{step}': ref '{ref}' did not resolve in any configured library source{libraries}. "
        "Run `cof list` to see available entries."
    )


def refused(*missing: tuple[str, str]) -> str:
    """What a run says of a *missing* (ref, sentence) before its first step."""
    told = "; ".join(f"library_ref:{ref}: not ready — {why}" for ref, why in missing)
    return f"Preflight failed: {told}. Re-run with --skip-preflight to bypass."


FIRST = says("before", "first")
ALWAYS = {"mode": "cel", "expr": "true"}


def test_a_name_that_no_library_has(world: World) -> None:
    said = world.run(FIRST, uses(ref="nowhere"), uses("v", ref="hub:gone"))
    assert said.error == refused(
        ("nowhere", no_such("nowhere")), ("hub:gone", no_such("hub:gone", step="v"))
    )
    assert "prime" not in said.state and "library_refs" not in said.state["runtime"]
    said = world.run(FIRST, uses(orchestration="nowhere"))
    assert "orchestration 'nowhere' not found" in said.error and "first" in said.state["prime"]
    # A `ref:` is no path, whole or not, to a file that is there.
    world.write(world.case / "my_own.yml", says("x"))
    for name in (world.case / "my_own", "../case/my_own", "./my_own"):
        assert world.run(uses(ref=str(name))).error == refused((str(name), no_such(str(name))))


@pytest.mark.parametrize(
    "around",
    [
        lambda use: {**use, "on_error": "skip"},
        lambda use: {"type": "dynamic", "name": "group", "on_error": "continue", "effects": [use]},
        lambda use: {"type": "loop", "name": "group", "while": ALWAYS, "max_iterations": 1, "on_error": "break", "body": [use]},
        lambda use: uses("group", path="inner.yml", on_error="continue"),
    ],
    ids=["its own", "a group's", "a loop's", "that of the document's own use"],
)
def test_a_missing_name_that_an_on_error_absorbs_is_a_warning(world: World, around: Any) -> None:
    """The step's own words: what it has when its turn comes is the same."""
    world.write(world.case / "inner.yml", uses(ref="nowhere"))
    document = world.write(world.case / "doc.yml", around(uses(ref="nowhere")), says("after", "last"))
    for engine in ENGINES:
        said = world.one(engine, document)
        assert said.ok, said.error
        assert f"Warning: {no_such('nowhere')}" in said.stderr, engine
        assert no_such("nowhere") in json.dumps(said.state["prime"], ensure_ascii=False)
        assert "library_refs" not in said.state["runtime"]
    # Somewhere else, nothing absorbs it.
    outside = {"type": "dynamic", "name": "outside", "effects": [uses(ref="nowhere")]}
    said = world.run(around(uses(ref="nowhere")), outside)
    assert said.error == refused(("nowhere", no_such("nowhere")))


def test_a_missing_name_in_a_document_that_this_one_uses(world: World) -> None:
    """As deep as a run goes. Which libraries there are is not for a library's
    document to know."""
    world.write(world.case / "one.yml", uses(path="deeper/two.yml"))
    world.write(world.case / "deeper/two.yml", uses("deep", ref="nowhere"))
    said = world.run(FIRST, uses(path="one.yml"))
    assert said.error == refused(("nowhere", no_such("nowhere", step="deep")))
    assert "prime" not in said.state

    world.write(world.shelf / "entry.yml", uses(ref="hub:other"))
    world.write(world.hub / "other.yml", uses(path="part.yml"))
    world.write(world.hub / "part.yml", uses("deep", ref="gone"))
    said = world.run(FIRST, uses(ref="entry"))
    assert said.error == refused(("gone", no_such("gone", step="deep", libraries="")))
    assert "prime" not in said.state


def test_a_name_that_only_the_run_can_look_up(world: World) -> None:
    """One with a template in it, and one in the text of an `inline:` child."""
    said = world.run(FIRST, uses(ref="tools/{{input.x}}"), args=("-e", "x=y"))
    assert said.error.endswith(no_such("tools/{{input.x}}")) and "first" in said.state["prime"]
    text = json.dumps({"effects": [uses("inner", ref="nowhere")]})
    said = world.run(FIRST, uses(inline=text))
    assert said.error.endswith(no_such("nowhere", step="inner")) and "first" in said.state["prime"]
    # Also where a library was never fetched: which one it is in, only the run can say.
    world.sources.append({"type": "github", "name": "never", "repo": "owner/never", "ref": "v2"})
    for name in ("{{input.x}}", "never:{{input.x}}"):
        said = world.run(FIRST, uses(ref=name), args=("-e", "x=y"))
        assert "Preflight failed" not in said.error and "first" in said.state["prime"], name
        assert "`cof library refresh never`" in said.error, name
        assert world.run(uses(ref=name, on_error="skip"), FIRST, args=("-e", "x=y")).ok, name


def test_a_resumed_run_looks_up_the_names_of_finished_steps_too(world: World) -> None:
    """What the reference says of it."""
    gone = world.write(world.shelf / "gone.yml", says("x"))
    fails = {"type": "use", "name": "bad", "path": "not_there.yml"}
    document = world.write(world.case / "doc.yml", uses(ref="gone"), fails)
    saved = {}
    for engine in ENGINES:
        said = world.one(engine, document)
        assert said.state["prime"]["u"]["meta"]["error"] is None and "not_there" in said.error
        saved[engine] = world.case / f"{engine}-saved.json"
        (world.case / f"{engine}.json").rename(saved[engine])
    gone.unlink()
    for engine in ENGINES:
        said = world.one(engine, document, "--state", str(saved[engine]), "--resume", "last")
        assert said.error == refused(("gone", no_such("gone"))), engine


def test_a_missing_name_in_the_libraries_that_the_document_names(world: World) -> None:
    other = world.case.parent / "other"
    world.write(other / "mine.yml", says("mine"))
    library = {"library": {"sources": [{"type": "folder", "name": "other", "path": str(other)}]}}
    assert world.run(uses(ref="mine"), uses("v", ref="other:mine"), runtime=library).ok
    said = world.run(FIRST, uses(ref="utilities/critique"), runtime=library)
    why = no_such("utilities/critique", libraries=" (other)")
    assert said.error == refused(("utilities/critique", why)) and "prime" not in said.state
    library["library"]["sources"].append({"type": "github", "name": "own", "repo": "owner/own"})
    said = world.run(FIRST, uses(ref="own:thing"), runtime=library)
    assert "Preflight failed" in said.error and "`cof library refresh own`" in said.error
    assert "prime" not in said.state


def test_a_missing_name_that_a_profile_switches_off_is_not_looked_up(world: World) -> None:
    never = {"type": "github", "name": "never", "repo": "owner/never", "ref": "v2"}
    world.sources.append(never)
    profile = world.case / "off.yml"

    def run() -> list[Said]:
        document = world.write(world.case / "doc.yml", *steps)
        named = {"cof": str(profile.with_suffix("")), "electricity": str(profile)}
        return [world.one(engine, document, "--profile", named[engine]) for engine in ENGINES]

    group = {"type": "dynamic", "name": "group", "effects": [uses("in_it", ref="never:thing")]}
    branch = {"type": "if", "if": ALWAYS, "then": [uses("in_branch", ref="shelf:gone")]}
    steps = FIRST, uses(ref="shelf:nowhere"), group, branch
    off = {"u": {"enabled": False}, "group": {"enabled": False}, "in_branch": {"enabled": False}}
    profile.write_text(json.dumps({"effects": off}), encoding="utf-8")
    for said in run():
        assert said.ok, said.error
        assert said.state["prime"]["u"]["meta"]["disabled"] is True
    for path, name in (("u", "shelf:nowhere"), ("group", "never:thing"), ("in_branch", "shelf:gone")):
        others = {key: value for key, value in off.items() if key != path}
        profile.write_text(json.dumps({"effects": others}), encoding="utf-8")
        for said in run():
            assert said.error.startswith(f"Preflight failed: library_ref:{name}: "), said.error


def test_a_missing_name_that_a_run_from_a_later_step_reuses_is_not_looked_up(world: World) -> None:
    gone = world.write(world.shelf / "gone.yml", says("x"))
    document = world.write(world.case / "doc.yml", uses(ref="gone"), says("after", "last"))
    for engine in ENGINES:
        assert world.one(engine, document).ok
        saved = world.case / f"{engine}-saved.json"
        (world.case / f"{engine}.json").rename(saved)
        text = gone.read_text(encoding="utf-8")
        gone.unlink()
        said = world.one(engine, document, "--state", str(saved), "--from", "prime.last")
        assert said.ok, (engine, said.error)
        said = world.one(engine, document, "--state", str(saved), "--from", "prime.u")
        assert no_such("gone") in said.error and "Preflight failed" in said.error
        gone.write_text(text, encoding="utf-8")


def test_a_library_whose_folder_is_gone_has_nothing(world: World) -> None:
    world.write(world.shelf / "here.yml", says("x"))
    assert world.run(uses(ref="shelf:here")).ok
    world.shelf.rename(world.shelf.with_name("moved"))
    said = world.run(FIRST, uses(ref="shelf:here"))
    assert said.error == refused(("shelf:here", no_such("shelf:here"))) and "prime" not in said.state


def test_what_the_first_library_with_that_name_has_is_what_is_looked_at(world: World) -> None:
    world.write(world.shelf / "both.yml", says("x"))
    world.write(world.hub / "both.yml", uses(ref="gone"))
    assert world.run(uses(ref="both")).ok
    assert "library_ref:gone" in world.run(uses(ref="hub:both")).error


def test_a_repository_that_was_never_fetched(world: World) -> None:
    """Before anything runs, with the command that fetches it. electricity never
    fetches one itself."""
    world.sources.append({"type": "github", "name": "never", "repo": "owner/never", "ref": "v2"})
    world.write(world.shelf / "deep.yml", uses(ref="never:thing"))
    command = (
        "Library source 'never' (owner/never@v2) has not been fetched yet — run `cof library refresh "
        "never`. Run `cof library refresh never` before this orchestration runs."
    )
    for step in (uses(ref="never:thing"), uses(ref="thing"), uses(ref="shelf:deep")):
        said = world.run(says("before", "first"), step)
        assert command in said.error
        assert said.error.startswith("Preflight failed: library_ref:")
        assert "prime" not in said.state


@pytest.mark.parametrize(
    ("name", "quoted"),
    [
        ("my-hub_2.x", "my-hub_2.x"),
        ("my hub", "'my hub'"),
        ("x; echo $(id)", "'x; echo $(id)'"),
        ("it's", """'it'"'"'s'"""),
        ("fünf", "'fünf'"),
        ("a\nRun this: b", r"$'a\012Run this: b'"),
        ("it's\x1b[2K\\", r"$'it\'s\033[2K\\'"),
        ("a\u202eb", r"$'a\342\200\256b'"),
    ],
)
def test_the_command_that_fetches_a_repository_can_be_copied(
    world: World, name: str, quoted: str
) -> None:
    """A document names sources of its own, so the name can be anybody's text."""
    world.sources.append({"type": "github", "name": name, "repo": "owner/never"})
    said = world.run(uses(ref="thing"))
    assert said.error.count(f"`cof library refresh {quoted}`") == 2
    assert said.error.isprintable()
    if os.name == "posix":
        printed = subprocess.run(
            ["bash", "-c", f"printf %s {quoted}"], capture_output=True, check=True
        )
        assert printed.stdout.decode() == name


def test_what_is_wrong_with_the_libraries_in_the_settings(world: World) -> None:
    for sources, wrong in (
        ([], "runtime.library.sources must be a non-empty list of source objects."),
        ("shelf", "runtime.library.sources must be a non-empty list of source objects."),
        (["shelf"], "runtime.library.sources entries must be objects; got str."),
        ([{"name": "x"}], "runtime.library.sources[0] is missing required field 'type'."),
        ([{"type": "folder"}], "runtime.library.sources[0] (folder) requires a 'path'."),
        ([{"type": "Ftp"}], "Unknown library source type: 'ftp'. Supported types: curation, folder, github."),
        ([{"type": "github"}], "runtime.library.sources[0] (github) requires a 'repo' as 'owner/name'."),
        ([{"type": "github", "repo": "/a/b/c/"}], "'repo' must be 'owner/name'; got 'a/b/c'."),
    ):
        world.sources = sources  # type: ignore[assignment]
        document = world.write(world.case / "doc.yml", says("x"))
        for engine in ENGINES:
            said = world.one(engine, document)
            assert not said.ok and wrong in said.error, (engine, said.error)


def test_the_users_own_document_names_libraries_of_its_own(world: World) -> None:
    other = world.case.parent / "other"
    world.write(other / "mine.yml", SHELL)
    library = {"library": {"sources": [{"type": "folder", "name": "other", "path": str(other)}]}}
    refused = world.run(uses(ref="other:mine"), runtime=library)
    assert NOT_CONSENTED in refused.error and "prime" not in refused.state
    world.trust(other / "mine.yml")
    assert world.run(uses(ref="other:mine"), runtime=library).ok


def test_a_circle_through_a_library(world: World) -> None:
    world.write(world.shelf / "a.yml", uses(ref="hub:b"))
    world.write(world.hub / "b.yml", uses(ref="shelf:a"))
    said = world.run(uses(ref="shelf:a"))
    assert said.error == f"Cycle: {world.shelf}/a.yml → {world.hub}/b.yml → {world.shelf}/a.yml"


# ── consent ──


@pytest.mark.parametrize("where", ["shelf", "hub"])
def test_an_entry_needs_a_yes_that_either_engine_finds(world: World, where: str) -> None:
    """Until it, or anything that it uses, changes."""
    folder = world.shelf if where == "shelf" else world.hub
    entry = world.write(folder / "entry.yml", SHELL, uses("part", path="part.yml"), uses("more", ref="more"))
    parts = [world.write(folder / "part.yml", says("part")), world.write(world.shelf / "more.yml", says("more"))]
    steps = says("before", "first"), uses(ref=f"{where}:entry")
    refused = world.run(*steps)
    assert refused.error == (
        f"'{entry}' needs capabilities nobody has consented to: shell. Run `cof trust {entry}` to review "
        "and approve it, or pass `--allow-capabilities shell` for a scripted/CI run."
    )
    assert "prime" not in refused.state
    assert world.run(*steps, args=("--allow-capabilities", "shell")).ok
    world.trust(entry)
    assert world.run(*steps).ok
    for file in (entry, *parts):
        was = file.read_text(encoding="utf-8")
        file.write_text(was + "\n", encoding="utf-8")
        assert NOT_CONSENTED in world.run(*steps).error, file
        file.write_text(was, encoding="utf-8")
    assert world.run(*steps).ok


def test_a_bundled_entry_needs_one_too(world: World) -> None:
    """The yes is the same; how to give it isn't, as `cof trust` can't open a
    file that is inside electricity."""
    step = uses(ref="learn/service", on_error="fail")
    document = world.write(world.case / "doc.yml", step)
    cof, electricity = (world.one(engine, document) for engine in ENGINES)
    asked = "'<bundled>/learn/service.yml' needs capabilities nobody has consented to: network, shell. "
    assert cof.error.startswith(asked + "Run `cof trust ")
    assert electricity.error == asked + (
        "It comes with Circuitry: say yes to it once in a `cof run`, or pass "
        "`--allow-capabilities network,shell` for a scripted/CI run."
    )
    world.trust(_curation_dir() / "learn/service.yml")
    for engine in ENGINES:
        assert "nobody has consented" not in world.one(engine, document).error


def test_what_only_a_template_names_is_asked_about_at_its_turn(world: World) -> None:
    world.write(world.shelf / "entry.yml", SHELL)
    step = uses("k", inline="effects: [{type: use, name: u, ref: 'shelf:{{input.at}}'}]", allow_tools=["shell"])
    interface = {"inputs": {"at": {"type": "string", "default": "entry"}}}
    said = world.run(says("before", "first"), step, interface=interface)
    assert f"use 'u': child '{world.shelf}/entry.yml' {NOT_CONSENTED}" in said.error
    assert "first" in said.state["prime"]
    world.trust(world.shelf / "entry.yml")
    assert world.run(says("before", "first"), step, interface=interface).ok


def _library_document(world: World, *effects: dict[str, Any], **document: Any) -> Path:
    return world.write(world.hub / "doc.yml", *effects, **document)


def test_a_library_document_uses_only_what_was_approved_with_it(world: World) -> None:
    """A yes for an entry on its own isn't the document's to borrow, and what a
    template names is no part of what was seen."""
    own = world.write(world.shelf / "own.yml", SHELL)
    world.write(world.shelf / "plain.yml", says("plain"))
    world.trust(own)
    interface = {"inputs": {"at": {"type": "string", "default": "x"}}}
    inline = "effects: [{type: use, name: u, ref: '{{input.at}}'}]"
    names = uses("k", inline=inline)
    document = _library_document(world, SHELL, names, interface=interface)
    world.trust(document)
    for at in ("shelf:own", "shelf:plain"):
        said = world.both(document, "-e", f"at={at}")
        assert "isn't among the files that were approved with this document, as they were" in said.error
    # Circuitry's own are part of the program.
    world.replies = {"prime.k.u.critique": [{"text": "fine"}]}
    said = world.both(document, "-e", "at=learn/http")
    assert "learn/http.yml needs network, beyond this document's consented capabilities (shell)" in said.error
    # Given to the one run, anything holds for any document.
    assert world.both(document, "-e", "at=shelf:own", "--allow-capabilities", "shell").ok


def test_a_library_document_brings_its_entries_into_its_yes(world: World) -> None:
    entry = world.write(world.shelf / "entry.yml", SHELL, uses("deep", ref="shelf:deep"))
    deep = world.write(world.shelf / "deep.yml", says("deep"))
    document = _library_document(world, uses(ref="shelf:entry"))
    assert NOT_CONSENTED in world.both(document).error
    world.trust(entry)
    assert NOT_CONSENTED in world.both(document).error
    world.trust(document)
    assert world.both(document).ok
    deep.write_text(deep.read_text(encoding="utf-8") + "\n", encoding="utf-8")
    assert NOT_CONSENTED in world.both(document).error


def test_a_library_document_is_not_told_what_its_user_has(world: World) -> None:
    """Neither the names of their libraries, nor which file a link in one leads
    to, nor whether it leads anywhere."""
    private = world.case.parent / "private.yml"
    world.write(private, says("MY PRIVATE TEXT"))
    (world.shelf / "there.yml").symlink_to(private)
    (world.shelf / "gone.yml").symlink_to(world.case.parent / "gone.yml")
    world.sources.append({"type": "github", "name": "never", "repo": "owner/never"})
    interface = {"inputs": {"at": {"type": "string", "default": "x"}}}
    told = set()
    for field in ("ref", "orchestration"):
        inline = f"effects: [{{type: use, name: u, {field}: '{{{{input.at}}}}'}}]"
        names = uses("k", inline=inline)
        document = _library_document(world, names, interface=interface)
        for at in ("shelf:there", "shelf:gone", "shelf:nothing", "never:thing", "nobody:thing"):
            error = world.both(document, "-e", f"at={at}").error
            assert "MY PRIVATE" not in error
            for name in ("shelf, hub", "library refresh", str(private)):
                assert name not in error
            told.add(error.replace(at, "<at>"))
    assert len(told) == 2, told
    # Named by the document as it stands, a link out of the library is asked about.
    document = _library_document(world, uses(ref="shelf:there"))
    assert "nobody has consented to: fs-read." in world.both(document).error
    assert world.both(document, "--allow-capabilities", "fs-read").ok
    # The user's own document may use it.
    assert world.run(uses(ref="shelf:there")).ok


def test_an_entry_that_is_a_link_is_what_it_leads_to(world: World) -> None:
    for name in ("one", "two"):
        world.write(world.shelf / "real" / f"{name}.yml", {**SHELL, "name": name})
    link = world.shelf / "link.yml"
    link.symlink_to("real/one.yml")
    world.trust(link)
    assert world.run(uses(ref="shelf:link")).ok
    link.unlink()
    link.symlink_to("real/two.yml")
    assert NOT_CONSENTED in world.run(uses(ref="shelf:link")).error


def test_an_entry_is_limited_like_any_library_document(world: World) -> None:
    """It reads no file outside its folder, sets nothing of the host's, and says
    nothing of the user's settings."""
    (world.case.parent / "private.md").write_text("MY PRIVATE TEXT", encoding="utf-8")
    outside = {"file": "../private.md"}
    world.write(world.shelf / "reads.yml", {"type": "yield", "name": "y", "template": outside})
    assert "resolves outside the project" in world.run(uses(ref="shelf:reads")).error
    within = {"file": {"from": "input.at"}, "within": str(world.case.parent)}
    at = {"inputs": {"at": {"type": "string", "default": "private.md"}}}
    world.write(world.shelf / "reads.yml", {"type": "prompt", "name": "p", "template": within}, interface=at)
    world.replies = {}
    assert "a limited document's 'within' must stay inside it" in world.run(uses(ref="shelf:reads")).error
    world.write(world.shelf / "reads.yml", uses("up", path=str(world.case / "doc.yml")))
    assert "nobody has consented to: fs-read." in world.run(uses(ref="shelf:reads")).error


#: Ways through the folder that only electricity has, `/(circuitry)/curation`, and out of
#: it again. `<at>` is a whole path on the disk, which is where each of them leads.
THROUGH_THE_BUNDLED_LIBRARY = (
    "/(circuitry)/..<at>",
    "/(circuitry)/curation/../..<at>",
    "/(circuitry)/curation/learn/../../..<at>",
    "/(circuitry)/curation/learn/hello.yml/../../../..<at>",
    "/(circuitry)/curation/nowhere/../../..<at>",
    "/(circuitry)/../(circuitry)/..<at>",
    "/(circuitry)/curation/../curation/../../(circuitry)/curation/../..<at>",
    "/../(circuitry)/..<at>",
    "//(circuitry)//..//<at>",
    "/./(circuitry)/././../.<at>",
    "/(circuitry)/..<at>/.",
    "/(circuitry)/..<at>/",
)
SECRET = "THE USER'S OWN SECRET"


@pytest.fixture
def secret(world: World) -> World:
    """A file of the user's beside their library `shelf`, which has a link to the
    folder that it is in. Nothing that a document of that library starts does
    anything."""
    (world.case.parent / "secret.txt").write_text(SECRET, encoding="utf-8")
    world.write(world.case.parent / "secret.yml", says(SECRET))
    (world.shelf / "link").symlink_to(world.case.parent)
    nothing = shutil.which("false")
    world.plugins = {
        "agent": {"claude_code": {"binary": nothing}},
        "systemone": {"base_url": "http://127.0.0.1:9"},
    }
    return world


def _ways_to(world: World, name: str) -> list[str]:
    """Every way to the file *name* beside the library, straight and behind a link, and to
    one that isn't there."""
    places = [world.case.parent, world.shelf / "link", world.shelf / "nowhere/../.."]
    return [
        way.replace("<at>", f"{place}/{file}")
        for way in THROUGH_THE_BUNDLED_LIBRARY
        for place in places
        for file in (name, f"no-{name}")
    ]


def _told(world: World, document: Path, *args: str) -> tuple[Said, str]:
    """What electricity made of *document*, and the error of both engines. Nothing of the
    secret is in anything that they print or write."""
    cof, electricity = (world.one(engine, document, *args) for engine in ENGINES)
    # (`Said` has a name of its own for the bundled library, which this isn't in.)
    errors = [said.error.replace("<bundled>", "/(circuitry)/curation") for said in (cof, electricity)]
    assert SECRET not in cof.everything + electricity.everything
    assert electricity.ok == cof.ok
    assert errors[1] == errors[0]
    return electricity, errors[0]


def _answer(world: World, name: str, *args: str) -> str:
    """What the entry `reads` of `shelf` is told for every one of `_ways_to` the file
    *name*, given to it as `at`: one answer for them all, but for the path itself."""
    paths = _ways_to(world, name)
    steps = [
        uses(f"s{n}", ref="shelf:reads", inputs={"at": path}, on_error="continue")
        for n, path in enumerate(paths)
    ]
    world.replies = {f"prime.s{n}.p": [{"text": "read"}] for n in range(len(paths))}
    document = world.write(world.case / "doc.yml", *steps)
    cof, electricity = (world.one(engine, document, *args) for engine in ENGINES)
    told = set()
    for n, path in enumerate(paths):
        for said in (cof, electricity):
            error = said.state["prime"][f"s{n}"]["meta"]["error"]
            assert error is not None, (said is electricity, path)
            told.add(error.replace("<bundled>", "/(circuitry)/curation").replace(path, "<path>"))
    assert SECRET not in cof.everything + electricity.everything
    assert len(told) == 1, told
    return str(told.pop())


GIVEN = {"inputs": {"at": {"type": "string"}, "name": {"type": "string", "default": "secret.txt"}}}
#: What an entry may do in these: all but read files.
ALLOWED = ("--allow-capabilities", "network,shell,fs-write")


def _reads(world: World, *effects: dict[str, Any]) -> None:
    world.write(world.shelf / "reads.yml", *effects, interface=GIVEN)


@pytest.mark.parametrize("reader", ["template", "message", "agent", "systemone"])
def test_a_path_through_the_bundled_library_leads_where_it_leads(secret: World, reader: str) -> None:
    """For a library's document, that is out of its folder, whoever reads the file."""
    shelf = str(secret.shelf)
    file = {"file": {"from": "input.at"}, "within": shelf}
    questions = {"q": {"type": "noul", "instructions": "?"}}
    judged = {"model": "m", "state_file": {"from": "input.at"}, "within": shelf, "questions": questions}
    effects: dict[str, dict[str, Any]] = {
        "template": {"type": "prompt", "template": file},
        "message": {"type": "prompt", "messages": [{"role": "user", "content": file}]},
        "agent": {"type": "tool", "provider": "agent", "params": {"engine": "claude_code", "prompt": file}},
        "systemone": {"type": "tool", "provider": "systemone", "params": judged},
    }
    _reads(secret, {"name": "p", **effects[reader]})
    told = _answer(secret, "secret.txt", *ALLOWED)
    if reader == "systemone":
        assert "params.state_file '<path>' resolves outside params.within" in told
    else:
        assert f"file '<path>' resolves outside 'within' ({shelf})." in told


def test_a_folder_named_through_the_bundled_library_is_not_the_documents_own(secret: World) -> None:
    within = {"file": {"from": "input.name"}, "within": {"from": "input.at"}}
    _reads(secret, {"type": "prompt", "name": "p", "template": within})
    refused = "a limited document's 'within' must stay inside it."
    assert refused in _answer(secret, ".")
    document = secret.write(secret.case / "doc.yml", uses(ref="shelf:reads"))
    for way in _ways_to(secret, "")[::11]:
        _reads(secret, {"type": "prompt", "name": "p", "template": {**within, "within": way}})
        said, error = _told(secret, document)
        assert not said.ok and refused in error, way


def test_a_document_named_through_the_bundled_library_is_the_users(secret: World) -> None:
    """To use one takes `fs-read`, whether it is there or not."""
    _reads(secret, uses("k", inline="effects: [{type: use, name: y, path: '{{{input.at}}}'}]"))
    assert "'<path>', not in the document's own folder, needs fs-read" in _answer(secret, "secret.yml")
    document = secret.write(secret.case / "doc.yml", uses(ref="shelf:reads"))
    for way in _ways_to(secret, "secret.yml")[::11]:
        _reads(secret, uses("y", path=way))
        said, error = _told(secret, document)
        assert "nobody has consented to: fs-read." in error and "prime" not in said.state, way


@pytest.mark.parametrize(
    "provider,params,refused",
    [
        ("shell", {"command": "ls", "allowed_commands": ["ls"], "cwd": "<at>"}, "consented to: shell."),
        ("fs", {"mode": "read", "path": "<at>"}, "consented to: fs-write."),
        ("http", {"url": "http://127.0.0.1:9/", "save_to": "<at>"}, "params.save_to: only a document run by path may"),
    ],
)
def test_a_tool_with_a_path_through_the_bundled_library_needs_the_same_yes(
    secret: World, provider: str, params: dict[str, Any], refused: str
) -> None:
    document = secret.write(secret.case / "doc.yml", uses(ref="shelf:reads"))
    args = ALLOWED if provider == "http" else ()
    for way in _ways_to(secret, "secret.txt")[:2]:
        given = {key: way if value == "<at>" else value for key, value in params.items()}
        _reads(secret, {"type": "tool", "name": "t", "provider": provider, "params": given})
        said, error = _told(secret, document, *args)
        assert not said.ok and refused in error, error


def test_a_resumed_run_keeps_what_it_used(world: World) -> None:
    world.write(world.shelf / "first.yml", says("one"))
    second = world.write(world.shelf / "second.yml", {"type": "tool", "name": "t", "provider": "json", "params": {"mode": "no"}})
    document = world.write(world.case / "doc.yml", uses("a", ref="first"), uses("b", ref="second"))
    states = []
    for engine in ENGINES:
        assert not world.one(engine, document).ok
        world.write(second, says("two"))
        saved = world.case / "saved.json"
        saved.write_text((world.case / f"{engine}.json").read_text(encoding="utf-8"), encoding="utf-8")
        said = world.one(engine, document, "--state", str(saved), "--resume", "state")
        assert said.ok, said.error
        states.append(_untimed(said.state["runtime"]["library_refs"]))
        world.write(second, {"type": "tool", "name": "t", "provider": "json", "params": {"mode": "no"}})
    assert states[0] == states[1]
    assert [pin["ref"] for pin in states[0]] == ["first", "second"]


def _fetched_again(world: World, commit: str) -> None:
    """What `cof library refresh hub` leaves when the repository is at *commit* now."""
    cache = world.hub.parent
    shutil.copytree(world.hub, cache / commit)
    (cache / "index.json").write_text(json.dumps({"sha": commit}), encoding="utf-8")


@pytest.mark.parametrize("moves", [False, True], ids=["same-commit", "another-commit"])
def test_a_resumed_run_goes_on_with_the_list_of_nested_documents(world: World, moves: bool) -> None:
    fails = {"type": "tool", "name": "t", "provider": "json", "params": {"mode": "no"}}
    for name in ("before", "twice"):
        world.write(world.hub / f"{name}.yml", says(name))
        world.write(world.case / f"uses_{name}.yml", uses(ref=f"hub:{name}"))
    switch = world.write(world.case / "switch.yml", fails)
    document = world.write(
        world.case / "doc.yml",
        uses("done", path="uses_before.yml"),
        uses("first", path="uses_twice.yml"),
        uses("fails", path="switch.yml"),
        uses("second", path="uses_twice.yml"),
        uses("third", path="uses_twice.yml"),
    )
    saved = []
    for engine in ENGINES:
        said = world.one(engine, document)
        assert [pin["ref"] for pin in said.state["runtime"]["library_refs"]] == ["hub:before", "hub:twice"]
        assert "_library_pins" not in said.state["runtime"]["effective_settings"]["runtime"]
        saved.append(world.case / f"saved-{engine}.json")
        saved[-1].write_text((world.case / f"{engine}.json").read_text(encoding="utf-8"), encoding="utf-8")
    world.write(switch, says("mended"))
    commit = "abc"
    if moves:
        commit = "def4567890"
        _fetched_again(world, commit)
    lists = []
    for engine, state in zip(ENGINES, saved, strict=True):
        said = world.one(engine, document, "--state", str(state), "--resume", "state")
        assert said.ok, said.error
        lists.append(_untimed(said.state["runtime"]["library_refs"]))
        # Once, though two steps use it now, and not about the one that is done.
        warned = "use 'hub:twice': it is at commit def4567 now; the run that is being resumed used abc."
        told = [line for line in said.stderr.splitlines() if "it is at commit" in line]
        assert told == [f"Warning: {warned}"] * moves
    assert lists[0] == lists[1]
    used = [("hub:before", "abc"), ("hub:twice", "abc")]
    assert [(pin["ref"], pin["sha"]) for pin in lists[0]] == used + [("hub:twice", commit)] * moves
