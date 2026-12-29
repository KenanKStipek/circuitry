"""Docker CLI tool plugin. Pass-through to the ``docker`` binary.

Args via ``params['args']`` (e.g. ``["ps", "--format", "json"]``).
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
    about="Runs `docker`.",
    programs=("docker",),
    args="What comes after `docker`: the subcommand and its options.",
    electricity=True,
    example="""
- type: tool
  name: containers
  provider: docker
  params:
    args: ["ps", "--format", "{{.Names}}"]
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="docker",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="docker"),
    )
