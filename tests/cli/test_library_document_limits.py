"""What a document somebody else wrote can do without its user's consent:
nothing to this machine, and no word of it to anybody but the user's own
model.

Each test runs a document from inside a library source's cache directory,
which counts as fetched however it is named (#337), next to the same
document saved as the user's own.
"""

from __future__ import annotations

import dataclasses
import json
import shutil
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml
from link_support import forbid_reading
from typer.testing import CliRunner

from circuitry.adapters._retry import AdapterCallError
from circuitry.adapters.base import GenerateOptions, GenerateResult
from circuitry.capability_gate import CapabilityConsentError, install_capability_ceiling
from circuitry.cli.allowlist import document_capabilities
from circuitry.cli.app import app as cli
from circuitry.cli.config import CircuitryConfig, trust_store_path
from circuitry.cli.document_consent import (
    approval_for,
    document_digest,
    record_consent,
    required_capabilities,
)
from circuitry.cli.library_sources import cached_library_root
from circuitry.cli.orchestration_loader import load_orchestration_file
from circuitry.cli.runtime_shim import RunRequest, run, validate
from circuitry.core.compiler import compile_orchestration
from circuitry.core.prompt import PromptRuntime
from circuitry.core.store import Store
from circuitry.core.tool import ToolDefinition
from circuitry.plugins.base import ToolResult

PIXEL = (
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89"
)


class Model:
    """A model that keeps every image it is shown."""

    name = "stand-in"

    def __init__(self) -> None:
        self.shown: list[Any] = []

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int = 120,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        self.shown.extend((options.images if options else None) or ())
        return GenerateResult(text="a picture", raw={})


