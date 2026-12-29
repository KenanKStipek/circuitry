"""Pytest CLI tool plugin. Pass-through to the ``pytest`` binary.

Args via ``params['args']``: paths + pytest flags. Pytest typically
returns 0 (passed), 1 (failed), 2 (interrupted), 3 (internal error),
4 (usage error), 5 (no tests collected). Set
``params['allow_nonzero']=True`` so the orchestration sees the exit
code rather than getting a RuntimeError on test failure.
"""

from __future__ import annotations

from typing import Any

from ._subprocess import (
    GenericSubprocessTool,
    command_params,
    plugin_binary_override,
    plugin_env_override,
)

PARAMS = command_params(
    group="Code",
    about="Runs `pytest`.",
    programs=("pytest",),
    args="What comes after `pytest`: options, and the tests to run.",
    electricity=True,
    example="""
- type: tool
  name: tests
  provider: pytest
  params:
    args: ["-q", "tests"]
    allow_nonzero: true
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="pytest",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="pytest"),
    )
