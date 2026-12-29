"""sed tool plugin. Pass-through to the ``sed`` binary.

Args via ``params['args']`` (sed flags + script + input file paths).
Pipe stdin via ``params['stdin']``.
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
    group="Values and text",
    about="Runs a `sed` script over text.",
    programs=("sed", "gsed"),
    args="The `sed` script, then the files to read. Without a file it reads `stdin`.",
    electricity=True,
    example="""
- type: tool
  name: in_english
  provider: sed
  params:
    args: ["s/colour/color/g"]
    stdin: "My favourite colour is blue."
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="sed",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="sed"),
    )
