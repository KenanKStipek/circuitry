"""MediaInfo tool plugin. Pass-through to the ``mediainfo`` binary.

Reports metadata for audio/video files. Args via ``params['args']``:
the file path plus any output-format flags
(e.g. ``["--Output=JSON", "video.mp4"]``).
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
    about="Describes a media file.",
    programs=("mediainfo",),
    args="What comes after `mediainfo`: options, and the file.",
    electricity=True,
    example="""
- type: tool
  name: about_the_film
  provider: mediainfo
  params:
    args: ["--Output=JSON", "film.mp4"]
    parse: json
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="mediainfo",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="mediainfo"),
    )