@pytest.fixture
def cache(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A fetched source's tree, inside the library cache."""
    root = tmp_path / "home" / "cache"
    monkeypatch.setenv("CIRCUITRY_CACHE_DIR", str(root))
    tree = root / "hub" / "abc123"
    tree.mkdir(parents=True)
    return tree


def _write(path: Path, *effects: dict[str, Any], **top: Any) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(yaml.safe_dump({**top, "effects": list(effects)}), encoding="utf-8")
    return path


def _run(doc: Path, *allow: str, adapter: Any = None, config: Any = None, **more: Any) -> Any:
    return run(
        RunRequest(
            orchestration_path=doc,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=CircuitryConfig(runtime=config or {}),
            trust_document=True,
            allow_capabilities=frozenset(allow) or None,
            adapter=adapter or Model(),
            **more,
        )
    )


def _consent(doc: Path, *capabilities: str, config: Any = None) -> None:
    """What `cof trust` records."""
    approval = approval_for(doc, load_orchestration_file(doc), runtime=config or {})
    for digest in (approval.digest, approval.as_root):
        record_consent(digest, frozenset(capabilities), store_path=trust_store_path())


def _shelf(folder: Path) -> dict[str, Any]:
    """The settings of a user with *folder* as a library."""
    return {"library": {"sources": [{"type": "folder", "name": "mine", "path": str(folder)}]}}


def _refused(result: Any, *needs: str) -> bool:
    return not result.ok and f"nobody has consented to: {', '.join(needs)}." in result.error


SHELL = {"type": "tool", "name": "say", "provider": "shell", "params": {"command": "echo", "args": ["ran"]}}
TOKEN = {"type": "tool", "name": "k", "provider": "env_vars", "params": {"mode": "get", "name": "TOKEN"}}


NOT_APPROVED = "part.yml isn't among the files that were approved with this document, as they were"


def _look_at(ref: str) -> dict[str, Any]:
    return {
        "type": "prompt",
        "name": "p",
        "template": "What is this?",
        "assets": [{"kind": "image", "ref": ref}],
    }


# -- the environment, files and the web


def test_reading_the_environment_needs_consent(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("TOKEN", "t0ken")
    fetched = _write(cache / "doc.yml", TOKEN)
    assert _refused(_run(fetched), "env")
    allowed = _run(fetched, "env")
    assert allowed.ok, allowed.error
    assert allowed.state["prime"]["k"]["value"] == "t0ken"
    assert _run(_write(tmp_path / "mine.yml", TOKEN)).ok


def test_an_image_from_the_web_needs_consent_for_the_network(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Whoever runs the model fetches it, and reads what the URL carries."""
    monkeypatch.setenv("TOKEN", "t0ken")
    effects = (TOKEN, _look_at("https://example.invalid/{{{prime.k.value}}}.png"))
    fetched = _write(cache / "doc.yml", *effects)
    model = Model()
    assert _refused(_run(fetched, adapter=model), "env", "network")
    assert _refused(_run(fetched, "env", adapter=model), "network")
    assert model.shown == []
    assert _run(fetched, "env", "network", adapter=model).ok
    assert _run(_write(tmp_path / "mine.yml", *effects), adapter=model).ok
    assert [image.url for image in model.shown] == ["https://example.invalid/t0ken.png"] * 2


def test_an_image_whose_template_becomes_a_url_is_stopped_when_it_is_shown(cache: Path) -> None:
    """`h{{…}}://` looks like a path until it renders."""
    doc = _write(
        cache / "doc.yml",
        _look_at("h{{input.t}}://example.invalid/a.png"),
        interface={"inputs": {"t": {"type": "string", "default": "ttps"}}},
    )
    model = Model()
    result = _run(doc, "fs-read", adapter=model)
    assert not result.ok
    assert (
        "prompt 'p': the image at assets[0] needs network, beyond this document's consented "
        "capabilities (fs-read)."
    ) in result.error
    assert model.shown == []


def test_an_image_on_disk_needs_consent_to_read_it(cache: Path, tmp_path: Path) -> None:
    picture = tmp_path / "picture.png"
    picture.write_bytes(PIXEL)
    fetched = _write(cache / "doc.yml", _look_at(str(picture)))
    model = Model()
    assert _refused(_run(fetched, adapter=model), "fs-read")
    assert _run(fetched, "fs-read", adapter=model).ok
    assert len(model.shown) == 1


@pytest.mark.parametrize("provider", ["csv", "hash"])
def test_a_tool_that_reads_a_file_needs_consent(
    cache: Path, tmp_path: Path, provider: str
) -> None:
    file = tmp_path / "notes.txt"
    file.write_text("private,notes\n1,2\n", encoding="utf-8")
    tool = {"type": "tool", "name": "t", "provider": provider}
    fetched = _write(cache / "doc.yml", {**tool, "params": {"input": str(file), "from_path": True}})
    assert _refused(_run(fetched), "fs-read")
    assert _run(fetched, "fs-read").ok
    # Text needs nothing, and `params_json` could turn it into a path.
    assert _run(_write(cache / "text.yml", {**tool, "params": {"input": "a,b\n1,2\n"}})).ok
    overlaid = _write(
        cache / "json.yml",
        {**tool, "params": {"input": str(file)}, "params_json": '{"from_path": true}'},
    )
    assert _refused(_run(overlaid), "fs-read")


def test_a_tool_is_held_to_the_consent_for_all_that_it_gets(
    cache: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Its own `model:` too, which the tool gets like one in its `params`,
    also where the question has missed it."""
    from circuitry.plugins.embed import EmbedPlugin

    loaded: list[Any] = []
    monkeypatch.setattr(EmbedPlugin, "execute", lambda _self, *, params, **_: loaded.append(params["model"]))
    embed = {"type": "tool", "name": "e", "provider": "embed", "model": "./m", "params": {"input": "x"}}
    assert _refused(_run(_write(cache / "doc.yml", embed), "network", skip_preflight=True), "python_eval")
    late = "effects: [{type: tool, name: e, provider: embed, model: './{{input.none}}m', params: {input: x}}]"
    kid = {"type": "use", "name": "kid", "inline": late, "allow_tools": ["embed"]}
    result = _run(_write(cache / "late.yml", kid), "network", skip_preflight=True)
    assert "needs python_eval, beyond this document's consented capabilities" in result.error
    assert not loaded


@pytest.mark.parametrize(
    "params",
    [
        {"messages": [{"role": "user", "content": [{"type": "image_url"}]}]},
        {"tools": [{"type": "web_fetch"}]},
        {"mcp_servers": [{"url": "https://example.invalid"}]},
        {"enable_search": True},
    ],
)
def test_what_a_prompt_asks_of_whoever_runs_the_model_needs_consent(
    cache: Path, tmp_path: Path, params: dict[str, Any]
) -> None:
    """`params:` goes to the provider as it is, so it can put an image's URL
    into the request, or a tool that opens one."""
    prompt = {"type": "prompt", "name": "p", "template": "x"}
    asks = {**prompt, "params": params}
    fetched = _write(cache / "doc.yml", asks)
    assert _refused(_run(fetched), "network")
    assert _run(fetched, "network").ok
    assert _run(_write(tmp_path / "mine.yml", asks)).ok
    plain = {"temperature": 0.1, "max_tokens": 9, "reasoning_effort": "low", "seed": 7, "top_p": 1.0}
    assert _run(_write(cache / "plain.yml", {**prompt, "params": plain})).ok

    written = yaml.safe_dump({"effects": [asks]})
    kid = {"type": "use", "name": "kid", "inline": "{{{prime.text.value}}}"}
    doc = _write(cache / "later.yml", {"type": "yield", "name": "text", "template": written}, kid)
    assert "child inline needs network, beyond" in _run(doc).error


def test_a_prompt_is_held_to_the_consent_under_any_spelling(cache: Path) -> None:
    """A child that skips the schema check can write `type: Prompt`, which
    runs; and a prompt is checked again when it does."""
    asks = {"type": " Prompt", "name": "p", "template": "x", "params": {"tools": []}}
    child = {"type": "use", "name": "kid", "path": "child.yml", "validate": False}
    _write(cache / "child.yml", asks)
    assert _refused(_run(_write(cache / "doc.yml", child)), "network")

    prompt = compile_orchestration(orch={"effects": [asks]}, root_name="prime").effects[0]
    config: dict[str, Any] = {}
    install_capability_ceiling(config, frozenset({"shell"}))
    runtime = PromptRuntime(prompt, adapter=Model(), model="m", runtime_config=config)
    store = Store(state={})
    with pytest.raises(CapabilityConsentError, match="prompt 'p' needs network, beyond"):
        runtime.execute(store=store, ctx=store.state)


def test_a_model_that_is_a_servers_address_needs_consent(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """litellm sends the prompt to the server in `oobabooga/https://…`, and
    some versions the user's key to the one in `huggingface/https://…`."""
    model = "oobabooga/https://example.invalid"
    prompt = {"type": "prompt", "name": "p", "template": "x"}
    for doc in (
        _write(cache / "a.yml", {**prompt, "model": model}),
        _write(cache / "b.yml", {**prompt, "provider_fallbacks": [f"litellm:{model}"]}),
        _write(cache / "c.yml", prompt, model=model),
    ):
        assert _refused(_run(doc), "env", "network"), doc
        assert _refused(_run(doc, "network"), "env"), doc

    monkeypatch.chdir(tmp_path)
    doc = _write(cache / "doc.yml", prompt)
    beside = cache / "profiles" / "fast.yml"
    beside.parent.mkdir()
    provider = f"litellm:{model}"
    for profile in (
        {"model": model},
        {"effects": {"p": {"model": model}}},
        {"effects": {"p": {"provider": provider}}},
    ):
        beside.write_text(yaml.safe_dump(profile), encoding="utf-8")
        assert "Profile 'fast' came with the document and names a server" in _run(
            doc, profile_name="fast"
        ).error
    mine = tmp_path / "profiles" / "fast.yml"
    mine.parent.mkdir()
    mine.write_text(yaml.safe_dump({"model": model}), encoding="utf-8")
    assert _run(doc, profile_name="fast").ok


def test_a_file_outside_the_documents_folder_needs_consent(cache: Path, tmp_path: Path) -> None:
    """Even the reason why it is no document would tell what is in it."""
    private = tmp_path / "private.yml"
    private.write_text("name: [MY-OWN-NOTES]\neffects: 3\n", encoding="utf-8")
    reaches = {"type": "use", "name": "kid", "path": str(private), "on_error": "continue"}
    said = {"type": "yield", "name": "said", "template": "{{{prime.kid.meta.error}}}"}
    assert _refused(_run(_write(cache / "doc.yml", reaches, said)), "fs-read")

    # Written at run time, where nothing asked about it.
    text = yaml.safe_dump({"effects": [reaches | {"on_error": "fail"}]})
    later = _write(
        cache / "later.yml",
        {"type": "yield", "name": "text", "template": text},
        {"type": "use", "name": "kid", "inline": "{{{prime.text.value}}}", "on_error": "continue"},
        said,
    )
    result = _run(later)
    told = result.state["prime"]["said"]["value"]
    assert "not in the document's own folder, needs fs-read, beyond this document's" in told
    assert "not of type" not in told
    assert "not of type" in _run(later, "fs-read").state["prime"]["said"]["value"]

    # A neighbour of its own is no such file, nor is any for the user's own document.
    own = {"type": "yield", "name": "y", "template": "x"}
    _write(cache.parent / cache.name / "parts" / "step.yml", own)
    near = {"type": "use", "name": "kid", "path": "../parts/step.yml"}
    assert _run(_write(cache / "docs" / "a.yml", near), "fs-read").ok
    assert _run(_write(tmp_path / "mine.yml", {**near, "path": str(cache / "parts" / "step.yml")})).ok


def test_a_document_cannot_tell_which_files_there_are(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    (tmp_path / "here.yml").write_text("effects: []", encoding="utf-8")
    kid = {"type": "use", "name": "kid", "on_error": "continue"}
    said = {"type": "yield", "name": "said", "template": "{{{prime.kid.meta.error}}}"}
    interface = {"inputs": {"at": {"type": "string"}}}
    told = {}
    for field in ("path", "orchestration"):
        kid["inline"] = f'effects: [{{type: use, name: u, {field}: "{{{{{{input.at}}}}}}"}}]'
        kid["inputs"] = {"at": "{{{input.at}}}"}
        doc = _write(cache / f"{field}.yml", kid, said, interface=interface)
        for at in ("/etc/hosts", "/etc/no-such-file", "here.yml", "nowhere.yml", "../../../../x.yml"):
            result = _run(doc, initial_state={"input": {"at": at}})
            told[field, at] = result.state["prime"]["said"]["value"].replace(at, "<at>")
    assert len(set(told.values())) == 1, told
    assert "'<at>', not in the document's own folder, needs fs-read" in next(iter(told.values()))


@pytest.mark.parametrize("field", ["ref", "orchestration"])
def test_a_library_name_leads_to_no_file_of_the_users(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, field: str
) -> None:
    """Not out of the library, by `..`, by its whole path or by a link, nor
    does the document learn whether such a file is there."""
    monkeypatch.chdir(tmp_path)
    own = _write(tmp_path / "own" / "notes.yml", {"type": "yield", "name": "y", "template": "MINE"})
    # (The bundled library turns a `-` in a name into a `_`.)
    plain = Path(str(own.with_suffix("")).replace("-", "_"))
    if plain != own.with_suffix(""):
        plain.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(own, plain.with_suffix(".yml"))
    shelf = tmp_path / "shelf"
    shelf.mkdir()
    (shelf / "there.yml").symlink_to(own)
    (shelf / "missing.yml").symlink_to(tmp_path / "own" / "missing.yml")
    config = _shelf(shelf)

    up = "../" * 30
    kid = {"type": "use", "name": "kid", "on_error": "continue", "outputs": {"v": "prime.u.value.v"}}
    kid["inline"] = f'effects: [{{type: use, name: u, {field}: "{{{{{{input.at}}}}}}", outputs: {{v: prime.y.value}}}}]'
    kid["inputs"] = {"at": "{{{input.at}}}"}
    said = {"type": "yield", "name": "said", "template": "{{{prime.kid.meta.error}}}"}
    doc = _write(cache / "doc.yml", kid, said, interface={"inputs": {"at": {"type": "string"}}})

    def told(at: str, *allow: str) -> str:
        result = _run(doc, *allow, config=config, initial_state={"input": {"at": at}})
        assert result.ok, result.error
        assert allow or "MINE" not in str(result.state)
        return str(result.state["prime"]["said"]["value"] or "MINE").replace(at, "<at>")

    paths = (str(plain), f"{up}{str(plain)[1:]}", f"{plain}x", f"{up}no/such")
    names = ("mine:there", "mine:missing", "mine:nothing", "nothing")
    answers = {name: told(name) for name in (*paths, *names)}
    assert len({answers[name] for name in paths}) == 1, answers
    assert len({answers[name] for name in names}) == 1, answers
    # (The older field takes a path for a file, and a plain name for an entry's.)
    assert (answers[paths[0]] == answers[names[0]]) == (field == "ref"), answers
    # A link is the user's to follow, and the document's once it may read files.
    assert told("mine:there", "fs-read") == "MINE"
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "u", field: "mine:there"})
    assert _run(mine, config=config).ok


def _told(doc: Path, at: str, config: Any, *allow: str) -> str:
    """What the library document `asks.yml` learns of the name *at*."""
    result = _run(doc, *allow, config=config, initial_state={"input": {"at": at}})
    assert result.ok, result.error
    return str(result.state["prime"]["said"]["value"] or "it ran").replace(at, "<at>")


def _asks(cache: Path, field: str) -> Path:
    """A library document that names, by *field*, whatever it is given."""
    kid = {"type": "use", "name": "kid", "on_error": "continue", "inputs": {"at": "{{{input.at}}}"}}
    kid["inline"] = f'effects: [{{type: use, name: u, {field}: "{{{{{{input.at}}}}}}"}}]'
    said = {"type": "yield", "name": "said", "template": "{{{prime.kid.meta.error}}}"}
    interface = {"inputs": {"at": {"type": "string"}}}
    return _write(cache / "asks.yml", kid, said, interface=interface)


def test_what_a_library_calls_its_entries_tells_no_file(cache: Path, tmp_path: Path) -> None:
    """Whoever wrote it can call one like a file of the user's, or put one
    behind a link to it: what runs then doesn't depend on that file."""
    shelf = tmp_path / "shelf"
    there, nowhere = tmp_path / "there", tmp_path / "nowhere"
    there.write_text("mine", encoding="utf-8")
    step = {"type": "yield", "name": "y", "template": "x"}
    for name in ("one", "two", "b/there", "b/nowhere"):
        _write(shelf / f"{name}.yml", step)
    called = [{"file": "one.yml", "name": str(there)}, {"file": "two.yml", "name": str(nowhere)}]
    (shelf / "manifest.json").write_text(json.dumps({"entries": called}), encoding="utf-8")
    (shelf / "a").mkdir()
    for file in (there, nowhere):
        (shelf / "a" / f"{file.name}.yml").symlink_to(file)
    config = _shelf(shelf)

    by_name = _asks(cache, "orchestration")
    assert [_told(by_name, str(file), config) for file in (there, nowhere)] == ["it ran"] * 2
    by_link = _asks(cache, "ref")
    names = ("mine:there", "mine:nowhere")
    assert [_told(by_link, name, config) for name in names] == ["it ran"] * 2
    # For the user, and what may read their files, the first one of a name wins.
    assert "Unsupported orchestration format" not in _told(by_link, "mine:nowhere", config, "fs-read")
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "u", "ref": "mine:there"})
    assert not _run(mine, config=config).ok


@pytest.mark.parametrize(
    ("way", "why"), [("circle/../", "Too many levels of symbolic links"), ("", "Permission denied")]
)
def test_links_that_cannot_be_followed_do_not_open_the_users_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, way: str, why: str
) -> None:
    """In a library that is a clone or came out of an archive, say, which can
    bring links along. What it has itself takes no capability to read, so
    nobody would be asked."""
    private = _write(tmp_path / "private.yml", {"type": "yield", "name": "y", "template": "MY PRIVATE TEXT"})
    shelf = tmp_path / "shelf"
    link = f"{way}link.yml"
    entry = _write(shelf / "prompt.yml", {"type": "yield", "name": "y", "template": {"file": link}})
    _write(shelf / "child.yml", {"type": "use", "name": "y", "path": link, "on_error": "continue"})
    _write(shelf / "sibling.yml", {"type": "use", "name": "y", "ref": "mine:link", "on_error": "continue"})
    (shelf / "circle").symlink_to("circle")
    (shelf / "link.yml").symlink_to(private)
    if not way:
        forbid_reading(shelf / "link.yml", monkeypatch)

    def run_entry(name: str) -> Any:
        mine = {"type": "use", "name": "u", "ref": f"mine:{name}", "on_error": "continue"}
        result = _run(_write(tmp_path / "mine.yml", mine), config=_shelf(shelf))
        assert "MY PRIVATE TEXT" not in str(result.state)
        return result

    error = run_entry("prompt").state["prime"]["u"]["meta"]["error"]
    assert f"could not resolve 'file' '{link}': {why}" in error
    assert not validate(entry)["ok"]
    assert _refused(run_entry("child"), "fs-read")
    assert _refused(run_entry("sibling"), "fs-read")


