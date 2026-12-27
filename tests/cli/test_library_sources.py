"""Tests for the library source registry (`runtime.library.sources`).

Covers the zero-config regression guarantee, the folder source (with and
without a `manifest.json`), metadata derivation, source precedence, the
ambiguity warning, and source-qualified resolution.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

import pytest
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.library_sources import (
    CurationSource,
    FolderSource,
    LibraryRegistry,
    LibrarySourceError,
)
from circuitry.cli.registry import load_index
from circuitry.core.cycle_check import load_orch

runner = CliRunner()

NOT_READABLE = "(can't be read as a document)"


# ── fixtures ─────────────────────────────────────────────────────────────────


PIPELINE_YML = """\
# My local pipeline — summarises a document.
#
# Longer prose that should not end up in the description.

interface:
  inputs:
    document:
      type: string
      required: true
      description: The document to summarise.

effects:
  - type: prompt
    name: summarise
    template: "Summarise this: {{input.document}}"
"""

NO_COMMENT_YML = """\
effects:
  - type: prompt
    name: greet
    template: |
      Greet the user warmly.
      This second line is not the description.
"""

NESTED_YML = """\
# A nested orchestration.

effects:
  - type: prompt
    name: think
    template: "Think about {{topic}}."
"""


def _write_folder(root: Path, *, manifest: bool) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    (root / "my_pipeline.yml").write_text(PIPELINE_YML, encoding="utf-8")
    (root / "no_comment.yml").write_text(NO_COMMENT_YML, encoding="utf-8")
    nested = root / "nested"
    nested.mkdir(exist_ok=True)
    (nested / "deep.yml").write_text(NESTED_YML, encoding="utf-8")

    if manifest:
        (root / "manifest.json").write_text(
            json.dumps(
                {
                    "entries": [
                        {
                            "name": "my_pipeline",
                            "file": "my_pipeline.yml",
                            "category": "local",
                            "description": "Manifest-provided description.",
                            "backends": ["llm"],
                            "inputs": {
                                "document": {"type": "string", "required": True}
                            },
                        }
                    ]
                }
            ),
            encoding="utf-8",
        )
    return root


def _write_config(path: Path, sources: list[dict[str, Any]]) -> Path:
    path.write_text(
        json.dumps({"runtime": {"library": {"sources": sources}}}), encoding="utf-8"
    )
    return path


@pytest.fixture()
def folder_config(tmp_path: Path) -> Path:
    """Config with curation first, then a `local` folder source."""
    folder = _write_folder(tmp_path / "orchestrations", manifest=False)
    return _write_config(
        tmp_path / "circuitry.config.json",
        [{"type": "curation"}, {"type": "folder", "name": "local", "path": str(folder)}],
    )


# ── zero-config regression ───────────────────────────────────────────────────


def test_default_registry_is_curation_only() -> None:
    registry = LibraryRegistry.from_config(CircuitryConfig())
    assert registry.source_names == ["curation"]
    assert registry.is_multi_source is False


def test_absent_sources_key_defaults_to_curation() -> None:
    cfg = CircuitryConfig(runtime={"library": {"backend": "filesystem"}})
    assert LibraryRegistry.from_config(cfg).source_names == ["curation"]


def test_zero_config_list_json_is_unchanged() -> None:
    """`cof list --json` must be byte-identical to the pre-registry output."""
    result = runner.invoke(app, ["list", "--json"])
    assert result.exit_code == 0
    assert json.loads(result.output) == load_index()
    # No source key leaks into single-source output.
    assert all("source" not in entry for entry in json.loads(result.output))


def test_zero_config_list_has_no_source_column() -> None:
    result = runner.invoke(app, ["list"])
    assert result.exit_code == 0
    assert "Source" not in result.output


def test_zero_config_info_json_is_unchanged() -> None:
    result = runner.invoke(app, ["info", "learn/hello", "--json"])
    assert result.exit_code == 0
    data = json.loads(result.output)
    assert "source" not in data
    assert data["name"] == "learn/hello"


def test_zero_config_run_learn_hello() -> None:
    result = runner.invoke(app, ["run", "learn/hello", "--dry-run", "-e", "name=Test"])
    assert result.exit_code == 0


def test_curation_source_matches_load_index() -> None:
    entries = CurationSource().list_entries()
    assert [e.metadata for e in entries] == load_index()
    assert all(e.source == "curation" for e in entries)
    assert all(e.path is not None and e.path.exists() for e in entries)


# ── folder source: metadata derivation ───────────────────────────────────────


def test_folder_source_derives_description_from_leading_comment(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "lib", manifest=False)
    entries = {e.name: e for e in FolderSource("local", folder).list_entries()}
    assert entries["my_pipeline"].metadata["description"] == (
        "My local pipeline — summarises a document."
    )


def test_folder_source_falls_back_to_first_prompt(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "lib", manifest=False)
    entries = {e.name: e for e in FolderSource("local", folder).list_entries()}
    assert entries["no_comment"].metadata["description"] == "Greet the user warmly."


def test_folder_source_derives_inputs_from_interface(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "lib", manifest=False)
    entries = {e.name: e for e in FolderSource("local", folder).list_entries()}
    inputs = entries["my_pipeline"].metadata["inputs"]
    assert inputs == [
        {
            "name": "document",
            "type": "string",
            "required": True,
            "description": "The document to summarise.",
        }
    ]


def test_folder_source_scans_recursively(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "lib", manifest=False)
    entries = {e.name: e for e in FolderSource("local", folder).list_entries()}
    assert set(entries) == {"my_pipeline", "no_comment", "nested/deep"}
    assert entries["nested/deep"].category == "nested"


@pytest.mark.skipif(os.name == "nt", reason="Windows has no such permissions")
def test_a_link_that_cannot_be_followed_hides_no_other_entry(tmp_path: Path) -> None:
    """Wherever it comes in the order in which the system lists the folder."""
    shut, root = tmp_path / "shut", tmp_path / "library"
    shut.mkdir()
    parts = [root / f"team-{i}" / "part.yml" for i in range(12)]
    for i, part in enumerate(parts):
        part.parent.mkdir(parents=True)
        part.write_text(NO_COMMENT_YML, encoding="utf-8")
        (root / f"link-{i}.yml").symlink_to("../shut/part.yml")
    shut.chmod(0)
    try:
        found = {entry.path for entry in FolderSource("mine", root).list_entries()}
    finally:
        shut.chmod(0o700)
    assert found == set(parts)


def test_folder_source_honours_manifest(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "lib", manifest=True)
    entries = {e.name: e for e in FolderSource("local", folder).list_entries()}
    manifested = entries["my_pipeline"]
    assert manifested.metadata["description"] == "Manifest-provided description."
    assert manifested.metadata["backends"] == ["llm"]
    assert manifested.category == "local"
    # Files absent from the manifest still get derived metadata.
    assert entries["no_comment"].metadata["description"] == "Greet the user warmly."


def test_folder_source_resolves_by_bare_and_nested_name(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "lib", manifest=False)
    source = FolderSource("local", folder)
    assert source.resolve("my_pipeline") == folder / "my_pipeline.yml"
    assert source.resolve("nested/deep") == folder / "nested" / "deep.yml"
    # Last-segment match for a nested entry.
    assert source.resolve("deep") == folder / "nested" / "deep.yml"
    assert source.resolve("does_not_exist") is None


#: A file that a folder can have beside its documents, and what a listing says of it.
ODD_FILES = {
    "effects: 5": "",
    "effects: true": "",
    'effects: [{template: "\\ud800"}]': "?",
    "interface: {inputs: {day: {default: 2024-01-01}}}": "",
    "interface: {inputs: {? 2024-01-01 : {default: 1}}}": "",
    "interface: {inputs: {a: &a {b: *a}}}": "",
    'a: !!int ""': NOT_READABLE,
    "day: 2024-02-30": NOT_READABLE,
    "a: [": NOT_READABLE,
    "[" * 10_000: NOT_READABLE,
    "just a text": NOT_READABLE,
    b"\xff\xfe": NOT_READABLE,
}


@pytest.mark.parametrize("text", ODD_FILES, ids=lambda text: str(text[:40]))
def test_an_odd_file_takes_no_library_away(folder_config: Path, text: str | bytes) -> None:
    odd = folder_config.parent / "orchestrations" / "odd.yml"
    odd.write_bytes(text if isinstance(text, bytes) else text.encode())
    source = FolderSource("local", odd.parent)
    assert source.resolve("my_pipeline") == odd.with_name("my_pipeline.yml")
    assert {e.name: e.metadata["description"] for e in source.list_entries()}["odd"] == ODD_FILES[text]
    config = ("-c", str(folder_config))
    listed = runner.invoke(app, ["list", "--json", *config])
    assert listed.exit_code == 0, listed.output
    assert {"odd", "my_pipeline"} <= {entry["name"] for entry in json.loads(listed.output)}
    for command in (["list"], ["info", "my_pipeline"], ["doctor"]):
        result = runner.invoke(app, [*command, *config])
        assert result.exception is None or isinstance(result.exception, SystemExit), command
    # Named by a document, it is one that a check has nothing to say about.
    assert isinstance(load_orch(odd), dict)


@pytest.mark.parametrize("backends", [None, 5])
def test_a_manifest_with_odd_backends_can_be_listed(folder_config: Path, backends: object) -> None:
    manifest = {"entries": [{"file": "my_pipeline.yml", "backends": backends}]}
    file = folder_config.parent / "orchestrations" / "manifest.json"
    file.write_text(json.dumps(manifest), encoding="utf-8")
    assert runner.invoke(app, ["list", "-c", str(folder_config)]).exit_code == 0
    file.write_text("[" * 100_000, encoding="utf-8")
    assert runner.invoke(app, ["list", "-c", str(folder_config)]).exit_code == 0


def test_folder_source_missing_directory_is_empty(tmp_path: Path) -> None:
    source = FolderSource("local", tmp_path / "nope")
    assert source.list_entries() == []
    assert source.resolve("anything") is None


def test_folder_source_refresh_picks_up_new_files(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "lib", manifest=False)
    source = FolderSource("local", folder)
    assert source.resolve("late_addition") is None
    (folder / "late_addition.yml").write_text(NO_COMMENT_YML, encoding="utf-8")
    source.refresh()
    assert source.resolve("late_addition") == folder / "late_addition.yml"


# ── precedence, ambiguity, qualified refs ────────────────────────────────────


def _dual_folder_registry(tmp_path: Path) -> tuple[LibraryRegistry, Path, Path]:
    alpha = tmp_path / "alpha"
    beta = tmp_path / "beta"
    alpha.mkdir()
    beta.mkdir()
    (alpha / "dup.yml").write_text("# Alpha copy.\n\n" + NO_COMMENT_YML, encoding="utf-8")
    (beta / "dup.yml").write_text("# Beta copy.\n\n" + NO_COMMENT_YML, encoding="utf-8")
    (beta / "beta_only.yml").write_text(NO_COMMENT_YML, encoding="utf-8")
    cfg = CircuitryConfig(
        runtime={
            "library": {
                "sources": [
                    {"type": "folder", "name": "alpha", "path": str(alpha)},
                    {"type": "folder", "name": "beta", "path": str(beta)},
                ]
            }
        }
    )
    return (LibraryRegistry.from_config(cfg), alpha, beta)


def test_precedence_first_source_wins(tmp_path: Path) -> None:
    registry, alpha, _ = _dual_folder_registry(tmp_path)
    resolution = registry.resolve("dup")
    assert resolution is not None
    assert resolution.entry.source == "alpha"
    assert resolution.path == alpha / "dup.yml"


def test_ambiguity_is_reported(tmp_path: Path) -> None:
    registry, _, _ = _dual_folder_registry(tmp_path)
    resolution = registry.resolve("dup")
    assert resolution is not None
    assert resolution.is_ambiguous
    assert resolution.ambiguous_sources == ["beta"]
    warning = resolution.ambiguity_warning("dup")
    assert "alpha:dup" in warning and "beta:dup" in warning


def test_unambiguous_name_has_no_warning(tmp_path: Path) -> None:
    registry, _, _ = _dual_folder_registry(tmp_path)
    resolution = registry.resolve("beta_only")
    assert resolution is not None
    assert not resolution.is_ambiguous


def test_source_qualified_ref_bypasses_precedence(tmp_path: Path) -> None:
    registry, _, beta = _dual_folder_registry(tmp_path)
    resolution = registry.resolve("beta:dup")
    assert resolution is not None
    assert resolution.entry.source == "beta"
    assert resolution.path == beta / "dup.yml"
    assert not resolution.is_ambiguous


def test_qualified_ref_for_unknown_source_is_not_split(tmp_path: Path) -> None:
    registry, _, _ = _dual_folder_registry(tmp_path)
    assert registry.split_ref("gamma:dup") == (None, "gamma:dup")
    assert registry.resolve("gamma:dup") is None
    # A colon that isn't a configured source name stays part of the name.
    assert registry.split_ref("C:/tmp/x.yml") == (None, "C:/tmp/x.yml")


def test_list_entries_filtered_by_source(tmp_path: Path) -> None:
    registry, _, _ = _dual_folder_registry(tmp_path)
    names = [e.name for e in registry.list_entries(source="beta")]
    assert sorted(names) == ["beta_only", "dup"]


# ── config validation ────────────────────────────────────────────────────────


def test_unknown_source_type_is_rejected() -> None:
    cfg = CircuitryConfig(runtime={"library": {"sources": [{"type": "gopher"}]}})
    with pytest.raises(LibrarySourceError, match="Unknown library source type"):
        LibraryRegistry.from_config(cfg)


def test_folder_source_requires_path() -> None:
    cfg = CircuitryConfig(runtime={"library": {"sources": [{"type": "folder"}]}})
    with pytest.raises(LibrarySourceError, match="requires a 'path'"):
        LibraryRegistry.from_config(cfg)


def test_source_requires_type() -> None:
    cfg = CircuitryConfig(runtime={"library": {"sources": [{"name": "x"}]}})
    with pytest.raises(LibrarySourceError, match="missing required field 'type'"):
        LibraryRegistry.from_config(cfg)


def test_empty_sources_list_is_rejected() -> None:
    cfg = CircuitryConfig(runtime={"library": {"sources": []}})
    with pytest.raises(LibrarySourceError, match="non-empty list"):
        LibraryRegistry.from_config(cfg)


def test_folder_source_name_defaults_to_directory_name(tmp_path: Path) -> None:
    folder = _write_folder(tmp_path / "my_lib", manifest=False)
    cfg = CircuitryConfig(
        runtime={"library": {"sources": [{"type": "folder", "path": str(folder)}]}}
    )
    assert LibraryRegistry.from_config(cfg).source_names == ["my_lib"]


# ── CLI aggregation ──────────────────────────────────────────────────────────


def test_cli_list_aggregates_sources(folder_config: Path) -> None:
    result = runner.invoke(app, ["list", "--json", "-c", str(folder_config)])
    assert result.exit_code == 0
    data = json.loads(result.output)
    sources = {entry["source"] for entry in data}
    assert sources == {"curation", "local"}
    assert "my_pipeline" in [e["name"] for e in data]


def test_cli_list_shows_source_column_when_multi_source(folder_config: Path) -> None:
    result = runner.invoke(app, ["list", "-c", str(folder_config)])
    assert result.exit_code == 0
    assert "Source" in result.output


def test_cli_list_source_filter(folder_config: Path) -> None:
    result = runner.invoke(
        app, ["list", "--json", "--source", "local", "-c", str(folder_config)]
    )
    assert result.exit_code == 0
    data = json.loads(result.output)
    assert {e["source"] for e in data} == {"local"}
    assert sorted(e["name"] for e in data) == ["my_pipeline", "nested/deep", "no_comment"]


def test_cli_list_unknown_source(folder_config: Path) -> None:
    result = runner.invoke(app, ["list", "--source", "nope", "-c", str(folder_config)])
    assert result.exit_code == 1
    assert "Unknown library source" in result.output


def test_cli_info_folder_entry(folder_config: Path) -> None:
    result = runner.invoke(
        app, ["info", "local:my_pipeline", "--json", "-c", str(folder_config)]
    )
    assert result.exit_code == 0
    data = json.loads(result.output)
    assert data["source"] == "local"
    assert data["description"] == "My local pipeline — summarises a document."


def test_cli_run_folder_entry(folder_config: Path) -> None:
    result = runner.invoke(
        app,
        [
            "run",
            "local:my_pipeline",
            "--dry-run",
            "-e",
            "document=hello",
            "-c",
            str(folder_config),
        ],
    )
    assert result.exit_code == 0


def test_cli_run_bare_folder_name(folder_config: Path) -> None:
    result = runner.invoke(
        app,
        ["run", "my_pipeline", "--dry-run", "-e", "document=hello", "-c", str(folder_config)],
    )
    assert result.exit_code == 0


def test_cli_eject_folder_entry(folder_config: Path, tmp_path: Path) -> None:
    dest = tmp_path / "ejected.yml"
    result = runner.invoke(
        app,
        ["eject", "local:my_pipeline", "--out", str(dest), "-c", str(folder_config)],
    )
    assert result.exit_code == 0
    assert "effects:" in dest.read_text(encoding="utf-8")


def test_an_entry_of_a_library_is_ejected_under_the_name_it_shows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Not to its path in there, which another program can take up here."""
    shelf, here = tmp_path / "shelf", tmp_path / "here"
    here.mkdir()
    entries = {
        ".github/workflows/x.yml": "tools/summarize",
        "a.yml": "../../-up; rm x",
        "b.yaml": "..",
    }
    for file in entries:
        (shelf / file).parent.mkdir(parents=True, exist_ok=True)
        (shelf / file).write_text("effects: []", encoding="utf-8")
    named = [{"file": file, "name": name} for file, name in entries.items()]
    (shelf / "manifest.json").write_text(json.dumps({"entries": named}), encoding="utf-8")
    cfg = _write_config(
        tmp_path / "config.json", [{"type": "folder", "name": "theirs", "path": str(shelf)}]
    )
    monkeypatch.chdir(here)
    for name in entries.values():
        shown = name.rpartition("/")[2]
        result = runner.invoke(app, ["eject", f"theirs:{shown}", "-c", str(cfg)])
        assert result.exit_code == 0, result.output
        assert "Somebody else wrote it" in result.output
    found = sorted(path.relative_to(here).as_posix() for path in here.rglob("*"))
    assert found == ["orchestration.yaml", "summarize.yml", "up_rm_x.yml"]
    result = runner.invoke(app, ["eject", "learn/hello"])
    assert (here / "learn" / "hello.yml").exists()
    assert "Somebody else" not in result.output


