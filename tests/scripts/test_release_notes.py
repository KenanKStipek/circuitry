"""``scripts/release-notes.py``: what a GitHub release says, within its limit."""

from __future__ import annotations

import importlib.util
from pathlib import Path
from types import ModuleType

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts" / "release-notes.py"


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("release_notes", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


release_notes = _load()

CHANGELOG = """\
# Changelog

## [Unreleased]

### Added

- not in a release yet

## [0.2.0] — 2026-12-23

What this release is about.

### Added

- a thing

### Fixed

- another thing

## [0.1.0] — 2026-05-08

First.

[Unreleased]: https://example.com/compare
[0.2.0]: https://example.com/tag
"""


def test_the_notes_are_the_versions_section_and_how_to_install_it() -> None:
    notes = release_notes.release_notes(CHANGELOG, "0.2.0")
    assert notes.startswith("What this release is about.\n\n### Added\n\n- a thing\n")
    assert "- another thing\n\n## Install\n" in notes
    assert "not in a release yet" not in notes
    assert "First." not in notes
    files = "https://github.com/KenanKStipek/circuitry/releases/download/v0.2.0"
    assert f"pipx install {files}/circuitry_cof-0.2.0-py3-none-any.whl\n" in notes
    assert f"{files}/osi-0.2.0-aarch64-apple-darwin.tar.gz" in notes
    assert "`ghcr.io/kenankstipek/electricity:0.2.0`" in notes


def test_the_notes_say_how_to_install_electricity_on_windows() -> None:
    changelog = CHANGELOG.replace("[0.2.0] —", "[0.2.0rc1] —")
    notes = release_notes.release_notes(changelog, "0.2.0rc1")
    assert "and for Windows (x86_64 and arm64)." in notes
    # The version is named: a release candidate is never the newest release.
    script = "https://raw.githubusercontent.com/KenanKStipek/circuitry/v0.2.0rc1/scripts/install.ps1"
    assert f"\n& ([scriptblock]::Create((irm {script}))) -Version 0.2.0rc1\n" in notes
    assert (SCRIPT.parent / "install.ps1").is_file()


def test_the_notes_name_what_there_is_for_each_kind_of_mac() -> None:
    notes = release_notes.release_notes(CHANGELOG, "0.2.0")
    both = "`osi` and `electricity` are single binaries for macOS (Apple silicon) and Linux"
    assert both in notes
    assert "and `electricity` also for Macs with an Intel processor and for Windows" in notes
    # osi has no archive for an Intel Mac, as the release builds them.
    release = (REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
    for job, has_intel in (("electricity-build", True), ("osi-build", False)):
        build = release.partition(f"\n  {job}:\n")[2].partition("\n\n")[0]
        assert "uses: ./.github/workflows/rust-release-build.yml" in build
        assert ("macos-intel: true" in build) is has_intel


def test_the_notes_link_to_the_studios_page() -> None:
    notes = release_notes.release_notes(CHANGELOG, "0.2.0")
    page = "https://github.com/KenanKStipek/circuitry/blob/v0.2.0/docs/studio.md"
    assert f"[how to install it]({page})" in notes
    assert (REPO_ROOT / "docs/studio.md").is_file()


def test_the_last_versions_section_ends_ahead_of_the_link_definitions() -> None:
    assert release_notes.changelog_section(CHANGELOG, "0.1.0") == "First."


def test_a_section_over_githubs_limit_gives_way_to_its_opening_and_a_link() -> None:
    entries = "\n".join(f"- change {n} " + "x" * 200 for n in range(700))
    changelog = CHANGELOG.replace("- a thing", entries)
    assert len(changelog) > release_notes.GITHUB_LIMIT
    notes = release_notes.release_notes(changelog, "0.2.0")
    assert len(notes) < release_notes.GITHUB_LIMIT
    link = "https://github.com/KenanKStipek/circuitry/blob/v0.2.0/CHANGELOG.md"
    opening = f"What this release is about.\n\nEvery change is in the [changelog]({link}).\n"
    assert notes.startswith(opening)
    assert "change 1" not in notes
    assert "## Install" in notes


def test_a_long_section_with_no_opening_is_an_error() -> None:
    changelog = CHANGELOG.replace("What this release is about.\n\n", "")
    changelog = changelog.replace("- a thing", "- " + "x" * release_notes.GITHUB_LIMIT)
    with pytest.raises(ValueError, match="says nothing ahead of its first heading"):
        release_notes.release_notes(changelog, "0.2.0")


def test_a_release_candidates_binaries_have_cargos_spelling() -> None:
    changelog = CHANGELOG.replace("[0.2.0] —", "[0.2.0rc1] —")
    notes = release_notes.release_notes(changelog, "0.2.0rc1")
    assert "/v0.2.0rc1/circuitry_cof-0.2.0rc1-py3-none-any.whl" in notes
    assert "/v0.2.0rc1/osi-0.2.0-rc.1-aarch64-apple-darwin.tar.gz" in notes


def test_a_version_without_a_section_stops_the_release(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    path = tmp_path / "CHANGELOG.md"
    path.write_text(CHANGELOG, encoding="utf-8")
    assert release_notes.main(["0.3.0", "--changelog", str(path)]) == 1
    assert "no section for 0.3.0" in capsys.readouterr().err
    assert release_notes.main(["0.2.0", "--changelog", str(path)]) == 0
    assert capsys.readouterr().out.startswith("What this release is about.")