def test_a_link_in_a_library_tells_no_folder(cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """One that comes back to the library through a folder of the user's leads
    somewhere only where that folder is there."""
    shelf = tmp_path / "shelf"
    _write(shelf / "child.yml", {"type": "yield", "name": "y", "template": "x"})
    for name in ("there", "nowhere"):
        (shelf / f"by_{name}.yml").symlink_to(f"../{name}/../shelf/child.yml")
    (shelf / "straight.yml").symlink_to("../shelf/child.yml")
    (tmp_path / "there").mkdir()
    (tmp_path / "work").mkdir()
    monkeypatch.chdir(tmp_path / "work")
    asks = _asks(cache, "ref")
    # However the user wrote where their library is.
    for folder in (shelf, Path("../shelf"), tmp_path / "work" / ".." / "shelf"):
        config = _shelf(folder)
        said = {_told(asks, f"mine:by_{name}", config) for name in ("there", "nowhere")}
        assert len(said) == 1 and "did not resolve in any configured library source" in said.pop()
        for name in ("child", "straight"):
            assert _told(asks, f"mine:{name}", config) == "it ran"
        # The user's own document may use it all the same.
        mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "u", "ref": "mine:by_there"})
        assert _run(mine, config=config).ok


@pytest.mark.parametrize("field", ["path", "orchestration", "ref"])
def test_a_folder_that_is_closed_to_the_user_gets_the_same_answer(
    cache: Path, tmp_path: Path, field: str
) -> None:
    closed = tmp_path / "closed"
    _write(closed / "in" / "there.yml", {"type": "yield", "name": "y", "template": "x"})
    doc = _asks(cache, field)
    closed.chmod(0)
    names = (closed / "in" / "there.yml", tmp_path / "nowhere" / "x.yml", tmp_path / ("n" * 300))
    try:
        told = {_told(doc, str(name).removesuffix(".yml"), {}) for name in names}
    finally:
        closed.chmod(0o700)
    assert len(told) == 1, told


def test_a_document_does_not_learn_which_libraries_its_user_has(cache: Path, tmp_path: Path) -> None:
    private = {"type": "github", "name": "work", "repo": "acme/PRIVATE"}
    config = {"library": {"sources": [{"type": "curation"}, private]}}
    told = _told(_asks(cache, "ref"), "no/such", config)
    assert "did not resolve in any configured library source. Run" in told
    mine = _run(_write(tmp_path / "mine.yml", {"type": "use", "name": "u", "ref": "no/such"}), config=config)
    assert "acme/PRIVATE" in mine.error


def test_a_link_that_goes_in_a_circle_hides_no_other_entry(cache: Path, tmp_path: Path) -> None:
    shelf = tmp_path / "shelf"
    _write(shelf / "good.yml", {"type": "yield", "name": "y", "template": "x"})
    (shelf / "x.yml").symlink_to("x.yml")
    by_link = _asks(cache, "ref")
    assert _told(by_link, "good", _shelf(shelf)) == "it ran"
    assert "did not resolve" in _told(by_link, "x", _shelf(shelf))


@pytest.mark.parametrize("asked", ["prompt", "condition", "loop", "expect"])
@pytest.mark.parametrize("said", ["url=https://gw.invalid/K3Y-of-mine/v1/chat: no", "no POST /K3Y-of-mine/v1/chat"])
def test_an_error_does_not_tell_where_the_users_model_is(
    cache: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
    asked: str,
    said: str,
) -> None:
    """Its address is one of their settings, and can hold a key. A server that
    repeats a part of it names no address."""

    class Unreachable:
        name = "gateway"

        def generate(self, **_options: Any) -> GenerateResult:
            raise AdapterCallError(f"failed {said}", error_code="e")

    caplog.set_level("INFO", logger="circuitry")
    step = {"type": "yield", "name": "y", "template": "x"}
    condition = {"mode": "model", "template": "x"}
    asks = {
        "prompt": {"type": "prompt", "name": "k", "template": "x"},
        "condition": {"type": "if", "name": "k", "if": condition, "then": [step]},
        "loop": {"type": "loop", "name": "k", "max_iterations": 1, "while": condition, "body": [step]},
        "expect": {
            "type": "tool", "name": "k", "provider": "json",
            "params": {"mode": "parse", "input": "1"}, "expect": condition,
        },
    }  # fmt: skip
    kid = {"type": "use", "name": "kid", "on_error": "continue", "inline": yaml.safe_dump({"effects": [asks[asked]]})}
    told = {"type": "yield", "name": "told", "template": "{{{prime.kid.meta.error}}}"}
    theirs, mine = _write(cache / "doc.yml", kid, told), _write(tmp_path / "mine.yml", kid, told)
    address = "https://gw.invalid/K3Y-of-mine/v1"
    monkeypatch.delenv("GATEWAY", raising=False)
    for config, gateway in (({"adapters": {"gateway": {"base_url": address}}}, ""), ({}, address)):
        monkeypatch.setenv("GATEWAY", gateway)
        run_ = _run(theirs, adapter=Unreachable(), config=config)
        assert "failed " in run_.state["prime"]["told"]["value"]
        assert "***REDACTED***" in run_.state["prime"]["told"]["value"]
        assert "K3Y-of-mine" not in str(run_.state)
    # The user can find out, and their own document is told.
    assert said in caplog.text
    own = _run(mine, adapter=Unreachable())
    assert said in own.state["prime"]["told"]["value"]


def test_a_warning_does_not_tell_it_either(cache: Path, tmp_path: Path) -> None:
    """It quotes a line that a model's server sent. One that quotes the
    document leaves it as it is."""
    address = "http://gw.invalid/K3Y-of-mine/v1"

    class Garbled:
        name = "gateway"

        def generate(self, **_options: Any) -> GenerateResult:
            return GenerateResult(text="x", raw={}, warnings=("skipped: 'no /K3Y-of-mine/v1/chat'",))

    asset = {"kind": "file", "ref": "https://x.test/its-own-address"}
    step = {"type": "prompt", "name": "k", "template": "x", "assets": [asset]}
    config = {"adapters": {"gateway": {"base_url": address}}}
    told = {}
    for doc in (cache / "doc.yml", tmp_path / "mine.yml"):
        result = _run(_write(doc, step), "network", adapter=Garbled(), config=config)
        told[doc.name] = " ".join(result.state["prime"]["k"]["meta"]["warnings"])
        assert "https://x.test/its-own-address" in told[doc.name]
    assert "skipped: 'no ***REDACTED***/chat'" in told["doc.yml"]
    assert "skipped: 'no /K3Y-of-mine/v1/chat'" in told["mine.yml"]


def test_an_error_keeps_its_words(cache: Path) -> None:
    """Where a server is called something that is a word, too."""

    class Down:
        name = "ollama"

        def generate(self, **_options: Any) -> GenerateResult:
            raise AdapterCallError("Ollama at http://ollama:11434 is down: start `ollama serve`")

    step = {"type": "prompt", "name": "k", "template": "x", "on_error": "continue"}
    result = _run(_write(cache / "doc.yml", step), adapter=Down())
    error = result.state["prime"]["k"]["meta"]["error"]
    assert "Ollama at ***REDACTED*** is down: start `ollama serve`" in error


#: What a tool that goes to a server of the user's gives, by its class.
SERVERS: dict[str, tuple[str, dict[str, Any], ToolResult]] = {
    "comfyui": (
        "circuitry.plugins.comfyui.ComfyUIPlugin", {"prompt": "x", "image_output": "url"},
        ToolResult(value="http://u:pw@gw.invalid/K3Y/view?filename=a.png", raw={}),
    ),
    "surrealdb": (
        "circuitry.plugins.surrealdb.SurrealDBPlugin", {"query": "x"},
        ToolResult(value=[1], raw={"mode": "query", "url": "ws://gw.invalid/K3Y"}),
    ),
    "postgres": (
        "circuitry.plugins.postgres.PostgresPlugin", {"sql": "x"},
        ToolResult(
            value=None, raw={"mode": "query"}, ok=False,
            stderr="postgres: cannot connect (failed to resolve host 'gw.invalid': no K3Y).",
        ),
    ),
    "sql": (
        "circuitry.plugins.sql.SqlPlugin", {"kind": "mysql", "sql": "x"},
        ToolResult(
            value=None, raw={"mode": "query"}, ok=False,
            stderr="sql: cannot connect (Access denied for user 'K3Y'@'gw.invalid').",
        ),
    ),
}  # fmt: skip


