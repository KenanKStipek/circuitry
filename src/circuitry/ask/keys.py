"""What a terminal sends while somebody types, as the keys of a drawn form.

:class:`Keys` takes the bytes as they come, in pieces of any size, and does no input
itself. electricity has a port in ``electricity-ask/src/keys.rs``;
``tests/ask/keys.json`` holds both to the same keys.
"""

from __future__ import annotations

import codecs
import re

from .drawn import Key

#: More characters than this at once weren't typed one by one.
_TYPED_AT_ONCE = 16
_PASTE_ENDS = "\x1b[201~"

#: ``ctrl+z`` and ``background`` (its text is the colour) are for whoever has the
#: terminal, not for the form.
_CONTROLS = {
    "\r": "enter", "\n": "newline", "\t": "tab", "\x7f": "backspace", "\x08": "backspace",
    "\x01": "home", "\x02": "left", "\x04": "delete", "\x05": "end", "\x06": "right", "\x07": "ctrl+g",
    "\x0e": "down", "\x10": "up", "\x15": "delete-line", "\x17": "delete-word", "\x1a": "ctrl+z",
}  # fmt: skip
#: After an escape.
_ALT = {
    "\r": "newline", "\n": "newline", "\x7f": "delete-word", "\x08": "delete-word",
    "b": "word-left", "f": "word-right",
}  # fmt: skip
_FINAL = {"A": "up", "B": "down", "C": "right", "D": "left", "H": "home", "F": "end", "Z": "shift+tab"}
_NUMBERED = {
    "1": "home", "7": "home", "4": "end", "8": "end", "3": "delete", "5": "page-up", "6": "page-down",
}  # fmt: skip
#: Arrows with a modifier: 3 is alt, 5 is ctrl.
_MODIFIED = {
    ("3", "A"): "alt+up", ("3", "B"): "alt+down", ("3", "C"): "word-right", ("3", "D"): "word-left",
    ("5", "C"): "word-right", ("5", "D"): "word-left",
}  # fmt: skip

_SEQUENCE = re.compile(r"\x1b(\x1b?)(?:\[([0-?]*)[ -/]*([@-~])|O([ -~]))")
_TELLS = re.compile(r"\x1b\]([^\x07\x1b]*)(?:\x07|\x1b\\)")
#: The beginning of one of these.
_BEGUN = re.compile(r"\x1b(\x1b?(\[[0-?]*[ -/]*|O)?|\][^\x07\x1b]*\x1b?)")


class Keys:
    def __init__(self) -> None:
        self._decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self._left = ""
        #: What was pasted so far, if its end hasn't come yet.
        self._pasted: list[str] | None = None

    def take(self, read: bytes) -> list[Key]:
        text, self._left = self._left + self._decoder.decode(read), ""
        keys: list[Key] = []
        while text:
            text = self._paste_on(text, keys) if self._pasted is not None else self._next(text, keys)
        return keys

    def nothing_follows(self) -> list[Key]:
        """An escape that nothing has followed for a moment is a key of its own."""
        if self._pasted is not None:
            return []
        left, self._left = self._left, ""
        return [Key("esc")] if left in ("\x1b", "\x1b\x1b") else []

    def _paste_on(self, text: str, keys: list[Key]) -> str:
        assert self._pasted is not None
        # Its end can come in pieces, too.
        tail = "".join(self._pasted[-1:])[-len(_PASTE_ENDS) :] + text
        if self._pasted:
            self._pasted[-1] = self._pasted[-1][: -len(_PASTE_ENDS)]
        pasted, ends, rest = tail.partition(_PASTE_ENDS)
        self._pasted.append(pasted)
        if not ends:
            return ""
        keys.append(Key("paste", "".join(self._pasted)))
        self._pasted = None
        return rest

    def _next(self, text: str, keys: list[Key]) -> str:
        """The first keys of *text*, and what is left of it."""
        if text[0] != "\x1b":
            return self._typed(text, keys)
        found = _SEQUENCE.match(text)
        if found is not None:
            if found[2] == "200" and found[3] == "~":
                self._pasted = []
            else:
                name = _name_of(found[2], found[3] or found[4], is_alt=bool(found[1]))
                keys += [name] if isinstance(name, Key) else [Key(name)] if name else []
            return text[found.end() :]
        told = _TELLS.match(text)
        if told is not None:
            if told[1].startswith("11;"):
                keys.append(Key("background", told[1][3:]))
            return text[told.end() :]
        if _BEGUN.fullmatch(text):
            self._left = text
            return ""
        if text[1] in _ALT:
            keys.append(Key(_ALT[text[1]]))
            return text[2:]
        if text[1] == "\x1b":
            keys.append(Key("esc"))
            return text[1:]
        # Alt with a key that means nothing here.
        return text[2:]

    @staticmethod
    def _typed(text: str, keys: list[Key]) -> str:
        end = next((at for at, char in enumerate(text) if char < " " or char == "\x7f"), len(text))
        if end == 0:
            if text[0] in _CONTROLS:
                keys.append(Key(_CONTROLS[text[0]]))
            return text[1:]
        typed = text[:end]
        keys += [Key("paste", typed)] if end > _TYPED_AT_ONCE else [Key("text", char) for char in typed]
        return text[end:]


def _name_of(params: str | None, final: str, *, is_alt: bool) -> str | Key | None:
    first, *more = (params or "").split(";")
    # Some tell more of a key behind a colon.
    modifier = more[0].partition(":")[0] if more else "3" if is_alt else ""
    if final == "u":
        return _name_of_code(first.partition(":")[0], modifier)
    if final == "~":
        if first == "27" and len(more) == 2:
            return _name_of_code(more[1], modifier)
        return _NUMBERED.get(first)
    return _MODIFIED.get((modifier, final)) or _FINAL.get(final)


def _name_of_code(code: str, modifier: str) -> str | Key | None:
    """Of the terminals that send the character of a key, and what is held with it."""
    if not code.isdecimal() or not 0 < int(code) < 0x110000 or 0xD800 <= int(code) < 0xE000:
        return None
    char = "\x7f" if int(code) == 127 else chr(int(code))
    is_alone = modifier in ("", "1")
    if char == "\x1b":
        return "esc"
    if char == "\r":
        return "enter" if is_alone else "newline"
    if char == "\t":
        return "tab" if is_alone else "shift+tab"
    if modifier == "5" and "a" <= char <= "z":
        return _CONTROLS.get(chr(ord(char) - 96))
    if modifier == "3":
        return _ALT.get(char)
    if char < " " or char == "\x7f":
        return _CONTROLS.get(char)
    return Key("text", char) if is_alone or modifier == "2" else None
