"""Where a path leads, for whatever is only opened because of where it is."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest
from link_support import forbid_reading

from circuitry.core.prompt_files import (
    NotFollowed,
    followed,
    in_its_folder,
    leads_into,
    real_path,
)

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="Windows follows links itself")


@pytest.fixture
def folder(tmp_path: Path) -> Path:
    """One with a link out of it, and one that leads to itself."""
    folder = tmp_path.resolve() / "folder"
    folder.mkdir()
    (folder.parent / "private.md").write_text("mine", encoding="utf-8")
    (folder / "link").symlink_to(folder.parent / "private.md")
    (folder / "circle").symlink_to("circle")
    return folder


def test_it_follows_every_link_whether_there_is_anything_or_not(
    folder: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (folder / "in").symlink_to("a/b")
    (folder / "up").symlink_to("..")
    private = folder.parent / "private.md"
    for path, leads_to in {
        "link": private,
        "up/private.md": private,
        "up/folder/./link": private,
        "in/x.md": folder / "a" / "b" / "x.md",
        "in/../x.md": folder / "a" / "x.md",
        "nowhere/../link": private,
        "link/x": private / "x",
        ("n" * 300) + "/../link": private,
    }.items():
        assert real_path(folder / path) == followed(folder / path) == leads_to, path
    monkeypatch.chdir(folder)
    assert real_path("in//x.md") == folder / "a" / "b" / "x.md"
    assert real_path("link") == real_path(str(folder / "link")) == private


@pytest.mark.parametrize("path", ["circle/../link", "circle", "circle/x"])
def test_links_in_a_circle_lead_nowhere(folder: Path, path: str) -> None:
    with pytest.raises(NotFollowed, match=r"^Too many levels of symbolic links$"):
        real_path(folder / path)
    assert followed(folder / path) == folder / path
    assert not leads_into(folder / path, folder)


@pytest.mark.parametrize("path", ["link", "in/link", "link/../x"])
def test_a_link_that_cannot_be_read_leads_nowhere(
    folder: Path, monkeypatch: pytest.MonkeyPatch, path: str
) -> None:
    """The system opens what is behind it: it is no file of that folder."""
    (folder / "in").symlink_to(".")
    forbid_reading(folder / "link", monkeypatch)
    assert (folder / "link").read_text(encoding="utf-8") == "mine"
    with pytest.raises(NotFollowed, match=r"^Permission denied$"):
        real_path(folder / path)
    assert followed(folder / path) == folder / path.removeprefix("in/")
    assert not leads_into(folder / path, folder)


def test_it_follows_forty_links(folder: Path) -> None:
    (folder / "l0").write_text("x", encoding="utf-8")
    for number in range(1, 42):
        (folder / f"l{number}").symlink_to(f"l{number - 1}")
    assert real_path(folder / "l40") == folder / "l0"
    assert leads_into(folder / "l40", folder)
    with pytest.raises(NotFollowed):
        real_path(folder / "l41")


def test_a_path_that_comes_back_through_another_folder_does_not_lead_into_its_own(folder: Path) -> None:
    """The system follows it only where that other one is there."""
    (folder / "a" / "b").mkdir(parents=True)
    (folder / "back").symlink_to("../other/../folder/a")
    (folder / "straight").symlink_to("../folder/a")
    for path in ("a/b/x", "a/../a/b", "../folder/a", "a/b/../../../folder", "straight/b", "none/../a"):
        assert leads_into(folder / path, folder), path
    for path in ("../other/../folder/a", "back", "back/b", "a/../../other/x/../../folder/a"):
        assert real_path(folder / path).is_relative_to(folder), path
        assert not leads_into(folder / path, folder), path
    several = (folder, folder.parent / "other")
    assert real_path(folder / "back" / "b", only_in=several) == folder / "a" / "b"


def test_a_path_through_a_link_outside_does_not_lead_into_its_own(folder: Path) -> None:
    """The user can have one there or not. A link in the folder with a whole path
    goes by the way that the user has to it."""
    outside = folder.parent
    (outside / "way").symlink_to("folder")
    (outside / "whole-way").symlink_to(folder)
    (folder / "by-way").symlink_to("../way/a")
    (folder / "by-whole-way").symlink_to("../whole-way/a")
    (folder / "whole").symlink_to(outside / "way" / "a")
    (folder / "whole-then-by-way").symlink_to(outside / "way" / "by-way")
    (folder / "self").symlink_to(folder)
    for path in ("whole", "whole/b", "self/a", "self/whole/b"):
        assert leads_into(folder / path, folder), path
    ways = ("../way/a", "../whole-way/a", str(outside / "way" / "a"), "../way")
    for path in (*ways, "by-way", "by-whole-way", "whole-then-by-way", "self/../way/a"):
        assert real_path(folder / path).is_relative_to(folder), path
        assert not leads_into(folder / path, folder), path


def test_the_folder_of_an_entry_is_followed_but_not_the_entry(folder: Path) -> None:
    (folder / "sub").symlink_to("a/b")
    for path in ("link", "sub/x.yml", "../other/../folder/link"):
        name = Path(path).name
        parent = folder / "a" / "b" if path.startswith("sub") else folder
        assert in_its_folder(folder / path) == parent / name, path
