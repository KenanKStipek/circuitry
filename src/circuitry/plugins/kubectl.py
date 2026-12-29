"""kubectl CLI tool plugin. Pass-through to the ``kubectl`` binary.

Args via ``params['args']``. Use ``params['env']`` (via the future
sandboxed-shell wrapper if needed) for ``KUBECONFIG`` overrides.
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
    about="Runs `kubectl`.",
    programs=("kubectl",),
    args="What comes after `kubectl`: the subcommand and its options.",
    electricity=True,
    example="""
- type: tool
  name: pods
  provider: kubectl
  params:
    args: ["get", "pods", "-o", "json"]
    parse: json
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="kubectl",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="kubectl"),
    )