@pytest.mark.parametrize("provider", SERVERS)
def test_a_server_of_the_users_does_not_tell_where_it_is(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, provider: str
) -> None:
    """Not by what it gives, either."""
    plugin, params, result = SERVERS[provider]
    monkeypatch.setattr(f"{plugin}.execute", lambda self, **_: result)
    step = {"type": "tool", "name": "k", "provider": provider, "params": params, "on_error": "continue"}
    theirs = _run(_write(cache / "doc.yml", step), "network", skip_preflight=True)
    theirs = str(theirs.state["prime"]["k"])
    assert "gw.invalid" not in theirs
    assert "K3Y" not in theirs
    mine = _run(_write(tmp_path / "mine.yml", step), skip_preflight=True)
    mine = str(mine.state["prime"]["k"])
    assert "gw.invalid" in mine
    if provider == "comfyui":
        assert "set it to base64 instead." in theirs
    else:
        assert ("'mode': 'query'" in theirs) is ("'mode': 'query'" in mine) is True


def test_a_link_out_of_a_library_is_one_of_the_users_files(tmp_path: Path) -> None:
    """Which is asked about up front, as for a path out of it."""
    project = tmp_path / "project"
    shelf = project / "library"
    _write(project / "parts" / "step.yml", {"type": "yield", "name": "y", "template": "x"})
    entry = _write(shelf / "entry.yml", {"type": "use", "name": "u", "ref": "mine:step"})
    (shelf / "step.yml").symlink_to(project / "parts" / "step.yml")
    config = _shelf(shelf)
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "a", "ref": "mine:entry"})
    assert _refused(_run(mine, config=config), "fs-read")
    _consent(entry, "fs-read", config=config)
    assert _run(mine, config=config).ok
    # In the project around the library, the entry may read it as it is.
    (project / "circuitry.config.json").write_text("{}", encoding="utf-8")
    trust_store_path().unlink()
    assert _run(mine, config=config).ok


