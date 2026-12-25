"""Fixtures for the `cof` tests."""

from __future__ import annotations

from typing import Any

import pytest

from circuitry.cli import runtime_shim


@pytest.fixture
def resolved(monkeypatch: pytest.MonkeyPatch) -> list[dict[str, Any]]:
    """The `runtime` settings each run went by. Its own record leaves the
    user's out for a document from a library (#1004), so it can't tell."""
    seen: list[dict[str, Any]] = []
    real = runtime_shim.resolve_effective_settings

    def keep(*args: Any, **kwargs: Any) -> Any:
        effective = real(*args, **kwargs)
        seen.append(dict(effective.runtime or {}))
        return effective

    monkeypatch.setattr(runtime_shim, "resolve_effective_settings", keep)
    return seen
