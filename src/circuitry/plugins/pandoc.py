"""Pandoc tool plugin. Pass-through to the ``pandoc`` binary.

Args via ``params['args']`` (input + ``-o output`` + format flags).
Pipe stdin via ``params['stdin']`` to convert text without writing
intermediate files.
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
    group="Pictures, sound and documents",
    about="Converts documents.",
    programs=("pandoc",),
    args="What comes after `pandoc`: options, and the files. Without a file it reads `stdin`.",
    electricity=True,
    example="""
- type: tool
  name: as_html
  provider: pandoc
  params:
    args: ["--from", "markdown", "--to", "html"]
    stdin: "# Hello"
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="pandoc",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="pandoc"),
    )
