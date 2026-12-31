"""Diff / patch tool plugin.

Two modes:
  - ``diff``: produce a unified diff between two strings or two files
    using stdlib ``difflib`` (no external binary required).
  - ``patch``: apply a unified-diff patch to a target file via the
    ``patch`` binary.
"""

from __future__ import annotations

import difflib
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.cancellation import run_tracked
from ..preflight import CheckResult
from ._subprocess import ProcessExitError, resolve_binary
from .base import ToolResult, _as_bool
from .tool_params import WRITTEN_AS_TEXT, Mode, Param, ToolParams

_PATCH_CANDIDATES = ("patch",)


def _read_or_str(value: Any, *, is_path: bool, field: str) -> str:
    if not isinstance(value, str):
        raise ValueError(f"diff_patch: params['{field}'] must be a string.")
    if is_path:
        return Path(value).expanduser().read_text(encoding="utf-8")
    return value


PARAMS = ToolParams(
    group="Values and text",
    about="Compares two texts, or applies a patch.",
    modes=(
        Mode("diff", "Compares two texts, and gives the lines that differ as a unified diff."),
        Mode("patch", "Changes a file as a diff says. It runs the program `patch`."),
    ),
    default_mode="diff",
    takes=(
        Param("from", "text", "The old text, or the path of its file (see `from_path`).", modes=("diff",), needed=True),
        Param("to", "text", "The new text, or the path of its file (see `to_path`).", modes=("diff",), needed=True),
        Param("from_path", "bool", "`from` is the path of a file to read.", modes=("diff",), default=False),
        Param("to_path", "bool", "`to` is the path of a file to read.", modes=("diff",), default=False),
        Param("context", "int", "How many unchanged lines to show around each change.", modes=("diff",), default=3),
        Param("from_label", "text", "What the diff calls the old text.", modes=("diff",), default="a", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("to_label", "text", "What the diff calls the new text.", modes=("diff",), default="b", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("patch", "text", "The diff to apply.", modes=("patch",), needed=True),
        Param("target", "text", "The path of the file to change.", modes=("patch",), needed=True),
    ),
    setup="`patch` needs the program `patch`; `diff` needs nothing.",
    electricity=True,
    example="""
- type: tool
  name: changes
  provider: diff_patch
  params:
    from: "one\\ntwo\\n"
    to: "one\\nthree\\n"
""",
)


@dataclass(frozen=True)
class DiffPatchPlugin:
    name: str = "diff_patch"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        mode = str(params.get("mode") or "diff").lower()
        if mode == "diff":
            return self._diff(params)
        if mode == "patch":
            return self._patch(params, timeout_seconds=timeout_seconds)
        raise ValueError(f"diff_patch: unknown mode {mode!r}")

    @staticmethod
    def _diff(params: dict[str, Any]) -> ToolResult:
        a = _read_or_str(
            params.get("from"), is_path=_as_bool(params.get("from_path")), field="from"
        )
        b = _read_or_str(
            params.get("to"), is_path=_as_bool(params.get("to_path")), field="to"
        )
        ctx = int(params.get("context", 3))
        diff_text = "".join(
            difflib.unified_diff(
                a.splitlines(keepends=True),
                b.splitlines(keepends=True),
                fromfile=str(params.get("from_label") or "a"),
                tofile=str(params.get("to_label") or "b"),
                n=ctx,
            )
        )
        return ToolResult(
            value=diff_text,
            raw={"mode": "diff", "context": ctx},
            stdout=None, stderr=None, exit_code=None,
        )

    @staticmethod
    def _patch(params: dict[str, Any], *, timeout_seconds: int) -> ToolResult:
        patch_text = params.get("patch")
        target = params.get("target")
        if not isinstance(patch_text, str) or not patch_text:
            raise ValueError("diff_patch: params['patch'] required.")
        if not isinstance(target, str) or not target:
            raise ValueError("diff_patch: params['target'] required.")
        binary = resolve_binary(_PATCH_CANDIDATES)
        if binary is None:
            raise RuntimeError("diff_patch: 'patch' binary not on PATH.")

        with tempfile.NamedTemporaryFile(
            "w", suffix=".patch", delete=False, encoding="utf-8"
        ) as tf:
            tf.write(patch_text)
            patch_file = tf.name
        try:
            proc = run_tracked(
                [binary, "-p0", "-i", patch_file, str(target)],
                timeout=int(timeout_seconds),
            )
        finally:
            Path(patch_file).unlink(missing_ok=True)

        if proc.returncode != 0:
            raise ProcessExitError(
                f"diff_patch: patch failed (exit {proc.returncode}): "
                f"{(proc.stderr or proc.stdout).strip()}",
                exit_code=proc.returncode,
            )
        return ToolResult(
            value=str(target),
            raw={"mode": "patch"},
            stdout=proc.stdout,
            stderr=proc.stderr,
            exit_code=proc.returncode,
        )

    def check(self) -> CheckResult:
        # diff mode is stdlib-only; patch mode needs the binary.
        # Report ok unconditionally — patch is only required when the
        # patch mode is actually used at execute time.
        return CheckResult(
            ok=True,
            missing=[],
            message="diff mode uses stdlib difflib; patch mode requires "
                    "the 'patch' binary on PATH.",
        )
