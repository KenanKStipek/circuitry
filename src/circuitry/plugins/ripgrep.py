"""Ripgrep tool plugin. Pass-through to the ``rg`` binary.

Args via ``params['args']``: pattern + paths + flags
(e.g. ``["TODO", "--type=py", "src/"]``).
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
    about="Searches files with `rg`.",
    programs=("rg",),
    args="What comes after `rg`: options, the pattern to look for, and where.",
    electricity=True,
    example="""
- type: tool
  name: todos
  provider: ripgrep
  params:
    args: ["--line-number", "TODO", "src"]
    allow_nonzero: true  # rg says 1 when it finds nothing
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="ripgrep",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="ripgrep"),
    )
