"""Shared subprocess helper for binary-wrapping tool plugins.

Most tool plugins in this catalog are thin shims around a CLI binary.
They share the same shape: validate args don't contain null bytes,
``subprocess.run`` with ``shell=False``, capture stdout/stderr/exit_code,
return as a :class:`ToolResult`. This module factors that pattern out so
each per-binary plugin file can be ~30 lines.

A :class:`GenericSubprocessTool` covers the common case where the
plugin's only job is to forward ``params['args']`` to the binary. Plugins
with richer semantics (``shell`` allowlist, ``gpg`` multi-mode, etc.)
construct their own commands and call :func:`run_binary` directly.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from collections.abc import Callable, Sequence
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Any

from ..core.cancellation import run_tracked
from ..preflight import CheckResult
from ..secrets import has_secret_key
from ..subprocess_live import SubprocessLiveTracker
from .base import ToolResult, _as_bool
from .tool_params import Param, ToolParams

#: How much of an unparseable stdout ``parse: json`` quotes in its error.
_PARSE_EXCERPT_CHARS = 200


class ParseFailure(ValueError):
    """``parse: json`` on empty or invalid stdout -- carries the process's
    own raw stdout/stderr/exit code (already secret-scrubbed), so a failed
    effect still records them the way a successful run of the same tool
    would (#576). ``core.tool`` reads them off an instance of this
    class, specifically -- a plain nonzero-exit failure is a
    :class:`ProcessExitError`, which carries the exit code alone."""

    def __init__(self, message: str, *, stdout: str, stderr: str, exit_code: int) -> None:
        super().__init__(message)
        self.stdout = stdout
        self.stderr = stderr
        self.exit_code = exit_code


class ProcessExitError(RuntimeError):
    """A process-backed tool's own process exited non-zero: ``core.tool``
    records *exit_code* as ``meta.exit_code`` (#963). Never raised for a
    timeout or a missing binary, which have no exit code to record."""

    def __init__(self, message: str, *, exit_code: int) -> None:
        super().__init__(message)
        self.exit_code = exit_code


def parse_mode(params: dict[str, Any], *, plugin_name: str) -> bool:
    """Read the optional ``parse`` param shared by ``shell`` and every
    :class:`GenericSubprocessTool`: ``True`` for ``parse: json``, ``False``
    when it's absent, null, or an empty (or whitespace-only) string --
    the same as no ``parse`` at all, so a template that renders empty
    doesn't fail. Anything else is rejected before the process runs, so a
    typo never costs a side effect."""
    mode = params.get("parse")
    if mode is None:
        return False
    if isinstance(mode, str):
        stripped = mode.strip()
        if not stripped:
            return False
        if stripped.lower() == "json":
            return True
    raise ValueError(
        f"{plugin_name}: params['parse'] must be 'json' (or omitted), got {mode!r}."
    )


def _parse_json_stdout(
    stdout: str,
    *,
    binary: str,
    returncode: int,
    stderr: str,
    scrub: Callable[[str], str] | None = None,
) -> Any:
    """``json.loads`` of a process's stdout for ``parse: json``, failing with
    the exit code and the beginning of stdout on empty or invalid output.
    The raised :class:`ParseFailure` carries the real stdout/stderr/exit
    code too, so the failed effect still records them, the same raw-output
    fields a non-zero exit already does.

    *scrub*, when given, runs on the *whole* stdout and stderr before either
    is attached to the failure or the excerpt is cut (#600): a host-``env``
    secret the process prints starting just before the cut would otherwise
    leave its first part in the error, since a whole-value scrub of the
    excerpt alone can no longer find the complete value to replace.

    Deeply nested stdout raises Python's own ``RecursionError``, a
    different exception from ``json.JSONDecodeError`` -- caught here too,
    so it never escapes uncaught, and is reported as the same ordinary
    'not valid JSON' parse failure electricity's own fixed-depth error is.
    """
    scrubbed_stdout = scrub(stdout) if scrub is not None else stdout
    scrubbed_stderr = scrub(stderr) if scrub is not None else stderr
    if not stdout.strip():
        raise ParseFailure(
            f"{binary} parse: json: stdout is empty (exit {returncode}).",
            stdout=scrubbed_stdout,
            stderr=scrubbed_stderr,
            exit_code=returncode,
        )
    try:
        return json.loads(stdout)
    except (json.JSONDecodeError, RecursionError) as exc:
        excerpt = scrubbed_stdout[:_PARSE_EXCERPT_CHARS]
        more = "..." if len(scrubbed_stdout) > _PARSE_EXCERPT_CHARS else ""
        raise ParseFailure(
            f"{binary} parse: json: stdout is not valid JSON (exit {returncode}): "
            f"{exc}; stdout begins {excerpt!r}{more}",
            stdout=scrubbed_stdout,
            stderr=scrubbed_stderr,
            exit_code=returncode,
        ) from exc


def _validate_args(args: Sequence[Any]) -> list[str]:
    """Coerce each arg to ``str`` and reject null bytes (subprocess refuses
    them anyway, but a clear error from us is more actionable)."""
    out: list[str] = []
    for i, a in enumerate(args):
        s = str(a)
        if "\x00" in s:
            raise ValueError(f"subprocess args[{i}] contains null byte.")
        out.append(s)
    return out


def resolve_binary(candidates: Sequence[str]) -> str | None:
    """Return the first candidate found on ``PATH`` (or absolute path
    that exists), else None. Useful for plugins like ``imagemagick``
    that ship under several names (``magick`` / ``convert``)."""
    for name in candidates:
        if not name:
            continue
        # absolute paths bypass PATH
        if Path(name).is_absolute() and Path(name).exists():
            return name
        found = shutil.which(name)
        if found:
            return found
    return None


def plugin_binary_override(cfg: dict[str, Any]) -> str | None:
    """Read the optional ``binary`` setting from a plugin's
    ``runtime.plugins.<name>`` config block. ``~`` is expanded at
    resolution time (see :func:`resolve_plugin_binary`), not here."""
    value = cfg.get("binary")
    return str(value) if value else None


def plugin_env_override(cfg: dict[str, Any], *, plugin_name: str) -> dict[str, str] | None:
    """Read the optional ``env`` setting from a plugin's
    ``runtime.plugins.<name>`` config block.

    A ``{secret: ...}`` value (#598) is left out: ``core.tool`` resolves it
    into the config it builds a dispatching plugin from, so only a plugin
    built for its ``check()`` (preflight, ``cof doctor``) still sees one."""
    value = cfg.get("env")
    if not value:
        return None
    if not isinstance(value, dict):
        raise ValueError(
            f"runtime.plugins.{plugin_name}.env must be a mapping of environment "
            f"variable names to values, got {type(value).__name__}."
        )
    return {str(k): str(v) for k, v in value.items() if not has_secret_key(v)}


def merged_env(overrides: dict[str, str] | None) -> dict[str, str] | None:
    """Merge configured ``env`` overrides over the inherited environment.
    None (inherit unchanged) when no overrides are configured."""
    if not overrides:
        return None
    return {**os.environ, **overrides}


def _expand_and_validate(path_str: str) -> tuple[str, str | None]:
    """Expand ``~`` and validate a configured binary path.

    Returns ``(resolved_path, error)`` — ``error`` is ``None`` when the path
    is absolute, exists, and is executable; otherwise a short reason.
    """
    path = str(Path(path_str).expanduser())
    if not Path(path).is_absolute():
        return path, "must be an absolute path"
    if not (Path(path).is_file() and os.access(path, os.X_OK)):
        return path, "does not exist or is not executable"
    return path, None


def resolve_plugin_binary(
    *, plugin_name: str, candidates: Sequence[str], configured: str | None
) -> str:
    """Resolve the executable to run for a plugin.

    A configured ``binary`` overrides the ``PATH`` search entirely and must
    exist and be executable, or this raises naming the setting and the
    path. Unset, falls back to the first of ``candidates`` found on PATH.
    """
    if configured:
        path, error = _expand_and_validate(configured)
        if error:
            raise RuntimeError(
                f"{plugin_name}: configured runtime.plugins.{plugin_name}.binary"
                f"={configured!r} {error} (resolved: {path})."
            )
        return path
    binary = resolve_binary(candidates)
    if binary is None:
        raise RuntimeError(
            f"{plugin_name}: none of {list(candidates)} found on PATH. "
            f"Install one of them, or set runtime.plugins.{plugin_name}.binary."
        )
    return binary


def check_binary(
    candidates: Sequence[str],
    *,
    label: str | None = None,
    configured: str | None = None,
    plugin_name: str | None = None,
) -> CheckResult:
    """Standard preflight: report ``binary:<first-candidate>`` missing
    when none of the candidates are available on PATH, or — when a
    ``binary`` override is configured — when that path doesn't exist or
    isn't executable. ``plugin_name``, when given, names the
    ``runtime.plugins.<name>.binary`` setting in the not-found message —
    omit it for plugins (e.g. ``gpg``) that don't support the override."""
    primary = label or (candidates[0] if candidates else "?")
    if configured:
        path, error = _expand_and_validate(configured)
        if error is None:
            return CheckResult(ok=True, missing=[])
        return CheckResult(
            ok=False,
            missing=[f"binary:{primary}"],
            message=(
                f"configured runtime.plugins.{primary}.binary={configured!r} "
                f"{error} (resolved: {path})."
            ),
        )
    if resolve_binary(candidates):
        return CheckResult(ok=True, missing=[])
    message: str | None = None
    if plugin_name:
        message = (
            f"none of {list(candidates)} found on PATH. Install one of them, "
            f"or set runtime.plugins.{plugin_name}.binary."
        )
    elif len(candidates) > 1:
        message = f"none of {list(candidates)} found on PATH. Install one of them."
    return CheckResult(ok=False, missing=[f"binary:{primary}"], message=message)


def run_binary(
    *,
    binary: str,
    args: Sequence[str],
    cwd: str | None = None,
    stdin: str | None = None,
    env: dict[str, str] | None = None,
    timeout_seconds: int = 300,
    allow_nonzero: bool = False,
    parse_json: bool = False,
    not_found_hint: str | None = None,
    on_live: Callable[[dict[str, Any] | None], None] | None = None,
    scrub_secrets: Callable[[str], str] | None = None,
) -> ToolResult:
    """Execute *binary* with *args* and return the result as a ToolResult.

    On non-zero exit, raises :class:`ProcessExitError` unless ``allow_nonzero``
    is set (in which case the failure is captured on the result and the
    caller can branch on ``exit_code``). ``FileNotFoundError`` is
    re-raised as a clearer ``RuntimeError`` so the missing binary case
    is unambiguous. ``parse_json`` makes the result's ``value`` the parsed
    JSON of stdout (raw stdout stays on ``stdout``); empty or invalid stdout
    raises ``ValueError``, with a nonzero exit's stdout parsed the same way
    under ``allow_nonzero``. ``not_found_hint``, when given, replaces the generic
    "override the plugin's binary path" suggestion with wording that
    names the caller's actual configuration setting. ``on_live``, when given,
    is published with the process's running output -- its bounded tail and
    byte count on each of stdout/stderr -- at most once a second while the
    process runs, through a :class:`~circuitry.subprocess_live.SubprocessLiveTracker`
    (#741); unset, there is no tracker and no reader thread beyond
    ``run_tracked``'s own. Called once more with ``None`` right after the
    process ends, on every path including a cancellation's ``BaseException``
    unwind -- a caller that writes it to state (``core.tool``) removes it
    then, since nothing above this call is ever still running to need it.
    """
    cmd = [binary, *_validate_args(args)]
    if isinstance(cwd, str) and not os.path.exists(cwd):
        # Otherwise the system reports it as if the program were missing.
        raise RuntimeError(
            f"cwd not found: {cwd!r} (create the folder, or set params.cwd to one that exists)."
        )
    live = SubprocessLiveTracker(on_live) if on_live is not None else None
    try:
        try:
            proc = run_tracked(
                cmd,
                input=stdin,
                timeout=int(timeout_seconds),
                cwd=cwd,
                env=env,
                on_live_chunk=live.record if live is not None else None,
            )
        except FileNotFoundError as exc:
            hint = not_found_hint or "override the plugin's binary path"
            raise RuntimeError(
                f"binary not found: {binary!r} (install it or {hint})."
            ) from exc
        except subprocess.TimeoutExpired as exc:
            raise RuntimeError(
                f"{binary!r} exceeded timeout of {timeout_seconds}s"
            ) from exc
    finally:
        if live is not None:
            live.close()
            assert on_live is not None
            on_live(None)

    stdout, stderr = proc.stdout, proc.stderr
    returncode = proc.returncode
    if returncode != 0 and not allow_nonzero:
        err = (stderr or stdout or "").strip()
        raise ProcessExitError(
            f"{binary} failed (exit {returncode}): {err}", exit_code=returncode
        )

    value: Any = stdout
    if parse_json:
        value = _parse_json_stdout(
            stdout,
            binary=binary,
            returncode=returncode,
            stderr=stderr,
            scrub=scrub_secrets,
        )

    return ToolResult(
        value=value,
        raw={"args": list(cmd[1:]), "cwd": cwd, "binary": binary},
        stdout=stdout,
        stderr=stderr,
        exit_code=returncode,
        stdout_parsed=parse_json,
    )


#: What every command tool takes, and most of what ``shell`` does.
COMMAND_PARAMS: tuple[Param, ...] = (
    Param("args", "list[text]", "What comes after the program, one text for each word.", needed=True, any_entries=True),
    Param("cwd", "text", "The folder to run it in.", default_about="the working folder", strict=True),
    Param("stdin", "text", "A text to give to the program, as `|` does in a shell.", default_about="nothing", strict=True, or_json=True),
    Param("parse", "text", "With `json`, what the program prints is read as JSON, and that is the step's `value`.", values=("json",), any_case=True, default_about="`value` is the text"),
    Param("allow_nonzero", "bool", "Goes on when the program ends with an error. `meta.exit_code` has its number.", default=False),
)


def command_params(
    *,
    group: str,
    about: str,
    programs: tuple[str, ...],
    args: str,
    example: str,
    setup: str = "",
    electricity: bool = False,
) -> ToolParams:
    """The table of a :class:`GenericSubprocessTool`: all of them take the
    same, and *args* says what this one's program wants."""
    return ToolParams(
        group=group,
        about=about,
        takes=(replace(COMMAND_PARAMS[0], about=args), *COMMAND_PARAMS[1:]),
        programs=programs,
        setup=setup,
        electricity=electricity,
        example=example,
    )


@dataclass(frozen=True)
class GenericSubprocessTool:
    """A pass-through ToolPlugin for binary-wrapping plugins whose only
    job is to forward ``params['args']`` to a named binary.

    Each plugin file instantiates this with its own (name, candidates).
    What a step can set is in :data:`COMMAND_PARAMS`.

    ``binary`` and ``env`` come from ``runtime.plugins.<name>`` config
    (see :func:`plugin_binary_override` / :func:`plugin_env_override`),
    not params: a machine-specific executable path or thread-limit
    variable belongs in config, not in orchestration YAML.
    """

    name: str
    binary_candidates: tuple[str, ...]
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
        args = params.get("args")
        if not isinstance(args, list):
            raise ValueError(
                f"{self.name}: params['args'] must be a list of strings."
            )
        parse_json = parse_mode(params, plugin_name=self.name)
        binary = resolve_plugin_binary(
            plugin_name=self.name,
            candidates=self.binary_candidates,
            configured=self.binary,
        )
        return run_binary(
            binary=binary,
            args=args,
            cwd=params.get("cwd"),
            stdin=params.get("stdin"),
            env=merged_env(self.env),
            timeout_seconds=timeout_seconds,
            on_live=on_live,
            allow_nonzero=_as_bool(params.get("allow_nonzero")),
            parse_json=parse_json,
            not_found_hint=f"set runtime.plugins.{self.name}.binary",
            scrub_secrets=scrub_secrets,
        )

    def check(self) -> CheckResult:
        return check_binary(
            self.binary_candidates,
            label=self.name,
            configured=self.binary,
            plugin_name=self.name,
        )
