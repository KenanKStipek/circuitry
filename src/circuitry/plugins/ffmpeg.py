from __future__ import annotations

import re
import shlex
import subprocess
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from ..core.cancellation import run_tracked
from ..preflight import CheckResult
from ..subprocess_live import SubprocessLiveTracker
from ._subprocess import (
    ProcessExitError,
    check_binary,
    merged_env,
    resolve_plugin_binary,
)
from .base import ToolResult, _of_kind
from .tool_params import WRITTEN_AS_TEXT, OneOf, Param, ToolParams

_SHELL_METACHARACTERS = ("&&", "||", "|", ";", ">", "<", "`", "$(", "\n")

# filter_complex allows | and ; (ffmpeg filter graph separators) but still blocks shell injection
_FILTER_METACHARACTERS = ("&&", ">", "<", "`", "$(", "\n")


#: ffmpeg's options that take a filter for the picture.
_FILTER_OPTIONS = frozenset(
    {"vf", "filter", "filter_script", "filter_complex", "filter_complex_script", "lavfi"}
)


def _check_safe(value: str, field: str) -> None:
    for meta in _SHELL_METACHARACTERS:
        if meta in value:
            raise ValueError(
                f"ffmpeg params['{field}'] contains unsafe shell characters: {meta!r}. "
                "Only plain ffmpeg arguments are allowed."
            )


def _check_filter_safe(value: str, field: str) -> None:
    """Less restrictive check for filter_complex — allows | and ; as ffmpeg filter syntax."""
    for meta in _FILTER_METACHARACTERS:
        if meta in value:
            raise ValueError(
                f"ffmpeg params['{field}'] contains unsafe characters: {meta!r}. "
                "Only ffmpeg filter graph expressions are allowed."
            )


def _own_filter(args: list[str]) -> str | None:
    """The option in *args* that brings a filter for the picture, if one does.
    One for the sound alone goes together with a filter for the picture."""
    for arg in args:
        # `-/vf` reads the filter from a file, `-filter:a` is for the sound.
        name, _, stream = arg.removeprefix("-").removeprefix("/").partition(":")
        if arg.startswith("-") and name in _FILTER_OPTIONS and not stream.startswith("a"):
            return arg
    return None


def _escape_drawtext_text(text: str) -> str:
    """Produce a double-quoted drawtext text= value for ffmpeg filter parsing.

    ffmpeg's filter parser is invoked via subprocess (no shell layer) so the
    argument is the raw filter string. Without quoting, ffmpeg's drawtext reads
    text= until the end of the filter string rather than stopping at ':', making
    unquoted values unreliable. Double-quote wrapping delimits the value cleanly:
    colons and semicolons inside double quotes are safe literals.

    See: https://ffmpeg.org/ffmpeg-filters.html#Filtering-Guide
    """
    text = re.sub(r"[\r\n\x0b\x0c\x85\u2028\u2029]+", " ", text)  # Unicode line endings → space
    text = text.replace("\\", "\\\\")  # \ → \\ (must come before all others)
    text = text.replace("%", "%%")     # % → %%  (prevent strftime expansion)
    text = text.replace("'", "\u2019") # ' → ' (right single quote — avoids ffmpeg avfilter quote parsing)
    text = text.replace('"', '\\"')    # " → \"  (escape for double-quote wrapper)
    return f'"{text}"'


def _sanitize_drawtext_value(value: Any) -> str:
    """Collapse newlines and strip whitespace from a drawtext option value."""
    s = str(value).strip()
    return re.sub(r"[\r\n]+", " ", s)


def _build_drawtext_filter(cfg: dict[str, Any]) -> str:
    """Build a drawtext= filter string from a config dict, with text properly escaped."""
    raw_text = str(cfg.get("text", "")).strip()
    # Strip any leading/trailing quote characters LLMs include in text values.
    # Done independently so "I have no regrets." (period before closing quote) is handled
    # correctly — we don't require the first and last chars to match.
    if raw_text and raw_text[0] in ('"', "'"):
        raw_text = raw_text[1:]
    if raw_text and raw_text[-1] in ('"', "'"):
        raw_text = raw_text[:-1]
    text_escaped = _escape_drawtext_text(raw_text)
    parts = [f"text={text_escaped}"]
    parts.extend(
        f"{key}={_sanitize_drawtext_value(cfg[key])}"
        for key in (
            "x", "y", "fontsize", "fontfile", "fontcolor",
            "box", "boxcolor", "boxborderw",
            "shadowx", "shadowy", "shadowcolor",
            "borderw", "bordercolor",
        )
        if key in cfg
    )
    return "drawtext=" + ":".join(parts)


