"""GitHub CLI tool plugin. Pass-through to the ``gh`` binary.

Args via ``params['args']`` (e.g. ``["pr", "list", "--json", "number,title"]``).
Authentication is handled by ``gh auth login`` outside of circuitry.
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
    about="Runs `gh`, GitHub's command line.",
    programs=("gh",),
    setup="Log in once with `gh auth login`.",
    args="What comes after `gh`: the subcommand and its options.",
    electricity=True,
    example="""
- type: tool
  name: open_pulls
  provider: gh
  params:
    args: ["pr", "list", "--json", "number,title"]
    parse: json
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="gh",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="gh"),
    )
