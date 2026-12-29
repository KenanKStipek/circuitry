"""Git CLI tool plugin. Pass-through to the ``git`` binary.

Pass the subcommand and arguments via ``params['args']`` (e.g.
``["log", "--oneline", "-10"]``). Working directory via ``params['cwd']``.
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
    about="Runs `git`.",
    programs=("git",),
    args="What comes after `git`: the subcommand and its options.",
    electricity=True,
    example="""
- type: tool
  name: last_commits
  provider: git
  params:
    args: ["log", "--oneline", "-10"]
    cwd: ./my-project
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="git",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="git"),
    )
