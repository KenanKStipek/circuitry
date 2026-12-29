"""awk tool plugin. Pass-through to the ``awk`` binary.

Args via ``params['args']`` (program + input file paths).  Pipe stdin
via ``params['stdin']`` instead of a path argument.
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
    about="Runs an `awk` program over text.",
    programs=("awk", "gawk", "mawk"),
    args="The `awk` program, then the files to read. Without a file it reads `stdin`.",
    electricity=True,
    example="""
- type: tool
  name: second_words
  provider: awk
  params:
    args: ["{print $2}"]
    stdin: "one two three"
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="awk",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="awk"),
    )
