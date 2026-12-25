"""Tests for the tool-plugin capability tags (#275)."""

from __future__ import annotations

from pathlib import Path

import pytest

from circuitry.cli.allowlist import document_capabilities
from circuitry.plugins.capabilities import (
    CAPABILITIES,
    ENV,
    FS_READ,
    FS_WRITE,
    NETWORK,
    NO_CAPABILITIES,
    PLUGIN_CAPABILITIES,
    PYTHON_EVAL,
    SHELL,
    capabilities_of,
    image_capabilities,
    prompt_capabilities,
    tool_capabilities,
)
from circuitry.plugins.factory import PLUGIN_REGISTRY


def test_every_tagged_plugin_is_a_real_registry_name() -> None:
    """The tag table can only drift by naming something that doesn't exist."""
    assert set(PLUGIN_CAPABILITIES) <= set(PLUGIN_REGISTRY)


def test_every_plugin_registry_entry_is_classified() -> None:
    """Every registry name is in exactly one of PLUGIN_CAPABILITIES (needs
    something) or NO_CAPABILITIES (needs nothing, on purpose) — so a plugin
    nobody classified yet fails CI instead of silently needing no consent.
    """
    tagged = set(PLUGIN_CAPABILITIES)
    untagged = set(NO_CAPABILITIES)
    assert tagged.isdisjoint(untagged), tagged & untagged
    registry = set(PLUGIN_REGISTRY)
    assert registry == tagged | untagged, (
        f"unclassified: {registry - tagged - untagged}; "
        f"classified but no longer registered: {(tagged | untagged) - registry}"
    )


def test_every_tag_is_a_known_capability() -> None:
    for name, caps in PLUGIN_CAPABILITIES.items():
        assert caps, f"{name}: tagged with an empty set (omit it instead)"
        assert caps <= set(CAPABILITIES), f"{name}: unknown capability in {caps}"


def test_shell_and_python_eval_plugins_are_tagged() -> None:
    assert capabilities_of("shell") == {SHELL}
    assert capabilities_of("python_eval") == {PYTHON_EVAL}


def test_fs_plugin_is_tagged_fs_write() -> None:
    assert capabilities_of("fs") == {FS_WRITE}


def test_http_family_is_tagged_network() -> None:
    for name in ("http", "web_fetch", "webhook", "web_search"):
        assert capabilities_of(name) == {NETWORK}, name


def test_a_plugin_can_carry_more_than_one_capability() -> None:
    assert capabilities_of("git") == {SHELL, NETWORK}
    assert capabilities_of("ffmpeg") == {SHELL}


def test_benign_local_compute_plugins_need_nothing() -> None:
    for name in ("math", "regex", "json", "clock", "hash", "uuid"):
        assert capabilities_of(name) == frozenset(), name


def test_unrecognized_name_needs_nothing() -> None:
    assert capabilities_of("not-a-real-plugin") == frozenset()
    assert capabilities_of("") == frozenset()


def test_name_matching_is_case_and_whitespace_insensitive() -> None:
    assert capabilities_of(" SHELL ") == {SHELL}


def test_what_reads_this_machine_needs_something() -> None:
    assert capabilities_of("env_vars") == {ENV}
    assert capabilities_of("pdf_extract") == {FS_READ}


def test_what_downloads_a_model_needs_the_network() -> None:
    assert capabilities_of("embed") == capabilities_of("rerank") == {NETWORK}
    # A vector store can hold Python for chromadb to run as it opens it.
    assert capabilities_of("vector_search") == {PYTHON_EVAL, FS_WRITE, NETWORK}


@pytest.mark.parametrize("name", ["embed", "rerank"])
def test_a_model_beside_the_params_counts_like_one_in_them(name: str) -> None:
    folder, by_name = "./m", "org/model"
    for effect, needs in (
        ({"model": folder}, {NETWORK, PYTHON_EVAL}),
        ({"model": folder, "params": {"input": "x"}}, {NETWORK, PYTHON_EVAL}),
        ({"model": by_name, "params": {"model": folder}}, {NETWORK, PYTHON_EVAL}),
        # The tool never sees the one beside them here.
        ({"model": folder, "params": {"model": by_name}}, {NETWORK}),
        ({"model": by_name, "params": "{{x}}"}, {NETWORK}),
    ):
        doc = {"effects": [{"type": "tool", "name": "t", "provider": name, **effect}]}
        assert document_capabilities(doc) == needs, effect


