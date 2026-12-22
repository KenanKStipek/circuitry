"""osi's design galleries hold the frames in `oscilloscope/design/frames/`, each once under its own name."""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

OSCILLOSCOPE = Path(__file__).resolve().parent.parent / "oscilloscope"
SCRIPT = OSCILLOSCOPE / "scripts" / "build_galleries.py"
FRAMES = OSCILLOSCOPE / "design" / "frames"
THEMES = ["catppuccin-mocha", "gruvbox-dark", "solarized-light"]


def _check(script: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run([sys.executable, str(script), "--check"], capture_output=True, text=True, check=False)


def test_the_galleries_are_what_the_frames_give() -> None:
    result = _check(SCRIPT)
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize(("gallery", "pattern"), [("gallery.html", "*--187x61.mock"), ("gallery-states.html", "*.mock")])
def test_a_gallery_shows_each_frame_once_under_its_own_name(gallery: str, pattern: str) -> None:
    page = (OSCILLOSCOPE / "design" / gallery).read_text(encoding="utf-8")
    data = json.loads(re.search(r'id="data">(.*?)</script>', page, re.DOTALL)[1])
    drawings = dict(re.findall(r'<template id="s(\d+)">(.*?)</template>', page, re.DOTALL))
    names = sorted(path.name for path in FRAMES.glob(pattern))
    for theme in THEMES:
        shown = [frame for frame in data["frames"] if frame["t"] == theme]
        assert [f"{f['v']}--{f['s']}--{f['z']}.mock" for f in shown] == names
        assert [f"{f['v']} / {f['s']} / {f['z']}<" in drawings[str(f["svg"])] for f in shown] == [True] * len(names)
    assert len(drawings) == len(data["text"]) == len(names)
    for name, text in zip(names, data["text"], strict=True):
        body = [row for row in (FRAMES / name).read_text(encoding="utf-8").splitlines() if not row.startswith("#!")]
        plain = [re.sub(r"(\{\{|\}\})|\{[^{}]*\}", lambda m: (m[1] or "")[:1], row).rstrip() for row in body]
        expected = "\n".join(plain)
        assert text.rstrip("\n") == expected.rstrip("\n"), name


def test_a_removed_frame_makes_both_galleries_stale(tmp_path: Path) -> None:
    shutil.copytree(OSCILLOSCOPE / "design", tmp_path / "design", ignore=shutil.ignore_patterns("fixtures", "*.png"))
    (tmp_path / "scripts").mkdir()
    script = Path(shutil.copy(SCRIPT, tmp_path / "scripts"))
    (tmp_path / "design" / "frames" / "flow--check--187x61.mock").unlink()
    result = _check(script)
    assert result.returncode == 1
    assert "gallery.html" in result.stderr and "gallery-states.html" in result.stderr