def test_cli_warns_on_ambiguous_bare_name(tmp_path: Path) -> None:
    alpha = tmp_path / "alpha"
    beta = tmp_path / "beta"
    alpha.mkdir()
    beta.mkdir()
    (alpha / "dup.yml").write_text(NO_COMMENT_YML, encoding="utf-8")
    (beta / "dup.yml").write_text(NO_COMMENT_YML, encoding="utf-8")
    cfg = _write_config(
        tmp_path / "config.json",
        [
            {"type": "folder", "name": "alpha", "path": str(alpha)},
            {"type": "folder", "name": "beta", "path": str(beta)},
        ],
    )

    result = runner.invoke(app, ["info", "dup", "-c", str(cfg)])
    assert result.exit_code == 0
    assert "matched multiple sources" in result.output.replace("\n", " ")


def test_cli_malformed_sources_is_a_clean_error(tmp_path: Path) -> None:
    cfg = _write_config(tmp_path / "config.json", [{"type": "nope"}])
    result = runner.invoke(app, ["list", "-c", str(cfg)])
    assert result.exit_code == 1
    assert "Unknown library source type" in result.output.replace("\n", " ")


# ── is_cache_path (#337) ───────────────────────────────────────────────────────────────────


class _FakeRefreshableSource:
    """A minimal refreshable `LibrarySource` with a cache directory, like
    the real `github` one."""

    REFRESHABLE = True

    def __init__(self, name: str, cache_dir: Path) -> None:
        self.name = name
        self.cache_dir = cache_dir

    def list_entries(self) -> list[Any]:
        return []

    def resolve(self, ref: str) -> Path | None:
        return None


