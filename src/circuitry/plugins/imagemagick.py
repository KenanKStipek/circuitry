"""ImageMagick tool plugin. Pass-through to ``magick`` (preferred,
ImageMagick 7+) with fallback to ``convert`` (ImageMagick 6).

Args via ``params['args']``. ImageMagick 7 expects a subcommand as
first argument (``["convert", "in.png", "-resize", "50%", "out.png"]``)
when invoked as ``magick``; ImageMagick 6's ``convert`` takes the same
flags but without the leading subcommand. The orchestration author
should match its args to whichever binary is on PATH.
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
    about="Edits pictures, and makes one of a PDF's page.",
    programs=("magick", "convert"),
    args="What comes after `magick`, or after `convert` with ImageMagick 6: the picture, what to do with it, and the new file.",
    electricity=True,
    example="""
- type: tool
  name: half_size
  provider: imagemagick
  params:
    args: ["photo.png", "-resize", "50%", "small.png"]
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="imagemagick",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="imagemagick"),
    )