PARAMS = ToolParams(
    group="Pictures, sound and documents",
    about="Converts video and audio.",
    takes=(
        Param("input", "text", "The path of the file to convert.", needed=True),
        Param("output", "text", "The path of the new file. Its ending says what kind. One that is there is replaced.", needed=True),
        Param("flags", "text | list[text]", "Options for the new file, as on the command line of `ffmpeg`, such as `-vn -b:a 192k`. In a list, each entry is one word. Beside `filter_complex` or `vf_drawtext` they can't have a filter of their own, such as `-vf`.", default="", strict=True, any_entries=True),
        Param("extra_inputs", "list[text] | text", "The paths of more files to use, for instance a sound track. A text is one path.", default_about="none", strict=True, any_entries=True),
        Param("filter_complex", "text", "A filter graph, in ffmpeg's own language."),
        Param("vf_drawtext", "mapping", "Writes a text on the video. `text` is what to write; `x`, `y`, `fontsize`, `fontcolor`, `fontfile` and the others are named as in ffmpeg's `drawtext`."),
        Param("map", "text", "Which picture or sound goes into the new file, such as `0:v`.", default_about="ffmpeg's own choice", takes_too=WRITTEN_AS_TEXT, strict=True),
    ),
    one_of=(OneOf(("filter_complex", "vf_drawtext"), needed=False, more="first"),),
    programs=("ffmpeg",),
    electricity=True,
    example="""
- type: tool
  name: only_the_sound
  provider: ffmpeg
  params:
    input: film.mp4
    output: film.mp3
    flags: "-vn -b:a 192k"
""",
)


@dataclass(frozen=True)
class FfmpegPlugin:
    name: str = "ffmpeg"
    binary: str | None = None
    env: dict[str, str] | None = None

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
        on_live: Callable[[dict[str, Any] | None], None] | None = None,
        scrub_secrets: Callable[[str], str] | None = None,
    ) -> ToolResult:
        # ffmpeg has no `parse: json` and resolves no secret of its own, so
        # there is nothing for *scrub_secrets* to do here (accepted only to
        # match the other two plugins core/tool.py dispatches this way to).
        del scrub_secrets
        input_path = params.get("input")
        if not input_path or not isinstance(input_path, str):
            raise ValueError("FfmpegPlugin requires params['input'] as a non-empty string.")

        output_path = params.get("output")
        if not output_path or not isinstance(output_path, str):
            raise ValueError("FfmpegPlugin requires params['output'] as a non-empty string.")

        flags = params.get("flags") or ""
        words = [str(word) for word in flags] if isinstance(flags, list) else None
        flags = " ".join(words) if words is not None else str(flags).strip()
        extra_inputs = params.get("extra_inputs") or []
        if not isinstance(extra_inputs, list):
            extra_inputs = [extra_inputs]
        filter_complex: str | None = params.get("filter_complex")
        map_out: str | None = params.get("map")
        vf_drawtext: dict[str, Any] | None = _of_kind(
            params.get("vf_drawtext"), dict, param="ffmpeg params['vf_drawtext']", empty_text=True
        )

        # Safety checks
        _check_safe(input_path, "input")
        _check_safe(output_path, "output")
        if flags:
            _check_safe(flags, "flags")
        for i, extra in enumerate(extra_inputs):
            _check_safe(str(extra), f"extra_inputs[{i}]")
        if filter_complex is not None:
            if not isinstance(filter_complex, str):
                raise ValueError("FfmpegPlugin: params['filter_complex'] must be a string.")
            _check_filter_safe(filter_complex, "filter_complex")

        # Build command: ffmpeg -y -i <input> [-i <extra>...] [filter] [flags...] [-map ...] <output>
        cmd = ["ffmpeg", "-y", "-i", input_path]
        for extra in extra_inputs:
            cmd += ["-i", str(extra)]

        args = words if words is not None else shlex.split(flags)
        filter_param: str | None = None
        if filter_complex is not None:
            filter_param = "filter_complex"
            cmd += ["-filter_complex", filter_complex]
        elif vf_drawtext:
            filter_param = "vf_drawtext"
            cmd += ["-vf", _build_drawtext_filter(vf_drawtext)]
        if filter_param is not None and (own := _own_filter(args)) is not None:
            raise ValueError(
                f"ffmpeg params['flags'] has a filter of its own, {own!r}, beside "
                f"params[{filter_param!r}]. Write both in params['filter_complex']."
            )
        cmd += args

        if map_out:
            cmd += ["-map", str(map_out)]

        cmd.append(output_path)

        binary = resolve_plugin_binary(
            plugin_name="ffmpeg", candidates=("ffmpeg",), configured=self.binary
        )
        cmd[0] = binary

        live = SubprocessLiveTracker(on_live) if on_live is not None else None
        try:
            try:
                proc = run_tracked(
                    cmd,
                    timeout=timeout_seconds,
                    env=merged_env(self.env),
                    on_live_chunk=live.record if live is not None else None,
                )
            except FileNotFoundError as e:
                raise RuntimeError(
                    "ffmpeg is not installed or not on PATH. "
                    "Install ffmpeg, or set runtime.plugins.ffmpeg.binary."
                ) from e
            except subprocess.TimeoutExpired as e:
                raise RuntimeError(
                    f"ffmpeg timed out after {timeout_seconds}s"
                ) from e
        finally:
            if live is not None:
                live.close()
                assert on_live is not None
                on_live(None)

        if proc.returncode != 0:
            cmd_str = " ".join(shlex.quote(a) for a in cmd)
            raise ProcessExitError(
                f"ffmpeg failed (exit {proc.returncode})\n"
                f"cmd: {cmd_str}\n"
                f"stderr: {proc.stderr.strip()}",
                exit_code=proc.returncode,
            )

        return ToolResult(
            value=output_path,
            raw={"binary": binary},
            stdout=proc.stdout,
            stderr=proc.stderr,
            exit_code=proc.returncode,
        )

    def check(self) -> CheckResult:
        return check_binary(
            ("ffmpeg",), label="ffmpeg", configured=self.binary, plugin_name="ffmpeg"
        )