def test_is_cache_path_true_inside_a_refreshable_sources_cache_dir(tmp_path: Path) -> None:
    cache_dir = tmp_path / "cache" / "hub"
    doc = cache_dir / "sha123" / "pipeline.yml"
    doc.parent.mkdir(parents=True)
    doc.write_text("effects: []\n", encoding="utf-8")
    registry = LibraryRegistry([_FakeRefreshableSource("hub", cache_dir)])

    assert registry.is_cache_path(doc) is True


def test_is_cache_path_follows_symlinks(tmp_path: Path) -> None:
    cache_dir = tmp_path / "cache" / "hub"
    doc = cache_dir / "sha123" / "pipeline.yml"
    doc.parent.mkdir(parents=True)
    doc.write_text("effects: []\n", encoding="utf-8")
    link = tmp_path / "link.yml"
    link.symlink_to(doc)
    registry = LibraryRegistry([_FakeRefreshableSource("hub", cache_dir)])

    assert registry.is_cache_path(link) is True


def test_is_cache_path_false_outside_any_cache_dir(tmp_path: Path) -> None:
    cache_dir = tmp_path / "cache" / "hub"
    cache_dir.mkdir(parents=True)
    outside = tmp_path / "elsewhere.yml"
    outside.write_text("effects: []\n", encoding="utf-8")
    registry = LibraryRegistry([_FakeRefreshableSource("hub", cache_dir)])

    assert registry.is_cache_path(outside) is False


