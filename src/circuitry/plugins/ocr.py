"""OCR tool plugin. Pass-through to the ``tesseract`` binary.

Args via ``params['args']``. The classic invocation is
``["image.png", "-", "-l", "eng"]`` to OCR an image and print to stdout
in English.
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
    about="Reads the text in a picture.",
    programs=("tesseract",),
    args="What comes after `tesseract`: the picture, `-` to get the text back, then options such as `-l eng` for the language.",
    electricity=True,
    example="""
- type: tool
  name: text_of_the_scan
  provider: ocr
  params:
    args: ["scan.png", "-", "-l", "eng"]
""",
)


def make_plugin(cfg: dict[str, Any] | None = None) -> GenericSubprocessTool:
    cfg = cfg or {}
    return GenericSubprocessTool(
        name="ocr",
        binary_candidates=PARAMS.programs,
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="ocr"),
    )
