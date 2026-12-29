"""Sandboxed shell tool plugin.

Runs a single binary from a configurable allowlist with arguments. NOT
a shell interpreter: ``shell=False`` is hard-coded and shell-meta
characters in args are rejected. The plugin is the safe equivalent of
``subprocess.run(["ls", "-la"], check=False)`` — it does NOT support
pipes, redirection, command substitution, or globbing.

Default allowlist is intentionally tiny and read-only:
``("ls", "cat", "head", "tail", "wc", "echo", "pwd", "date")``.
Anything mutating the filesystem must be added explicitly per-effect.

A host may additionally pin ``runtime.plugins.shell.allowed_commands`` in
config; when set, the effective allowlist is the intersection of the pin
and the effect's own list (or the default), so a *limited* document (a
library, a ``use`` child, a generated plan, or one reached through REST/MCP)
can only narrow the allowlist further, never widen it past the host's pin
(see ``cli.effective_settings.ORCHESTRATION_RUNTIME_KEYS``). The pin is a
ceiling even for a *trusted* document (``cof run ./f.yml`` or
``trust_orchestration_runtime``): its own
``runtime.plugins.shell.allowed_commands`` intersects with the host's pin
rather than replacing it — one of the two ``runtime:`` leaves a trusted
document cannot simply overwrite, the ``service`` plugin's
``allowed_commands`` pin being the other (see
``cli.effective_settings._CEILING_LIST_KEYS``).

AC C.5: a non-allowlisted command must be rejected before any side
effect — the binary is never invoked when the command isn't allowed.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from ._subprocess import COMMAND_PARAMS, parse_mode, resolve_binary, run_binary
from .base import ToolResult, _as_bool
from .tool_params import Param, ToolParams

_DEFAULT_ALLOWED: tuple[str, ...] = (
    "ls", "cat", "head", "tail", "wc", "echo", "pwd", "date",
)

_DANGEROUS_ARG_CHARS: tuple[str, ...] = ("\x00", "\n")


def is_bare_command_name(command: str) -> bool:
    """Whether *command* is a bare name a shell-allowlist entry can match:
    no slashes, whitespace or shell metacharacters -- alphanumerics plus
    ``-``/``_`` (covers binaries like ``yt-dlp``, ``mediainfo``). A path is
    never a bare name, so it can never be "in the list" (#772).
    """
    return command.replace("-", "").replace("_", "").isalnum()


PARAMS = ToolParams(
    group="Programs, agents and other tools",
    about="Runs one program from a list of allowed ones.",
    takes=(
        Param("command", "text", "The name of the program, without a path. It has to be in `allowed_commands`.", needed=True),
        *(param for param in COMMAND_PARAMS if param.name != "args"),
        Param("args", "list[text]", "What comes after the program, one text for each word. There is no shell, so `|`, `>` and `*` mean nothing special.", default_about="nothing", any_entries=True),
        Param("allowed_commands", "list[text]", "The programs that the step may run, in place of the default ones. Your config can allow fewer, never more. Write them out: a template, a `{from: ...}` and `params_json` can't set them.", default=_DEFAULT_ALLOWED, trusted_only="A plan that a model makes during a run can only name programs that your config or a `shell` step of your own document allows."),
    ),
    electricity=True,
    example="""
- type: tool
  name: lines
  provider: shell
  params:
    command: wc
    args: ["-l", "notes.txt"]
""",
)


@dataclass(frozen=True)
class ShellPlugin:
    name: str = "shell"
    #: Host-level pin from ``runtime.plugins.shell.allowed_commands``.
    #: ``None`` means no pin (today's behaviour); otherwise the effective
    #: allowlist is this set intersected with the effect's own list.
    pinned_allowed_commands: tuple[str, ...] | None = None

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
        on_live: Callable[[dict[str, Any] | None], None] | None = None,
        scrub_secrets: Callable[[str], str] | None = None,
    ) -> ToolResult:
        command = params.get("command")
        if not isinstance(command, str) or not command.strip():
            raise ValueError("shell requires params['command'] as a string.")
        command = command.strip()

        # The command MUST be a bare name — no slashes, whitespace, or
        # shell metacharacters. PATH lookup happens AFTER the allowlist
        # gate, so we don't have to worry about ``./malicious``-style
        # escapes.
        if not is_bare_command_name(command):
            raise ValueError(
                f"shell: command {command!r} must be alphanumeric "
                "(with optional -_); use args for everything else."
            )

        allowed = params.get("allowed_commands")
        if allowed is None:
            allowed_set = set(_DEFAULT_ALLOWED)
        else:
            if not isinstance(allowed, list) or not all(
                isinstance(a, str) for a in allowed
            ):
                raise ValueError(
                    "shell: params['allowed_commands'] must be a list of strings."
                )
            allowed_set = set(allowed)

        effect_allowed_set = set(allowed_set)
        if self.pinned_allowed_commands is not None:
            allowed_set &= set(self.pinned_allowed_commands)

        if command not in allowed_set:
            if (
                self.pinned_allowed_commands is not None
                and command in effect_allowed_set
            ):
                raise PermissionError(
                    f"shell: command {command!r} is blocked by the host's "
                    f"runtime.plugins.shell.allowed_commands pin "
                    f"{sorted(self.pinned_allowed_commands)}; adding it to "
                    "params['allowed_commands'] cannot widen past the pin."
                )
            raise PermissionError(
                f"shell: command {command!r} not in allowlist "
                f"{sorted(allowed_set)}. Add it via params['allowed_commands'] "
                "or pick a different command."
            )

        parse_json = parse_mode(params, plugin_name="shell")

        args = params.get("args") or []
        if not isinstance(args, list):
            raise ValueError("shell: params['args'] must be a list.")
        for i, a in enumerate(args):
            s = str(a)
            for bad in _DANGEROUS_ARG_CHARS:
                if bad in s:
                    raise ValueError(
                        f"shell: args[{i}] contains forbidden char {bad!r}."
                    )

        binary = resolve_binary([command])
        if binary is None:
            raise RuntimeError(f"shell: command {command!r} not found on PATH.")

        return run_binary(
            binary=binary,
            args=[str(a) for a in args],
            cwd=params.get("cwd"),
            stdin=params.get("stdin"),
            timeout_seconds=timeout_seconds,
            allow_nonzero=_as_bool(params.get("allow_nonzero")),
            parse_json=parse_json,
            on_live=on_live,
            scrub_secrets=scrub_secrets,
        )

    def check(self) -> CheckResult:
        # The shell plugin itself has no binary — its allowlist is
        # checked at execute time. Report ok; preflight surfaces nothing.
        return CheckResult(
            ok=True,
            missing=[],
            message=(
                "shell allowlist defaults to read-only commands; pass "
                "params['allowed_commands'] to broaden per-effect."
            ),
        )