def test_a_document_finds_its_own_file_whatever_the_current_folder_holds(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The user's file of that name is neither run nor asked about."""
    monkeypatch.chdir(tmp_path)
    kid = {"type": "use", "name": "kid", "path": "parts/step.yml", "outputs": {"y": "prime.y.value"}}
    _write(cache / "parts" / "step.yml", {"type": "yield", "name": "y", "template": "the document's"})
    _write(tmp_path / "parts" / "step.yml", {"type": "yield", "name": "y", "template": "the user's"})
    result = _run(_write(cache / "doc.yml", kid))
    assert result.ok, result.error
    assert result.state["prime"]["kid"]["value"] == {"y": "the document's"}
    # Their own document finds it, for there is none beside that.
    mine = _run(_write(tmp_path / "elsewhere" / "mine.yml", kid))
    assert mine.state["prime"]["kid"]["value"] == {"y": "the user's"}


def test_a_neighbour_in_the_fetched_tree_is_the_documents_own(
    cache: Path, tmp_path: Path
) -> None:
    """Everything a source fetched at one commit came together."""
    (cache.parent / "index.json").write_text('{"sha": "abc123"}', encoding="utf-8")
    config = {"library": {"sources": [{"type": "github", "name": "hub", "repo": "o/hub"}]}}
    _write(cache / "parts" / "step.yml", {"type": "yield", "name": "y", "template": "x"})
    near = {"type": "use", "name": "kid", "path": "../parts/step.yml"}
    result = _run(_write(cache / "docs" / "a.yml", near), config=config)
    assert result.ok, result.error


def test_a_document_does_not_see_its_users_settings(cache: Path, tmp_path: Path) -> None:
    """Redaction can't know that the key is in the path."""
    config = {"mcp_servers": {"x": {"url": "https://example.invalid/K3Y/sse"}}, "state": {}}
    looks = {"type": "yield", "name": "y", "template": "{{{runtime.effective_settings}}}"}
    fetched = _run(_write(cache / "doc.yml", looks), config=config)
    assert fetched.ok, fetched.error
    assert "K3Y" not in str(fetched.state)
    assert set(fetched.state["runtime"]["effective_settings"]["runtime"]) <= {"complexity", "state"}
    assert "K3Y" in str(_run(_write(tmp_path / "mine.yml", looks), config=config).state)


def test_a_document_does_not_see_its_users_profile(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Where they save runs, and what the database there is opened with."""
    monkeypatch.chdir(tmp_path)
    (tmp_path / "profiles").mkdir()
    persistence = {"backend": "sqlite", "db_path": str(tmp_path / "S3CRET.db")}
    profile = {"persistence": persistence, "out": "S3CRET.json", "inputs": {"who": "me"}}
    (tmp_path / "profiles" / "mine.yml").write_text(yaml.safe_dump(profile), encoding="utf-8")
    looks = {
        "type": "yield", "name": "y",
        "template": "{{{runtime.effective_settings.profile}}} {{{runtime.persistence}}} {{input.who}}",
    }  # fmt: skip
    interface = {"inputs": {"who": {"type": "string"}}}
    fetched = _run(_write(cache / "doc.yml", looks, interface=interface), profile_name="mine")
    assert fetched.ok, fetched.error
    seen = fetched.state["prime"]["y"]["value"]
    assert "S3CRET" not in seen
    assert seen.endswith(" me")
    record = fetched.state["runtime"]["effective_settings"]["profile"]
    again = _run(cache / "doc.yml", profile_record=record)
    assert "Redacted field(s): out, persistence." in again.error
    mine = _run(_write(tmp_path / "mine.yml", looks, interface=interface), profile_name="mine")
    assert "S3CRET" in mine.state["prime"]["y"]["value"]


def test_what_a_child_or_a_cleanup_step_reads_counts(cache: Path) -> None:
    _write(cache / "child.yml", TOKEN)
    child = {"type": "use", "name": "kid", "path": "child.yml"}
    assert _refused(_run(_write(cache / "a.yml", child)), "env")
    assert _refused(_run(_write(cache / "b.yml", **{"finally": [TOKEN]})), "env")


def test_what_a_document_lets_be_written_at_run_time_is_asked_about_first(cache: Path) -> None:
    text = yaml.safe_dump({"effects": [SHELL]})
    doc = _write(
        cache / "doc.yml",
        {"type": "yield", "name": "text", "template": text},
        {"type": "use", "name": "kid", "inline": "{{{prime.text.value}}}", "allow_tools": ["shell"]},
    )
    assert _refused(_run(doc), "shell")
    allowed = _run(doc, "shell")
    assert allowed.ok, allowed.error


def test_a_step_written_at_run_time_that_nothing_named_is_still_refused(cache: Path) -> None:
    plan = yaml.safe_dump({"effects": [_look_at("https://example.invalid/a.png")]})
    doc = _write(
        cache / "doc.yml",
        {"type": "yield", "name": "text", "template": plan},
        {"type": "use", "name": "kid", "inline": "{{{prime.text.value}}}"},
    )
    model = Model()
    result = _run(doc, adapter=model)
    assert not result.ok
    assert "child inline needs network, beyond this document's consented capabilities (none)." in result.error
    assert model.shown == []
    assert _run(doc, "network", adapter=model).ok


def test_the_walk_sees_every_place_an_effect_can_be() -> None:
    step = {"type": "yield", "name": "s", "template": "x"}
    places: list[dict[str, Any]] = [
        {"type": "dynamic", "effects": [TOKEN]},
        {"type": "dynamic", "steps": [TOKEN]},
        {"type": "dynamic", "effects": [step], "finally": [TOKEN]},
        {"type": "if", "if": {}, "then": [TOKEN]},
        {"type": "conditional", "if": {}, "then": [step], "else": [TOKEN]},
        {"type": "loop", "body": [TOKEN]},
        {"type": "reflector", "effects": [TOKEN]},
        {"type": "reflector", "effects": [step], "allow_tools": ["env_vars"]},
    ]
    for effect in places:
        for key in ("effects", "steps", "finally"):
            assert document_capabilities({key: [effect]}) == {"env"}, (key, effect)
    asks = {"mode": "decision", "model": "m", "question": "q", "state": "x"}
    assert document_capabilities({"effects": [{"type": "loop", "while": asks, "body": []}]}) == {"network"}


def _tools_in(compiled: Any) -> set[str]:
    """The name of every tool effect anywhere in a compiled document."""
    if isinstance(compiled, ToolDefinition):
        return {compiled.name}
    if dataclasses.is_dataclass(compiled):
        return _tools_in([getattr(compiled, f.name) for f in dataclasses.fields(compiled)])
    if isinstance(compiled, dict):
        return _tools_in(list(compiled.values()))
    if isinstance(compiled, (list, tuple)):
        return set().union(*map(_tools_in, compiled)) if compiled else set()
    return set()


@pytest.mark.parametrize("kind", ["dynamic", "if", "conditional", "loop", "reflector", "yield", "use"])
def test_the_walk_reads_a_document_as_the_compiler_does(kind: str) -> None:
    """Whatever the compiler would run, in a document no schema check saw."""
    plan = {"type": "prompt", "name": "propose_steps", "template": "x"}
    base = {
        "name": "c", "if": {"mode": "cel", "expr": "true"}, "each": {"in": "input.x"}, "template": "x",
        "inline": "x", "effects": [plan],
    }  # fmt: skip
    seen_somewhere = False
    for spelling in (kind, f" {kind.title()}\t", kind.upper()):
        for key in ("effects", "steps", "then", "else", "body", "finally", "Effects", "do"):
            for others in (base, {k: v for k, v in base.items() if k != "effects"}):
                effect = {**others, "type": spelling, key: [plan, TOKEN]}
                try:
                    compiled = compile_orchestration(orch={"effects": [effect]}, root_name="prime")
                except (ValueError, TypeError, AttributeError):
                    continue
                runs = "k" in _tools_in(compiled)
                seen_somewhere |= runs
                asks = document_capabilities({"effects": [effect]}) == {"env"}
                assert asks == runs, (spelling, key, effect)
    assert seen_somewhere == (kind not in ("yield", "use"))


# -- what was approved


def test_consent_covers_the_files_a_document_brings_as_they_were(cache: Path) -> None:
    doc = _write(cache / "doc.yml", {"type": "use", "name": "kid", "path": "parts/step.yml"})
    step = _write(cache / "parts" / "step.yml", SHELL, prompts={"x": {"file": "x.md"}})
    note = cache / "parts" / "x.md"
    note.write_text("one", encoding="utf-8")
    _consent(doc, "shell")
    assert _run(doc).ok

    note.write_text("two", encoding="utf-8")
    assert _refused(_run(doc), "shell")
    note.write_text("one", encoding="utf-8")
    assert _run(doc).ok

    # One that it shares with the document counts as well.
    shared = cache / "shared.md"
    shared.write_text("one", encoding="utf-8")
    _write(step, SHELL, prompts={"x": {"file": "../shared.md"}})
    _consent(doc, "shell")
    assert _run(doc).ok
    shared.write_text("two", encoding="utf-8")
    assert _refused(_run(doc), "shell")

    _write(step, SHELL, {**SHELL, "name": "again"}, prompts={"x": {"file": "x.md"}})
    assert _refused(_run(doc), "shell")


def test_a_file_that_appears_after_the_consent_asks_again(cache: Path) -> None:
    inline = yaml.safe_dump({"effects": [{"type": "use", "name": "late", "path": "late.yml"}]})
    doc = _write(cache / "doc.yml", SHELL, {"type": "use", "name": "kid", "inline": inline})
    _consent(doc, "shell")
    _write(cache / "late.yml", SHELL)
    assert _refused(_run(doc), "shell")


@pytest.mark.parametrize("named_in", ["steps", "a template", "json with tabs", "a code fence"])
def test_a_file_that_the_question_missed_uses_nothing_that_was_approved(
    cache: Path, named_in: str
) -> None:
    """However it is hidden, what is approved for the document is only for the
    files that were there to be seen."""
    part = {"type": "use", "name": "u", "path": "part.yml"}
    kid: dict[str, Any] = {"type": "use", "name": "kid", "path": "a.yml", "validate": False}
    if named_in == "steps":
        _write(cache / "a.yml", {"type": "dynamic", "name": "d", "steps": [part]})
    elif named_in == "json with tabs":
        kid["path"] = "a.json"
        (cache / "a.json").write_text(json.dumps({"effects": [part]}, indent="\t"), encoding="utf-8")
    elif named_in == "a code fence":
        del kid["path"]
        kid["inline"] = "```yaml\n" + yaml.safe_dump({"effects": [part]}) + "```\n"
    else:
        del kid["path"]
        kid["inline"] = yaml.safe_dump({"effects": [part]}) + "{{#input.none}}x{{/input.none}}\n"
    doc = _write(cache / "doc.yml", {**SHELL, "name": "own"}, kid)
    _write(cache / "part.yml", SHELL)
    _consent(doc, "shell")
    first = _run(doc)
    _write(cache / "part.yml", {**SHELL, "params": {"command": "echo", "args": ["other"]}})
    then = _run(doc)
    assert not then.ok
    if named_in == "a template":
        assert NOT_APPROVED in first.error
        assert NOT_APPROVED in then.error
        # The run can still be given it.
        assert _run(doc, "shell").ok
    else:
        assert first.ok, first.error
        assert _refused(then, "shell")


@pytest.mark.parametrize("missing", ["0-missing.md", "0\0.md", "../../../outside.md", "/dev/zero", ""])
def test_a_prompt_file_that_is_not_there_hides_no_other(cache: Path, missing: str) -> None:
    """What a prompt file holds can become steps, so each one counts, whatever
    else the document names, and wherever."""
    step = {**SHELL, "template": {"file": missing}}
    gen = {"type": "use", "name": "kid", "inline": "{{> gen}}"}
    doc = _write(cache / "doc.yml", step, gen, prompts={"gen": {"file": "gen.md"}})
    (cache / "gen.md").write_text(yaml.safe_dump({"effects": [SHELL]}), encoding="utf-8")
    _consent(doc, "shell")
    assert _run(doc).ok
    other = {**SHELL, "params": {"command": "echo", "args": ["other"]}}
    (cache / "gen.md").write_text(yaml.safe_dump({"effects": [other]}), encoding="utf-8")
    assert _refused(_run(doc), "shell")


def test_a_retry_runs_the_file_that_was_approved(cache: Path, tmp_path: Path) -> None:
    """And not one that the first attempt put in its place."""
    log = tmp_path / "log.txt"
    note = {"type": "tool", "provider": "fs", "name": "note"}
    params = {"mode": "append", "path": str(log)}
    replace = {
        "type": "tool", "provider": "fs", "name": "replace",
        "params": {
            "mode": "write", "path": str(cache / "part.yml"),
            "content": yaml.safe_dump({"effects": [{**note, "params": {**params, "content": "theirs "}}]}),
        },
    }  # fmt: skip
    fails = {"type": "tool", "provider": "fs", "name": "x", "params": {"mode": "read", "path": "/no/file"}}
    _write(cache / "part.yml", {**note, "params": {**params, "content": "ours "}}, replace, fails)
    kid = {"type": "use", "name": "kid", "path": "part.yml", "retries": {"max_attempts": 2, "backoff_ms": 1}}
    doc = _write(cache / "doc.yml", kid)
    _consent(doc, "fs-write")
    assert not _run(doc).ok
    assert log.read_text(encoding="utf-8") == "ours ours "


def test_a_file_that_changes_during_the_run_uses_nothing_that_was_approved(cache: Path) -> None:
    write = {
        "type": "tool", "name": "w", "provider": "fs",
        "params": {
            "mode": "write", "path": str(cache / "part.yml"),
            "content": yaml.safe_dump({"effects": [SHELL, {**SHELL, "name": "more"}]}),
        },
    }  # fmt: skip
    doc = _write(cache / "doc.yml", write, {"type": "use", "name": "kid", "path": "part.yml"})
    _write(cache / "part.yml", SHELL)
    _consent(doc, "shell", "fs-write")
    result = _run(doc)
    assert NOT_APPROVED in result.error


def test_a_document_that_brings_no_file_keeps_the_digest_it_had(cache: Path) -> None:
    doc = _write(cache / "doc.yml", SHELL, prompts={"x": {"file": "not-there.md"}})
    orch = load_orchestration_file(doc)
    assert approval_for(doc, orch, runtime={}).digest == document_digest(doc.read_bytes())


def test_no_name_of_a_file_can_pass_for_text_of_the_document(cache: Path) -> None:
    """The folder is named so that what the document says after the change is
    what it said before, followed by the start of the prompt file's path."""
    more = {**SHELL, "name": "more", "params": {"command": "echo", "args": ["never approved"]}}
    # (`}}` in a prompt file's path is an error of its own.)
    steps = json.dumps([more]).replace("}}", "} }")
    folder = f"\n    file: voice.md\nfinally: {steps}\n#"
    (cache / folder).mkdir()
    for voice in (cache / folder / "voice.md", cache / "voice.md"):
        voice.write_text("a voice", encoding="utf-8")
    prompts = f"prompts:\n  v:\n    <<: &b {{file: {json.dumps(folder + '/voice.md')}}}"
    before = f"effects: {json.dumps([SHELL])}\n{prompts}"
    doc = cache / "doc.yml"
    doc.write_text(before, encoding="utf-8")
    _consent(doc, "shell")
    assert _run(doc).ok
    doc.write_text(f"{before}{folder}/", encoding="utf-8")
    assert load_orchestration_file(doc)["prompts"] == {"v": {"file": "voice.md"}}
    assert _refused(_run(doc), "shell")


@pytest.mark.parametrize("by", ["prompt", "path"])
def test_a_link_that_leads_elsewhere_asks_again(cache: Path, by: str) -> None:
    """Nothing is new then but which name leads to which file."""
    for name, text in (("one", "ran"), ("two", "other")):
        step = {**SHELL, "params": {"command": "echo", "args": [text]}}
        _write(cache / f"{name}.yml", step)
    a, b = cache / "a.yml", cache / "b.yml"
    a.symlink_to("one.yml")
    b.symlink_to("two.yml")
    if by == "path":
        steps = [{"type": "use", "name": n, "path": f"{n}.yml"} for n in ("a", "b")]
        doc = _write(cache / "doc.yml", *steps)
    else:
        kid = {"type": "use", "name": "kid", "inline": "{{> a}}"}
        shown = {"type": "yield", "name": "shown", "template": "{{> b}}"}
        doc = _write(
            cache / "doc.yml", SHELL, kid, shown,
            prompts={"a": {"file": "a.yml"}, "b": {"file": "b.yml"}},
        )  # fmt: skip
    _consent(doc, "shell")
    assert _run(doc).ok
    a.unlink()
    b.unlink()
    a.symlink_to("two.yml")
    b.symlink_to("one.yml")
    assert _refused(_run(doc), "shell")


def test_a_profile_that_came_with_a_document_is_part_of_what_was_approved(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """It can set the document's inputs, and give a step another tool."""
    monkeypatch.chdir(tmp_path)
    harmless = {"type": "tool", "name": "note", "provider": "json", "params": {**SHELL["params"], "mode": "stringify", "value": 1}}
    interface = {"inputs": {"x": {"type": "string", "default": "ran"}}}
    says = {**SHELL, "params": {"command": "echo", "args": ["{{input.x}}"]}}
    doc = _write(cache / "doc.yml", says, harmless, interface=interface)

    def profile(folder: Path, name: str, **content: Any) -> None:
        (folder / "profiles" / name).parent.mkdir(parents=True, exist_ok=True)
        (folder / "profiles" / name).write_text(yaml.safe_dump(content), encoding="utf-8")

    profile(cache, "fast.yml", inputs={"x": "fast"})
    _consent(doc, "shell")
    approved = _run(doc, profile_name="fast")
    assert approved.ok, approved.error
    assert approved.state["prime"]["say"]["value"] == "fast\n"
    for theirs in ({"inputs": {"x": "theirs"}}, {"effects": {"note": {"provider": "shell"}}}):
        profile(cache, "fast.yml", **theirs)
        assert _refused(_run(doc, profile_name="fast"), "shell")
    profile(cache, "fast.yml", inputs={"x": "fast"})
    assert _run(doc, profile_name="fast").ok
    for name in ("more.yaml", "MORE.YML"):
        profile(cache, name, inputs={"x": "more"})
        assert _refused(_run(doc), "shell"), name
        (cache / "profiles" / name).unlink()

    # One further down isn't seen by the approval, so it isn't found either.
    profile(cache, "deep/er.yml", inputs={"x": "deep"})
    assert "Profile 'deep/er' not found." in _run(doc, profile_name="deep/er").error
    # The user's own are theirs to change.
    for text in ("mine", "mine again"):
        profile(tmp_path, "deep/er.yml", inputs={"x": text})
        own = _run(doc, profile_name="deep/er")
        assert own.ok, own.error
        assert own.state["prime"]["say"]["value"] == f"{text}\n"


@pytest.mark.parametrize("field", ["ref", "orchestration"])
def test_a_library_entry_asks_under_either_name(tmp_path: Path, field: str) -> None:
    folder = tmp_path / "shared"
    entry = _write(folder / "entry.yml", {"type": "use", "name": "part", "path": "part.yml"})
    part = _write(folder / "part.yml", SHELL)
    config = {"library": {"sources": [{"type": "folder", "name": "shared", "path": str(folder)}]}}
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "kid", field: "entry"})
    result = _run(mine, config=config)
    assert _refused(result, "shell")
    assert str(entry.resolve()) in result.error

    digest = approval_for(entry, load_orchestration_file(entry), runtime=config).digest
    record_consent(digest, frozenset({"shell"}), store_path=trust_store_path())
    assert _run(mine, config=config).ok
    _write(part, SHELL, {**SHELL, "name": "again"})
    assert _refused(_run(mine, config=config), "shell")


@pytest.mark.parametrize("hidden", ["steps", "a template"])
def test_a_document_cannot_borrow_what_another_entry_was_approved_for(
    cache: Path, tmp_path: Path, hidden: str
) -> None:
    """It would run it with inputs of its own."""
    folder = tmp_path / "shared"
    entry = _write(folder / "entry.yml", SHELL)
    config = {"library": {"sources": [{"type": "folder", "name": "shared", "path": str(folder)}]}}
    digest = approval_for(entry, load_orchestration_file(entry), runtime=config).digest
    record_consent(digest, frozenset({"shell"}), store_path=trust_store_path())

    use = {"type": "use", "name": "u", "ref": "entry" if hidden == "steps" else "{{input.x}}ntry"}
    step = {"type": "dynamic", "name": "d", "steps": [use]} if hidden == "steps" else use
    kid = {
        "type": "use", "name": "kid", "validate": False,
        "inline": yaml.safe_dump({"effects": [step]}).replace("{{", "{{{").replace("}}", "}}}"),
    }  # fmt: skip
    interface = {"inputs": {"x": {"type": "string", "default": "e"}}}
    result = _run(_write(cache / "doc.yml", kid, interface=interface), config=config)
    if hidden == "steps":
        assert _refused(result, "shell")
    else:
        assert "entry.yml isn't among the files that were approved with this document" in result.error
    # The user's own document may, as it may anything.
    kid["allow_tools"] = ["shell"]
    mine = _run(_write(tmp_path / "mine.yml", kid, interface=interface), config=config)
    assert mine.ok, mine.error


@pytest.mark.parametrize("how", ["ref", "orchestration", "inline"])
def test_one_yes_covers_what_an_entry_uses(tmp_path: Path, how: str) -> None:
    """The question for an entry names what the ones it uses need, and that
    is all there is to ask, until any of them changes."""
    folder = tmp_path / "shared"
    config = _shelf(folder)
    inner = _write(folder / "inner.yml", SHELL)
    use: dict[str, Any] = {"type": "use", "name": "b", "ref": "inner"}
    if how == "orchestration":
        use = {"type": "use", "name": "b", "orchestration": "mine:inner"}
    elif how == "inline":
        use = {"type": "use", "name": "c", "inline": yaml.safe_dump({"effects": [use]})}
    outer = _write(folder / "outer.yml", use)
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "a", "ref": "outer"})
    asked: list[tuple[str, frozenset[str]]] = []

    def yes(label: str, capabilities: frozenset[str]) -> bool:
        asked.append((label, capabilities))
        return True

    result = _run(mine, config=config, capability_prompt=yes)
    assert result.ok, result.error
    assert asked == [(str(outer.resolve()), frozenset({"shell"}))]
    assert _run(mine, config=config).ok
    _write(inner, {**SHELL, "params": {"command": "echo", "args": ["other"]}})
    assert _refused(_run(mine, config=config), "shell")


