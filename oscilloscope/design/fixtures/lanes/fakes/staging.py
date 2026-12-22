"""Shared pacing for the staged `pi` and `task` beside this file.

Every pause is a real one, so a poll of `--live-state` catches a call partway through. `STAGED_PACE`
(default 1.0) scales every pause; each history run gets its own, so the usual times have a spread.
A staged command never outlives its run: it exits once its parent is gone, and at a hard deadline.
"""
from __future__ import annotations

import os
import sys
import time
import zlib

DEADLINE_S = 110.0

_pace_text = os.environ.get("STAGED_PACE", "1.0")
_pace = float(_pace_text)
_parent = os.getppid()
_started = time.monotonic()


def pause(seconds: float) -> None:
    """Sleeps `seconds` scaled by the pace, in short slices."""
    until = time.monotonic() + seconds * _pace
    while True:
        if os.getppid() != _parent or time.monotonic() - _started > DEADLINE_S:
            sys.exit(1)
        left = until - time.monotonic()
        if left <= 0:
            return
        time.sleep(min(left, 0.25))


def spread(key: str, low: float, high: float) -> float:
    """A number between `low` and `high`, the same every time for one key at one pace."""
    share = zlib.crc32(f"{_pace_text}:{key}".encode()) % 1000 / 1000
    return low + (high - low) * share
