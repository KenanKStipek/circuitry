"""ExifTool tool plugin. Pass-through to the ``exiftool`` binary.

Args via ``params['args']``. Common patterns:
  - ``["-json", "image.jpg"]`` — extract metadata as JSON.
  - ``["-Comment=hi", "image.jpg"]`` — write a tag.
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
    about="Reads and writes metadata of media files.",
    programs=("exiftool",),
    args="What comes after `exiftool`: options, and the files.",
    electricity=True,
    example="""
- type: tool
  name: photo_data
  provider: exiftool
  params:
    args: ["-json", "photo.jpg"]
    parse: json
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="exiftool",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="exiftool"),
    )