@pytest.mark.parametrize("name", ["embed", "rerank"])
def test_a_model_from_a_folder_can_bring_code(
    name: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    for by_name in ({}, None, {"model": None}, {"model": "all-MiniLM-L6-v2"}, {"model": "org/model"}):
        assert tool_capabilities(name, by_name) == {NETWORK}, by_name
    for path in ("./m", "../m", str(tmp_path / "m")):
        assert tool_capabilities(name, {"model": path}) == {NETWORK, PYTHON_EVAL}, path
    # What can't be a model's name isn't looked for, or whoever wrote it could
    # ask about any file.
    for path in ("a/b/c", "a/../../b", "a/", "/a", "~/m", "C:\\m", "a b", "org/.m", "é"):
        assert tool_capabilities(name, {"model": path}) == {NETWORK, PYTHON_EVAL}, path
    # A name that is a folder here is that folder to the loader.
    (tmp_path / "org" / "model").mkdir(parents=True)
    assert tool_capabilities(name, {"model": "org/model"}) == {NETWORK, PYTHON_EVAL}
    # What a template renders to is looked at when the tool runs.
    assert tool_capabilities(name, {"model": "{{input.model}}"}) == {NETWORK}
    assert tool_capabilities(name, {"model": "org/model"}, final=True) == {NETWORK, PYTHON_EVAL}


@pytest.mark.parametrize("name", ["csv", "xml", "html_extract", "hash"])
def test_a_tool_that_can_read_a_file_needs_it_only_when_it_does(name: str) -> None:
    for text in ({}, {"input": "a"}, {"from_path": False}, {"from_path": "no"}, None, "{{x}}"):
        assert tool_capabilities(name, text) == frozenset(), text
    for file in ({"from_path": True}, {"from_path": "{{input.x}}"}, {"from_path": {"from": "input.x"}}):
        assert tool_capabilities(f" {name.upper()} ", file) == {FS_READ}, file
    assert tool_capabilities(name, {"from_path": False}, overlaid=True) == {FS_READ}


@pytest.mark.parametrize(
    ("params", "reads"),
    [
        ({"path": "a.txt"}, False),
        ({"mode": "list"}, False),
        ({"mode": "put", "content": "x"}, False),
        ({"mode": "PUT", "path": "a.txt"}, True),
        ({"mode": "{{input.mode}}", "path": "a.txt"}, True),
        ({"mode": {"from": "input.mode"}, "path": "a.txt"}, True),
    ],
)
def test_an_s3_upload_of_a_file_reads_it(params: dict[str, object], reads: bool) -> None:
    assert tool_capabilities("s3", params) == ({NETWORK, FS_READ} if reads else {NETWORK})


def test_a_feed_or_a_picture_from_disk_is_a_file() -> None:
    assert tool_capabilities("rss", {"url": "https://example.com/feed"}) == {NETWORK}
    assert tool_capabilities("rss", {"url": "/home/me/feed.xml"}) == {NETWORK, FS_READ}
    assert tool_capabilities("comfyui", {"prompt": "x"}) == {NETWORK}
    assert tool_capabilities("comfyui", {"reference_image": "a.png"}) == {NETWORK, FS_READ}


@pytest.mark.parametrize("name", ["playwright", "screenshot", "rss"])
def test_a_brace_in_the_final_address_hides_nothing(name: str) -> None:
    page = {"url": "file:///etc/hosts#{{"}
    assert FS_READ not in tool_capabilities(name, page)
    assert FS_READ in tool_capabilities(name, page, final=True)


@pytest.mark.parametrize(
    ("effect", "needed"),
    [
        ({"params": {"temperature": 0.2, "top_k": 4, "stop": ["a"], "think": False}}, set()),
        ({"params": {"response_format": {"$schema": "https://json-schema.org/draft/2020-12/schema"}}}, set()),
        ({"params": {"response_format": {"$ref": "https://example.com/a"}}}, {NETWORK}),
        ({"params": {"enable_search": 1}}, {NETWORK}),
        ({"params": {"enable_search": None}}, set()),
        ({"assets": [{"kind": "audio", "ref": "https://example.com/a.mp3"}]}, set()),
        ({"assets": [{"kind": "image", "ref": "https://example.com/a.png"}]}, {NETWORK}),
    ],
)
def test_what_a_prompt_asks_of_the_provider(effect: dict, needed: set[str]) -> None:
    assert prompt_capabilities(effect) == needed


def test_a_page_opened_from_disk_is_a_file() -> None:
    for url, reads in (
        ("https://example.com", False),
        (" HTTP://example.com", False),
        ("{{input.url}}", False),  # checked when it is known
        ("file:///etc/hosts", True),
    ):
        needed = tool_capabilities("playwright", {"url": url})
        assert needed == ({NETWORK, FS_READ} if reads else {NETWORK}), url


@pytest.mark.parametrize(
    ("ref", "needed"),
    [
        ("https://example.com/{{input.name}}.png", {NETWORK}),
        (" http://example.com/a.png", {NETWORK}),
        ("./a.png", {FS_READ}),
        ("~/{{input.name}}.png", {FS_READ}),
        ("{{input.image}}", {FS_READ, NETWORK}),
        ("", set()),
        (None, set()),
    ],
)
def test_an_image_needs_what_fetching_it_takes(ref: object, needed: set[str]) -> None:
    assert image_capabilities(ref) == needed
