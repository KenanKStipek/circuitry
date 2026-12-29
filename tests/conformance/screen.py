"""What stands on a terminal after a program has written to it, for the tests of forms
that are drawn. It knows what those use, and fails for anything else."""

from __future__ import annotations

import re

from circuitry.ask.cells import clusters, width

_CONTROL = re.compile(r"\x1b(?:\[([0-?]*)([@-~])|\][^\x07\x1b]*(?:\x07|\x1b\\)|([78DM]))")
_PIECE = re.compile(r"[^\x00-\x1f\x7f]+")


class Screen:
    def __init__(self, columns: int, lines: int) -> None:
        self.columns, self.lines = columns, lines
        self.rows: list[list[str]] = [[" "] * columns for _ in range(lines)]
        #: What has left at the top.
        self.above: list[str] = []
        self.row = self.column = 0
        self.saved = 0, 0
        self.region = 0, lines - 1
        self.wraps = True
        self.shows_cursor = True
        #: Whether it marks what is pasted.
        self.takes_pastes = False
        self.bells = 0
        self._left = ""

    def __str__(self) -> str:
        return "\n".join("".join(row).rstrip() for row in self.rows)

    @property
    def everything(self) -> str:
        return "\n".join([*self.above, str(self)])

    def resize(self, columns: int, lines: int) -> None:
        """As a terminal that cuts its lines, and keeps the cursor's on the screen."""
        while len(self.rows) > lines and self.row >= lines:
            self.above.append("".join(self.rows.pop(0)).rstrip())
            self.row -= 1
        del self.rows[lines:]
        self.rows += [[] for _ in range(lines - len(self.rows))]
        self.rows = [(row + [" "] * columns)[:columns] for row in self.rows]
        self.columns, self.lines = columns, lines
        self.column = min(self.column, columns - 1)
        self.region = 0, lines - 1

    def feed(self, text: str) -> None:
        text, self._left = self._left + text, ""
        at = 0
        while at < len(text):
            found = _PIECE.match(text, at)
            if found:
                self._print(found[0])
            elif text[at] == "\x1b":
                found = _CONTROL.match(text, at)
                if found is None:
                    assert len(text) - at < 40, f"unknown: {text[at : at + 40]!r}"
                    self._left = text[at:]
                    return
                self._control(found[1], found[2], found[3])
            else:
                self._char(text[at])
                at += 1
                continue
            at = found.end()

    def _char(self, char: str) -> None:
        if char == "\n":
            self._down()
        elif char == "\r":
            self.column = 0
        elif char == "\x07":
            self.bells += 1
        elif char == "\x08":
            self.column = max(0, self.column - 1)
        elif char == "\t":
            self.column = min(self.columns - 1, self.column // 8 * 8 + 8)

    def _print(self, text: str) -> None:
        for cluster in clusters(text):
            wide = width(cluster)
            if self.column + wide > self.columns:
                if self.wraps:
                    self.column = 0
                    self._down()
                else:
                    self.column = self.columns - wide
            self.rows[self.row][self.column : self.column + wide] = [cluster, *[""] * (wide - 1)]
            self.column += wide

    def _down(self) -> None:
        first, last = self.region
        if self.row != last:
            self.row = min(self.lines - 1, self.row + 1)
            return
        gone = self.rows.pop(first)
        if first == 0:
            self.above.append("".join(gone).rstrip())
        self.rows.insert(last, [" "] * self.columns)

    def _control(self, params: str | None, final: str | None, single: str | None) -> None:
        if single == "7":
            self.saved = self.row, self.column
        elif single == "8":
            self.row, self.column = self.saved
        elif single == "D":
            self._down()
        elif single == "M":
            self.row = max(0, self.row - 1)
        if final is None or params is None:
            return
        if params[:1] in "?>=" and params:
            if params == "?7":
                self.wraps = final == "h"
            elif params == "?25":
                self.shows_cursor = final == "h"
            elif params == "?2004":
                self.takes_pastes = final == "h"
            return
        numbers = [int(each) if each else 0 for each in params.split(";")]
        count = max(1, numbers[0])
        column = min(self.column, self.columns - 1)
        if final == "H":
            self.row = min(self.lines, count) - 1
            self.column = min(self.columns, max(1, numbers[1] if len(numbers) > 1 else 1)) - 1
        elif final == "A":
            self.row = max(0, self.row - count)
        elif final == "B":
            self.row = min(self.lines - 1, self.row + count)
        elif final == "C":
            self.column = min(self.columns - 1, column + count)
        elif final == "D":
            self.column = max(0, column - count)
        elif final == "G":
            self.column = count - 1
        elif final == "K":
            start, end = {0: (column, self.columns), 1: (0, column + 1), 2: (0, self.columns)}[numbers[0]]
            self.rows[self.row][start:end] = [" "] * (end - start)
        elif final == "J":
            assert numbers[0] in (0, 2), params
            if numbers[0] == 0:
                self.rows[self.row][column:] = [" "] * (self.columns - column)
            for row in range(0 if numbers[0] == 2 else self.row + 1, self.lines):
                self.rows[row] = [" "] * self.columns
        elif final == "r":
            self.region = count - 1, (numbers[1] if len(numbers) > 1 and numbers[1] else self.lines) - 1
            self.row = self.column = 0
        elif final not in "mhlnt":
            raise AssertionError(f"unknown: {params!r} {final!r}")
