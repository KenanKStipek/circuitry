"""7-Zip tool plugin (registered as ``7z``). Pass-through to the ``7z``
or ``7za`` binary.

Args via ``params['args']``: action + archive + paths
(e.g. ``["a", "out.7z", "src/"]`` to create, ``["x", "out.7z"]`` to
extract).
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
    group="Files and archives",
    about="Packs and unpacks 7-Zip archives.",
    programs=("7z", "7za", "7zz"),
    args="What to do (`a` packs, `x` unpacks, `l` lists), the archive, then the files.",
    electricity=True,
    example="""
- type: tool
  name: pack
  provider: 7z
  params:
    args: ["a", "reports.7z", "reports"]
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="7z",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="7z"),
    )