def test_is_cache_path_false_for_a_non_refreshable_source(tmp_path: Path) -> None:
    """A `folder`/`curation` source is already on the user's own disk or
    bundled with Circuitry — only a `REFRESHABLE` source's cache counts."""
    folder = tmp_path / "local"
    doc = folder / "pipeline.yml"
    doc.parent.mkdir(parents=True)
    doc.write_text("effects: []\n", encoding="utf-8")
    registry = LibraryRegistry([FolderSource(name="local", path=folder)])

    assert registry.is_cache_path(doc) is False


def test_is_cache_path_false_when_no_sources_configured() -> None:
    assert LibraryRegistry([]).is_cache_path(Path("/tmp/anything.yml")) is False


def test_is_cache_path_true_for_a_case_altered_spelling_of_the_same_cache_dir(
    tmp_path: Path,
) -> None:
    """Issue #337: the check must compare directory *identity*,
    not path strings — `Path.resolve()` follows symlinks but does not fix
    letter case, so on a case-insensitive filesystem (macOS's default) a
    caller must not be able to skip the gate by spelling the same cache
    path with different case."""
    cache_dir = tmp_path / "cache" / "hub"
    doc = cache_dir / "sha123" / "pipeline.yml"
    doc.parent.mkdir(parents=True)
    doc.write_text("effects: []\n", encoding="utf-8")

    altered = tmp_path / "CACHE" / "HUB" / "sha123" / "pipeline.yml"
    if not altered.is_file():
        pytest.skip("filesystem is case-sensitive")

    registry = LibraryRegistry([_FakeRefreshableSource("hub", cache_dir)])

    assert registry.is_cache_path(altered) is True


def test_is_cache_path_true_under_the_shared_cache_root_even_when_unconfigured(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A `github` source's cache under the one cache root every such source
    shares counts even when no source in *this* registry names it — a
    one-off `-c` config, a project config the caller's working directory
    doesn't pick up, or a source since removed from config must not un-gate
    content it already fetched (#337)."""
    cache_root = tmp_path / "shared-cache-root"
    monkeypatch.setenv("CIRCUITRY_CACHE_DIR", str(cache_root))
    doc = cache_root / "hub" / "sha123" / "pipeline.yml"
    doc.parent.mkdir(parents=True)
    doc.write_text("effects: []\n", encoding="utf-8")

    assert LibraryRegistry([]).is_cache_path(doc) is True
