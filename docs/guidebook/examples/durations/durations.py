"""Durations as people write them: 90s, 5m, 2h."""

import re

SECONDS = {"s": 1, "m": 60, "h": 3600}


def parse_duration(text):
    """Return the number of seconds in a duration."""
    match = re.fullmatch(r"(\d+)([smh])", text.strip())
    if match is None:
        raise ValueError("invalid duration")
    number, unit = match.groups()
    return int(number) * SECONDS[unit]
