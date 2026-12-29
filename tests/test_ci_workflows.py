"""Rules of the workflows that a run of them can't show."""

from __future__ import annotations

from pathlib import Path

import yaml

GITHUB = Path(__file__).parents[1] / ".github"
CACHE = "./.github/actions/rust-cache"


def _steps(file: Path) -> list[dict[str, object]]:
    jobs = yaml.safe_load(file.read_text(encoding="utf-8"))["jobs"].values()
    return [step for job in jobs for step in job.get("steps", [])]


def test_every_cache_of_rust_builds_is_fetched_with_our_own_action() -> None:
    """The one of `rust-cache` by itself can have code of another commit that Cargo takes
    for this one's (#1204)."""
    used = {
        file.name: [str(step.get("uses", "")) for step in _steps(file)] for file in (GITHUB / "workflows").glob("*.yml")
    }
    assert not [name for name, uses in used.items() if any("rust-cache@" in each for each in uses)]
    assert sum(uses.count(CACHE) for uses in used.values()) >= 11


def test_the_sources_are_newer_than_the_cache() -> None:
    action = yaml.safe_load((GITHUB / "actions/rust-cache/action.yml").read_text(encoding="utf-8"))
    cache, touch = action["runs"]["steps"]
    assert "rust-cache@" in cache["uses"]
    root = GITHUB.parent
    workspaces = {file.parent.name for file in root.glob("*/Cargo.toml")}
    assert workspaces and workspaces <= set(touch["run"].split())