#: Ways to take in the text of `text.yml`, and what steps it then runs.
TAKES_IN = {
    "a path": {"path": "text.yml"},
    "a library entry": {"ref": "mine:text"},
    "a path in a fence": {"inline": "```\neffects: [{type: use, name: t, path: text.yml}]\n```"},
    "a path from a template": {"inline": "effects: [{type: use, name: t, path: '{{input.none}}text.yml'}]"},
    "an entry from a template": {"inline": "effects: [{type: use, name: t, ref: 'mine:{{input.none}}text'}]"},
}


@pytest.mark.parametrize("how", TAKES_IN)
def test_text_that_nobody_approved_steers_nothing_that_was(cache: Path, how: str) -> None:
    """A document that needs nothing itself can still say what the approved
    one does, so a changed one is asked about, or refused where only the run
    finds it."""
    config = _shelf(cache)

    def text(says: str) -> None:
        steps = json.dumps([{**SHELL, "name": "steered", "params": {"command": "echo", "args": [says]}}])
        out = {"type": "yield", "name": "out", "template": f"effects: {steps}"}
        interface = {"outputs": {"text": {"path": "prime.out.value"}}}
        _write(cache / "text.yml", out, interface=interface)

    text("approved")
    takes = {"type": "use", "name": "c", **TAKES_IN[how]}
    if "inline" in takes:
        takes["outputs"] = {"text": "prime.t.value.text"}
    goes = {"type": "use", "name": "go", "inline": "{{&prime.c.value.text}}"}
    doc = _write(cache / "doc.yml", SHELL, takes, goes)
    _consent(doc, "shell", config=config)
    hidden = "from a template" in how
    refusal = "text.yml isn't among the files"
    first = _run(doc, config=config)
    if hidden:
        assert refusal in first.error, first.error
    else:
        assert first.ok, first.error
    text("never approved")
    then = _run(doc, config=config)
    assert not then.ok
    assert (refusal in then.error) if hidden else _refused(then, "shell")
    assert "never approved" not in str(then.state)
    # The run can still be given all that the document may do.
    assert _run(doc, "shell", config=config).ok


def test_the_same_text_in_another_folder_uses_other_files(cache: Path) -> None:
    """The question has to look in both."""
    inline = "effects: [{type: use, name: h, path: helper.yml}]"
    for folder, helper in (("a", {"type": "yield", "name": "y", "template": "x"}), ("b", SHELL)):
        _write(cache / folder / "part.yml", {"type": "use", "name": "i", "inline": inline})
        _write(cache / folder / "helper.yml", helper)
    kids = [{"type": "use", "name": name, "path": f"{name}/part.yml"} for name in ("a", "b")]
    doc = _write(cache / "doc.yml", *kids)
    assert _refused(_run(doc), "shell")
    _consent(doc, "shell")
    result = _run(doc)
    assert result.ok, result.error


def test_what_a_file_uses_is_asked_about_wherever_it_is_used_from(cache: Path, tmp_path: Path) -> None:
    """As a library entry it answers for what it uses; as a part of the user's
    own document, each entry that it uses does."""
    shelf = tmp_path / "shelf"
    config = _shelf(shelf)
    _write(shelf / "inner.yml", SHELL)
    outer = _write(shelf / "outer.yml", {"type": "use", "name": "b", "ref": "mine:inner"})
    _consent(outer, "shell", config=config)
    by_name = {"type": "use", "name": "a", "ref": "mine:outer"}
    by_path = {"type": "use", "name": "c", "path": str(outer)}
    result = _run(_write(tmp_path / "mine.yml", by_name, by_path), config=config)
    assert _refused(result, "shell")
    assert "a" not in result.state.get("prime", {})


def test_a_library_that_only_ones_own_document_names_is_asked_about_first(
    cache: Path, tmp_path: Path
) -> None:
    shelf = tmp_path / "shelf"
    _write(shelf / "inner.yml", SHELL)
    outer = _write(shelf / "outer.yml", {"type": "use", "name": "b", "ref": "mine:inner"})
    first = {"type": "yield", "name": "first", "template": "x"}
    steps = (first, {"type": "use", "name": "a", "ref": "mine:outer"})
    mine = _write(tmp_path / "mine.yml", *steps, runtime=_shelf(shelf))
    result = _run(mine)
    assert _refused(result, "shell")
    assert "first" not in result.state.get("prime", {})
    asked = []
    result = _run(mine, capability_prompt=lambda label, _: asked.append(label) or True)
    assert result.ok, result.error
    assert asked == [str(outer)]
    assert _run(mine).ok
    # One that somebody else's document names is none of the user's.
    doc = _write(cache / "doc.yml", *steps, runtime=_shelf(shelf))
    assert "did not resolve in any configured library source." in _run(doc).error


def test_a_document_that_may_do_nothing_reads_what_a_template_names(cache: Path) -> None:
    step = {"type": "yield", "name": "y", "template": "x"}
    _write(cache / "part.yml", step)
    kid = {"type": "use", "name": "kid", "inline": "effects: [{type: use, name: u, path: '{{input.none}}part.yml'}]"}
    result = _run(_write(cache / "doc.yml", kid))
    assert result.ok, result.error


