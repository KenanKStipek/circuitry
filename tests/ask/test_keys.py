"""What a terminal sends as the keys of a form (``ask/keys.py``), and how one is drawn
on it (``ask/screen.py``). ``keys.json`` holds both engines to the same keys."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

import pytest

from circuitry.ask.drawn import Key
from circuitry.ask.keys import Keys
from circuitry.ask.screen import Colors, Screen, is_drawable

CASES = json.loads((Path(__file__).parent / "keys.json").read_text(encoding="utf-8"))
LINE = [("Title", "accent"), (" and ", "plain"), ("a field", "field")]


def told(keys: list[Key]) -> list[str]:
    return [f"{key.name} {key.text}" if key.name in ("text", "paste", "background") else key.name for key in keys]


@pytest.mark.parametrize("case", CASES, ids=[case["what"] for case in CASES])
def test_keys_are_what_was_sent(case: dict[str, Any]) -> None:
    keys = Keys()
    found = [key for sent in case["sent"] for key in keys.take(sent.encode())]
    assert told(found + keys.nothing_follows()) == case["keys"]


@pytest.mark.parametrize("case", CASES, ids=[case["what"] for case in CASES])
def test_keys_can_come_byte_by_byte(case: dict[str, Any]) -> None:
    keys = Keys()
    sent = "".join(case["sent"]).encode()
    found = told([key for at in range(len(sent)) for key in keys.take(sent[at : at + 1])] + keys.nothing_follows())
    if case["what"] == "a paste without its marks":
        assert found == [f"text {char}" for char in case["sent"][0]]
    else:
        assert found == case["keys"]


def test_what_is_no_text_does_no_harm() -> None:
    assert told(Keys().take(b"a\xff\xfeb")) == ["text a", "text �", "text �", "text b"]


def test_colors_are_those_that_the_terminal_has() -> None:
    assert Colors({}).of(LINE) == "\x1b[1;35mTitle\x1b[0m and \x1b[4ma field\x1b[0m"
    assert Colors({"NO_COLOR": "1", "COLORTERM": "truecolor"}).of(LINE) == (
        "\x1b[1mTitle\x1b[0m and \x1b[4ma field\x1b[0m"
    )
    assert not Colors({"NO_COLOR": "1", "COLORTERM": "truecolor"}).asks_for_background


@pytest.mark.parametrize(
    ("background", "color"),
    [
        ("rgb:1e1e/1e1e/2e2e", "38;2;203;166;247"),
        ("rgb:ff/ff/ff", "38;2;136;57;239"),
        # Said wrongly: the terminal's own colours fit any background.
        ("rgb:ff/ff", "35"),
        ("rgb:/x/", "35"),
        ("#ffffff", "35"),
    ],
)
def test_all_colors_come_once_the_background_is_known(background: str, color: str) -> None:
    colors = Colors({"COLORTERM": "truecolor"})
    assert colors.asks_for_background
    assert "1;35m" in colors.of(LINE)
    colors.on(background)
    assert f"\x1b[1;{color}mTitle" in colors.of(LINE)


@pytest.mark.skipif(os.name == "nt", reason="it needs the terminals of a Unix")
@pytest.mark.parametrize(
    ("size", "environ", "expected"),
    [
        ((60, 16), {"TERM": "xterm"}, True),
        ((59, 16), {"TERM": "xterm"}, False),
        ((60, 15), {"TERM": "xterm"}, False),
        ((0, 0), {"TERM": "xterm"}, False),
        ((100, 40), {"TERM": "dumb"}, False),
        ((100, 40), {}, False),
        ((100, 40), {"TERM": "xterm", "CIRCUITRY_FORMS": " Plain"}, False),
        ((100, 40), {"TERM": "xterm", "CIRCUITRY_FORMS": ""}, True),
    ],
)
def test_a_form_is_drawn_where_there_is_room_and_it_is_wanted(
    size: tuple[int, int], environ: dict[str, str], expected: bool
) -> None:
    import fcntl
    import pty
    import struct
    import termios

    ours, theirs = pty.openpty()
    try:
        fcntl.ioctl(ours, termios.TIOCSWINSZ, struct.pack("HHHH", size[1], size[0], 0, 0))
        assert is_drawable(theirs, environ) is expected
    finally:
        os.close(ours)
        os.close(theirs)


def test_a_file_is_no_terminal(tmp_path: Path) -> None:
    with open(tmp_path / "file", "w", encoding="utf-8") as file:
        assert not is_drawable(file.fileno(), {"TERM": "xterm"})


@pytest.mark.skipif(os.name == "nt", reason="it needs the terminals of a Unix")
def test_a_screen_that_is_over_takes_and_draws_nothing() -> None:
    """A signal can come between two calls of whoever draws. Nobody reads what is
    written meanwhile, and nothing waits for that."""
    import pty
    import termios

    def settings() -> list[Any]:
        found = termios.tcgetattr(theirs)
        # macOS notes there that it reads again what was typed before.
        found[3] &= ~termios.PENDIN
        return found

    def everything() -> bytes:
        """What was written until now. Linux gives it in parts, and later."""
        os.write(theirs, b"|")
        seen = b""
        while not seen.endswith(b"|"):
            seen += os.read(ours, 65536)
        return seen[:-1]

    ours, theirs = pty.openpty()
    try:
        before = settings()
        screen = Screen(theirs, theirs)
        screen.take()
        assert settings() != before
        screen.put_back_at_the_end()
        assert settings() == before
        assert everything()
        screen.take()
        screen.draw(["a form"], is_whole=True)
        screen.write("more")
        assert settings() == before
        assert everything() == b""
    finally:
        os.close(ours)
        os.close(theirs)
