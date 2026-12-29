"""Traceroute tool plugin. Pass-through to ``traceroute`` (Linux/macOS)
or ``tracert`` (Windows).

Args via ``params['args']`` (e.g. ``["-n", "8.8.8.8"]``).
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
    about="Shows the way to a host.",
    programs=("traceroute", "tracert"),
    args="What comes after `traceroute`: options, and the host.",
    electricity=True,
    example="""
- type: tool
  name: way
  provider: traceroute
  params:
    args: ["example.com"]
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="traceroute",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="traceroute"),
    )