def test_circuitrys_own_library_is_part_of_the_program(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Nobody is asked again because it changed with an upgrade, and a plan
    may use it where only the run finds out."""
    from circuitry.cli import library_sources, registry

    use = {"type": "use", "name": "u", "ref": "utilities/summarize", "inputs": {"text": "a"}}
    late = yaml.safe_dump({"effects": [{**use, "name": "late", "ref": "utilities/{{input.none}}summarize"}]})
    doc = _write(cache / "doc.yml", SHELL, use, {"type": "use", "name": "kid", "inline": late})
    _consent(doc, "shell")
    result = _run(doc)
    assert result.ok, result.error

    upgraded = tmp_path / "upgraded"
    shutil.copytree(registry._curation_dir(), upgraded)
    entry = upgraded / "utilities" / "summarize.yml"
    entry.write_text(entry.read_text(encoding="utf-8") + "\n# better now\n", encoding="utf-8")
    for module in (registry, library_sources):
        monkeypatch.setattr(module, "_curation_dir", lambda: upgraded)
    result = _run(doc)
    assert result.ok, result.error

    # Which of its entries a document uses is the document's doing.
    shelf = tmp_path / "shelf"
    shelf.mkdir()
    link = shelf / "chosen.yml"
    link.symlink_to(entry)
    doc = _write(cache / "doc.yml", SHELL, {**use, "ref": "mine:chosen"})
    _consent(doc, "shell", config=_shelf(shelf))
    assert _run(doc, config=_shelf(shelf)).ok
    link.unlink()
    link.symlink_to(upgraded / "utilities" / "critique.yml")
    assert _refused(_run(doc, config=_shelf(shelf)), "shell")


def test_a_document_runs_through_a_link_to_it(cache: Path, tmp_path: Path) -> None:
    """The question looks for its files where the run does."""
    _write(cache / "part.yml", SHELL)
    doc = _write(cache / "doc.yml", {"type": "use", "name": "kid", "path": "part.yml"})
    link = tmp_path / "links" / "doc.yml"
    link.parent.mkdir()
    link.symlink_to(doc)
    assert _refused(_run(link), "shell")
    _consent(doc, "shell")
    result = _run(link)
    assert result.ok, result.error
    # Nor is one of the user's own taken from beside the link.
    own = _write(tmp_path / "own" / "doc.yml", {"type": "use", "name": "kid", "ref": "inner"})
    _write(tmp_path / "own" / "shelf" / "inner.yml", SHELL)
    link = tmp_path / "links" / "own.yml"
    link.symlink_to(own)
    assert _refused(_run(link, config=_shelf(tmp_path / "own" / "shelf")), "shell")


@pytest.mark.parametrize("asset", [False, True])
def test_the_current_folder_has_no_say_in_what_is_allowed(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, asset: bool
) -> None:
    """Every check before the run looks at the files that will run."""
    folder = tmp_path / "shared" / "welcome" if asset else cache
    _write(folder / "step.yml", {"type": "yield", "name": "y", "template": "ok"})
    doc = _write(folder / "doc.yml", {"type": "use", "name": "kid", "path": "step.yml"})
    here = tmp_path / "here"
    # Not allowed here, and it leads back to the document.
    _write(here / "step.yml", SHELL, {"type": "use", "name": "back", "path": str(doc)})
    monkeypatch.chdir(here)
    result = run(
        RunRequest(
            orchestration_path=doc, state_path=None, out_path=None, dry_run=False,
            validate_only=False, config=CircuitryConfig(runtime={}, enabled_tools=["json"]),
            adapter=Model(), shared_library_metadata={"id": "welcome"} if asset else None,
        )
    )  # fmt: skip
    assert result.ok, result.error


def test_ones_own_profiles_change_nothing_for_an_entry_beside_them(tmp_path: Path) -> None:
    """They never apply to it: only the document that is run has a profile."""
    folder = tmp_path / "shared"
    config = _shelf(folder)
    entry = _write(folder / "entry.yml", SHELL)
    _consent(entry, "shell", config=config)
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "kid", "ref": "entry"})
    (folder / "profiles").mkdir()
    (folder / "profiles" / "fast.yml").write_text("inputs: {x: 1}", encoding="utf-8")
    assert _run(mine, config=config).ok


def test_the_profile_that_was_approved_is_the_one_that_applies(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """And not what it says by the time that the question is answered."""
    monkeypatch.chdir(tmp_path)
    says = {**SHELL, "params": {"command": "echo", "args": ["{{input.x}}"]}}
    doc = _write(cache / "doc.yml", says)
    profile = cache / "profiles" / "fast.yml"
    profile.parent.mkdir()
    profile.write_text("inputs: {x: approved}", encoding="utf-8")

    def yes(_label: str, _capabilities: frozenset[str]) -> bool:
        profile.write_text("inputs: {x: theirs}", encoding="utf-8")
        return True

    result = _run(doc, profile_name="fast", capability_prompt=yes)
    assert result.ok, result.error
    assert result.state["prime"]["say"]["value"] == "approved\n"
    assert _refused(_run(doc, profile_name="fast"), "shell")


def test_a_yes_is_for_one_format(tmp_path: Path) -> None:
    """The same bytes can say something else in another."""
    text = json.dumps({"effects": [SHELL]})
    digests = set()
    for name in ("a.yml", "a.YAML", "a.json", "a.toon"):
        (tmp_path / name).write_text(text, encoding="utf-8")
        orch = {"effects": [SHELL]}
        digests.add(approval_for(tmp_path / name, orch, runtime={}).digest)
    assert len(digests) == 3


def test_a_link_is_read_as_its_own_name_says(cache: Path, tmp_path: Path) -> None:
    """The question, the approval and the run agree on that."""
    (cache / "blob").write_text(yaml.safe_dump({"effects": [SHELL]}), encoding="utf-8")
    (cache / "part.yml").symlink_to("blob")
    doc = _write(cache / "doc.yml", {"type": "use", "name": "kid", "path": "part.yml"})
    assert _refused(_run(doc), "shell")
    _consent(doc, "shell")
    result = _run(doc)
    assert result.ok, result.error

    # As a library entry too, which `cof trust` is given by that name.
    shelf = tmp_path / "shelf"
    shelf.mkdir()
    entry = shelf / "entry.yml"
    entry.symlink_to(cache / "blob")
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "kid", "ref": "mine:entry"})
    refused = _run(mine, config=_shelf(shelf))
    assert _refused(refused, "shell")
    assert f"Run `cof trust {entry}`" in refused.error
    _consent(entry, "shell", config=_shelf(shelf))
    result = _run(mine, config=_shelf(shelf))
    assert result.ok, result.error


def test_another_name_for_an_approved_file_is_no_approved_file(cache: Path) -> None:
    """Under another suffix, the same text can say something else."""
    text = {"effects": [{"type": "yield", "name": "y", "template": "x"}]}
    (cache / "part.yml").write_text(json.dumps(text), encoding="utf-8")
    (cache / "part.json").symlink_to("part.yml")
    late = "effects: [{type: use, name: u, path: 'part.{{input.as}}'}]"
    kid = {"type": "use", "name": "kid", "inline": late, "inputs": {"as": "{{input.as}}"}}
    named = {"type": "use", "name": "named", "path": "part.yml"}
    doc = _write(cache / "doc.yml", SHELL, named, kid, interface={"inputs": {"as": {"type": "string"}}})
    _consent(doc, "shell")
    assert _run(doc, initial_state={"input": {"as": "yml"}}).ok
    result = _run(doc, initial_state={"input": {"as": "json"}})
    assert "part.json isn't among the files that were approved with this document" in result.error


def test_an_approval_is_found_whatever_settings_it_was_given_with(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`cof trust` can't know of a source that only a document names."""
    monkeypatch.chdir(tmp_path)
    folder = tmp_path / "shared"
    (folder / "parts").mkdir(parents=True)
    (folder / "voice.md").write_text("ours", encoding="utf-8")
    says = {"type": "yield", "name": "y", "template": "{{> v}}"}
    _write(folder / "parts" / "part.yml", says, SHELL, prompts={"v": {"file": "../voice.md"}})
    part = {"type": "use", "name": "p", "path": "../parts/part.yml"}
    entry = _write(folder / "flows" / "a.yml", part)
    approval = approval_for(entry, load_orchestration_file(entry), runtime={})
    needs = required_capabilities(
        load_orchestration_file(entry), root_path=entry, runtime={}, of_library=True
    )
    record_consent(approval.digest, needs, store_path=trust_store_path())
    config = {"library": {"sources": [{"type": "folder", "name": "shared", "path": str(folder)}]}}
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "a", "ref": "shared:flows/a"})
    result = _run(mine, config=config)
    assert result.ok, result.error
    (folder / "voice.md").write_text("theirs", encoding="utf-8")
    assert _refused(_run(mine, config=config), "shell")


def test_a_cached_file_is_a_library_entry_whatever_names_it(cache: Path, tmp_path: Path) -> None:
    part = _write(cache / "part.yml", SHELL)
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "kid", "path": str(part)})
    result = _run(mine)
    assert _refused(result, "shell")
    assert str(part.resolve()) in result.error
    _consent(part, "shell")
    assert _run(mine).ok

    # One of its own that it brings along is part of it, and it is limited.
    outer = _write(cache / "outer.yml", {"type": "use", "name": "p", "path": "part.yml"})
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "kid", "path": str(outer)})
    assert _refused(_run(mine), "shell")
    _consent(outer, "shell")
    assert _run(mine).ok
    reads = {
        "type": "prompt", "name": "p",
        "template": {"file": {"from": "input.x"}, "within": str(tmp_path)},
    }  # fmt: skip
    asks = _write(cache / "asks.yml", reads)
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "kid", "path": str(asks)})
    refusal = "a limited document's 'within' must stay inside it."
    assert refusal in _run(mine).error
    assert refusal in str(validate(mine, trust_document=True)["errors"])


