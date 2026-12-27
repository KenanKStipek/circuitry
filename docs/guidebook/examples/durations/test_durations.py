import pytest

from durations import parse_duration


def test_minutes():
    assert parse_duration("90m") == 5400


def test_hours_and_minutes():
    assert parse_duration("1h30m") == 5400


def test_minutes_and_seconds():
    assert parse_duration("2m5s") == 125


def test_nonsense():
    with pytest.raises(ValueError):
        parse_duration("soon")
