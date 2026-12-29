"""yt-dlp tool plugin. Pass-through to the ``yt-dlp`` binary.

Args via ``params['args']``. Common patterns:
  - ``["-f", "bestaudio", "-o", "out.%(ext)s", "URL"]``
  - ``["--dump-json", "URL"]`` — metadata only.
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
    group="The internet",
    about="Downloads video and audio with `yt-dlp`.",
    programs=("yt-dlp",),
    args="What comes after `yt-dlp`: options, and the address of the video.",
    electricity=True,
    example="""
- type: tool
  name: about_the_video
  provider: yt_dlp
  params:
    args: ["--dump-json", "https://www.youtube.com/watch?v=jNQXAC9IVRw"]
    parse: json
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="yt_dlp",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="yt_dlp"),
    )