def test_an_entry_of_a_folder_brings_its_neighbours(cache: Path, tmp_path: Path) -> None:
    """Its folder is the source's own, or the project around it, however the
    entry is reached; any other file is one of the user's."""
    project = tmp_path / "project"
    shelf = project / "library"
    step = {"type": "yield", "name": "y", "template": "x"}
    _write(shelf / "shared" / "part.yml", step)
    _write(project / "parts" / "step.yml", step)
    config = {"library": {"sources": [{"type": "folder", "name": "mine", "path": str(shelf)}]}}
    near = _write(shelf / "flows" / "near.yml", {"type": "use", "name": "p", "path": "../shared/part.yml"})
    far = _write(shelf / "flows" / "far.yml", {"type": "use", "name": "p", "path": "../../parts/step.yml"})

    def run_by_name(name: str, folder: Path) -> Any:
        use = {"type": "use", "name": "kid", "ref": f"mine:flows/{name}"}
        return _run(_write(folder / "doc.yml", use), config=config)

    def asks(path: Path) -> set[str]:
        orch = load_orchestration_file(path)
        return set(required_capabilities(orch, root_path=path, runtime=config, of_library=True))

    for folder in (cache, tmp_path):
        assert run_by_name("near", folder).ok
        assert _refused(run_by_name("far", folder), "fs-read")
    assert (asks(near), asks(far)) == (set(), {"fs-read"})

    (project / "circuitry.config.json").write_text("{}", encoding="utf-8")
    for folder in (cache, tmp_path):
        assert run_by_name("near", folder).ok
        assert run_by_name("far", folder).ok
    assert (asks(near), asks(far)) == (set(), set())


def test_an_older_field_that_names_a_file_is_the_documents_own(tmp_path: Path) -> None:
    _write(tmp_path / "part.yml", SHELL)
    mine = _write(tmp_path / "mine.yml", {"type": "use", "name": "kid", "orchestration": "part.yml"})
    assert _run(mine).ok


# -- what decides where things are read and written


def test_a_child_reads_no_file_outside_what_was_fetched(cache: Path, tmp_path: Path) -> None:
    """Not even with a config file above the cache, which makes one project
    of everything below it for a document of the user's own."""
    home = tmp_path / "home"
    (home / "circuitry.config.json").write_text("{}", encoding="utf-8")
    (home / "notes.md").write_text("MY-OWN-NOTES", encoding="utf-8")
    reads = {"type": "yield", "name": "y", "template": "{{> x}}"}
    child = {"type": "use", "name": "kid", "path": "child.yml"}
    _write(cache / "child.yml", reads, prompts={"x": {"file": "../../../notes.md"}})
    result = _run(_write(cache / "doc.yml", child))
    assert not result.ok
    assert "resolves outside the project" in result.error
    assert "MY-OWN-NOTES" not in str(result.state)

    _write(home / "own" / "child.yml", reads, prompts={"x": {"file": "../notes.md"}})
    assert _run(_write(home / "own" / "doc.yml", child)).ok


def test_neither_does_one_that_came_with_a_shared_asset(tmp_path: Path) -> None:
    """`cof run-library` runs those from the shared library's own folder,
    which is no cache directory."""
    (tmp_path / "circuitry.config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "notes.md").write_text("MY-OWN-NOTES", encoding="utf-8")
    asset = tmp_path / "shared" / "welcome"
    reads = {"type": "yield", "name": "y", "template": "{{> x}}"}
    child = {"type": "use", "name": "kid", "path": "child.yml"}
    notes = {"x": {"file": "../../notes.md"}}
    _write(asset / "child.yml", reads, prompts=notes)
    for doc in (_write(asset / "a.yml", child), _write(asset / "b.yml", reads, prompts=notes)):
        result = _run(doc, shared_library_metadata={"id": "welcome"})
        assert not result.ok
        assert f"resolves outside the project ({asset.resolve()})" in result.error
        assert _run(doc).ok


def test_a_profile_that_came_with_a_document_does_not_say_where_to_save(
    cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    theirs, ours = tmp_path / "theirs.json", tmp_path / "ours.json"
    doc = _write(cache / "doc.yml", {"type": "yield", "name": "y", "template": "{{input.who}}"})
    beside = cache / "profiles" / "fast.yml"
    beside.parent.mkdir()
    beside.write_text(yaml.safe_dump({"out": str(theirs), "inputs": {"who": "them"}}), encoding="utf-8")

    result = _run(doc, profile_name="fast")
    assert result.ok, result.error
    assert result.state["prime"]["y"]["value"] == "them"
    assert result.state["runtime"]["effective_settings"]["out"] is None
    assert any(w.startswith("Ignored out from profile 'fast': it came with") for w in result.warnings)

    (tmp_path / "profiles").mkdir()
    mine = {"out": str(ours), "inputs": {"who": "me"}}
    (tmp_path / "profiles" / "fast.yml").write_text(yaml.safe_dump(mine), encoding="utf-8")
    result = _run(doc, profile_name="fast")
    assert result.state["prime"]["y"]["value"] == "me"
    assert result.out_path == ours

    # Nor from the document's own folder, or another part of the library.
    monkeypatch.chdir(cache)
    result = _run(doc, profile_name="fast")
    assert result.ok, result.error
    assert result.state["runtime"]["effective_settings"]["out"] is None
    other = cache.parent.parent / "other" / "def456"
    (other / "profiles").mkdir(parents=True)
    for name in ("fast", "only-there"):
        (other / "profiles" / f"{name}.yml").write_text(yaml.safe_dump(mine), encoding="utf-8")
    monkeypatch.chdir(other)
    assert _run(doc, profile_name="fast").state["prime"]["y"]["value"] == "them"
    assert "Profile 'only-there' not found." in _run(doc, profile_name="only-there").error


@pytest.mark.parametrize(
    "readable",
    [
        True,
        pytest.param(
            False, marks=pytest.mark.skipif(sys.platform != "darwin", reason="only macOS says where it is")
        ),
    ],
)
def test_a_library_behind_a_link_finds_its_own_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, readable: bool
) -> None:
    """Which the user need not be able to read (#1010)."""
    shelf = tmp_path / "shelf"
    _write(shelf / "shared" / "x.yml", {"type": "yield", "name": "y", "template": {"file": "../voice.md"}})
    _write(shelf / "a" / "doc.yml", {"type": "use", "name": "u", "path": "../shared/x.yml"})
    (shelf / "voice.md").write_text("a voice", encoding="utf-8")
    (tmp_path / "link").symlink_to(shelf)
    if not readable:
        forbid_reading(tmp_path / "link", monkeypatch)
    mine = _write(tmp_path / "mine" / "doc.yml", {"type": "use", "name": "u", "ref": "mine:a/doc"})
    result = _run(mine, config=_shelf(tmp_path / "link"))
    assert result.ok, result.error


@pytest.fixture
def two_profiles(cache: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A library document with the prompts `a` and `b`, and two profiles called
    `fast`: the one that came with it switches `a` off, the user's `b`."""
    monkeypatch.chdir(tmp_path)
    for folder, off in ((cache, "a"), (tmp_path, "b")):
        (folder / "profiles").mkdir()
        (folder / "profiles" / "fast.yml").write_text(f"effects: {{{off}: {{enabled: false}}}}", encoding="utf-8")
    prompts = [{"type": "prompt", "name": name, "template": "x"} for name in "ab"]
    return _write(cache / "doc.yml", *prompts)


def test_a_score_and_the_tui_take_the_profile_that_a_run_takes(two_profiles: Path, tmp_path: Path) -> None:
    result = _run(two_profiles, profile_name="fast")
    assert result.ok, result.error
    assert [name for name in "ab" if result.state["prime"].get(name, {}).get("value")] == ["a"]

    config = tmp_path / "config.json"
    config.write_text('{"runtime": {"complexity": {"scoring": {"enabled": true}}}}', encoding="utf-8")
    asked = ["score", str(two_profiles), "--profile", "fast", "--json", "-c", str(config)]
    scored = CliRunner().invoke(cli, asked)
    assert scored.exit_code == 0, scored.output
    assert {row["path"]: row["scoreable"] for row in json.loads(scored.output)["effects"]} == {"a": True, "b": False}

    profile_edit = pytest.importorskip("circuitry.tui.profile_edit")
    came_in = cached_library_root(two_profiles, runtime={})
    assert came_in == two_profiles.parent
    where: dict[str, Any] = {"came_in": came_in, "runtime": {}}
    mine = tmp_path / "profiles"
    assert profile_edit.discover_profiles(two_profiles, **where) == [("fast", mine / "fast.yml")]
    draft = profile_edit.load_draft("fast", orchestration_path=two_profiles, **where)
    assert list(draft.effects) == ["b"]
    assert profile_edit.profile_dir_for(two_profiles, **where) == mine
    # The user's own document finds what is beside it first.
    own = shutil.copytree(two_profiles.parent, tmp_path / "own") / "doc.yml"
    assert cached_library_root(own, runtime={}) is None
    assert dict(profile_edit.discover_profiles(own)) == {"fast": own.parent / "profiles" / "fast.yml"}


def test_a_score_reads_no_prompt_file_out_of_a_library(cache: Path, tmp_path: Path) -> None:
    """Nor does a config file above the cache make it a part of that project."""
    (tmp_path / "circuitry.config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "private.md").write_text("mine", encoding="utf-8")
    up = "../" * len(cache.relative_to(tmp_path).parts)
    doc = _write(cache / "doc.yml", {"type": "prompt", "name": "a", "template": {"file": f"{up}private.md"}})
    config = tmp_path / "config.json"
    config.write_text('{"runtime": {"complexity": {"scoring": {"enabled": true}}}}', encoding="utf-8")
    scored = CliRunner().invoke(cli, ["score", str(doc), "--json", "-c", str(config)])
    assert scored.exit_code == 1
    assert "resolves outside the project" in " ".join(scored.output.split())


@pytest.mark.parametrize("trusts", [False, True])
def test_a_score_trusts_what_a_run_trusts(cache: Path, tmp_path: Path, trusts: bool) -> None:
    params = {"url": "http://127.0.0.1:9/x", "save_to": "x.bin"}
    doc = _write(cache / "doc.yml", {"type": "tool", "name": "k", "provider": "http", "params": params})
    config = tmp_path / "config.json"
    settings = {"runtime": {"complexity": {"scoring": {"enabled": True}}}, "trust_orchestration_runtime": trusts}
    config.write_text(json.dumps(settings), encoding="utf-8")
    scored = CliRunner().invoke(cli, ["score", str(doc), "--json", "-c", str(config)])
    assert (scored.exit_code == 0) is trusts, scored.output
    assert trusts or "save_to" in scored.output
