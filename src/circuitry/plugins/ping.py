"""Ping tool plugin. Pass-through to the ``ping`` binary.

Args via ``params['args']`` (e.g. ``["-c", "4", "8.8.8.8"]``). Set
``params['allow_nonzero']=True`` so unreachable hosts don't raise
RuntimeError — exit_code lets the orchestration route on the result.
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
    group="This computer and the network",
    about="Checks whether a host answers.",
    programs=("ping",),
    args="What comes after `ping`: options, and the host. Say how many times (`-c 4`), or it never ends.",
    electricity=True,
    example="""
- type: tool
  name: is_it_there
  provider: ping
  params:
    args: ["-c", "4", "example.com"]
    allow_nonzero: true
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="ping",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="ping"),
    )
