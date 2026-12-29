"""GPG tool plugin — encrypt / decrypt / sign / verify via the ``gpg`` binary.

Multi-mode wrapper rather than a raw pass-through: each mode constructs
a sensible argument list so YAML callers don't need to memorise GPG's
flag conventions.

``gpg`` reads the passphrase from a file that only the user can read, in a
temporary folder that is removed when ``gpg`` has ended: other users can see
the arguments of a process. Errors, ``meta.stderr`` and the arguments in
``meta.raw`` show ``***`` in place of the passphrase and of the file.
"""

from __future__ import annotations

import os
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.cancellation import run_tracked, temporary_folder
from ..core.output_limit import OutputLimitExceeded
from ..preflight import CheckResult
from ._subprocess import ProcessExitError, check_binary, resolve_binary
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams

_GPG_CANDIDATES = ("gpg", "gpg2")
_MASK = "***"
_FILE_NAME = "passphrase"


def _checked_passphrase(value: Any) -> str | None:
    if not value:
        return None
    passphrase = str(value)
    if "\n" in passphrase or "\0" in passphrase:
        raise ValueError(
            "gpg: params['passphrase'] must be a single line: gpg reads it only up to "
            "the first line break or null byte. If it comes from a file, remove the "
            "line break at its end."
        )
    return passphrase


def _masked(text: str, passphrase: str | None) -> str:
    # What a process prints has a line break for each carriage return.
    return text.replace(passphrase.replace("\r", "\n"), _MASK) if passphrase else text


def _owner_only(path: str, flags: int) -> int:
    return os.open(path, flags, 0o600)


def _run_gpg(
    cmd: list[str],
    *,
    passphrase: str | None,
    timeout_seconds: int,
    input: str | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run *cmd*, with the name of a file that holds *passphrase* in place of
    the ``***`` after ``--passphrase-file``. The output shows ``***`` for that
    name, and stderr for the passphrase too."""
    if passphrase is None:
        return run_tracked(cmd, timeout=int(timeout_seconds), input=input)

    def write_passphrase(folder: Path) -> None:
        try:
            # The bytes that an argument would have.
            content = os.fsencode(passphrase)
        except UnicodeEncodeError:
            # Its text names the character.
            raise ValueError(
                "gpg: params['passphrase'] has a character that can't be written in this "
                "system's encoding."
            ) from None
        try:
            with open(folder / _FILE_NAME, "xb", opener=_owner_only) as file:
                file.write(content)
        except OSError as exc:
            raise RuntimeError(
                f"gpg: could not write the passphrase to a temporary file: {exc.strerror}"
            ) from None

    with temporary_folder(write_passphrase) as folder:
        file_name = str(folder / _FILE_NAME)
        at = cmd.index("--passphrase-file") + 1
        try:
            proc = run_tracked(
                [*cmd[:at], file_name, *cmd[at + 1 :]],
                timeout=int(timeout_seconds),
                input=input,
            )
        except OutputLimitExceeded as exc:
            shown = {name: text.replace(file_name, _MASK) for name, text in exc.printed.items()}
            exc.printed = {**shown, "stderr": _masked(shown.get("stderr", ""), passphrase)}
            raise
    proc.stdout = proc.stdout.replace(file_name, _MASK)
    proc.stderr = _masked(proc.stderr.replace(file_name, _MASK), passphrase)
    return proc


PARAMS = ToolParams(
    group="This computer and the network",
    about="Encrypts, decrypts, signs and verifies.",
    modes=(
        Mode("encrypt", "Encrypts something, so that only one person can read it."),
        Mode("decrypt", "Makes it readable again."),
        Mode("sign", "Signs something, so that others can tell that it is from you."),
        Mode("verify", "Says whether a signature is right."),
    ),
    default_mode="encrypt",
    takes=(
        Param("input", "text", "The text, or the path of a file (see `from_path`). With `verify`, what was signed. With `from_path` it has to be there.", default="", takes_too=("any",)),
        Param("from_path", "bool", "`input` is the path of a file, and so is `signature`.", default=False),
        Param("output", "text", "The file to write the result to.", modes=("encrypt", "decrypt", "sign"), default_about="the result is the step's `value`; but with `from_path`, `encrypt` and `sign` write a new file beside `input`, and the `value` is empty", leaves_out=True),
        Param("recipient", "text", "Who can read it: the name, address or id of their key.", modes=("encrypt",), needed=True),
        Param("signer", "text", "Whose key to sign with.", modes=("sign",), default_about="your default key", leaves_out=True),
        Param("armor", "bool", "Gives the result as text. Otherwise it is bytes, which only a file (`output`) can hold.", modes=("encrypt", "sign"), default=True),
        Param("detached", "bool", "Gives only the signature, without what was signed.", modes=("sign",), default=False),
        Param("signature", "text", "The signature, or the path of its file (see `from_path`).", modes=("verify",), needed=True),
        Param("passphrase", "text", "The password of the key, on one line. `gpg` reads it from a file that only your user can open, and that is removed afterwards. Don't give it with `cof run -e`: other users of the computer can see that.", default_about="none", takes_too=("any",)),
    ),
    programs=_GPG_CANDIDATES,
    electricity=True,
    example="""
- type: tool
  name: secret
  provider: gpg
  params:
    mode: encrypt
    recipient: ann@example.com
    input: "The code is 1234."
""",
)


@dataclass(frozen=True)
class GpgPlugin:
    name: str = "gpg"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        mode = str(params.get("mode") or "encrypt").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(
                f"gpg: mode must be one of {PARAMS.mode_names}, got {mode!r}"
            )

        binary = resolve_binary(_GPG_CANDIDATES)
        if binary is None:
            raise RuntimeError("gpg: binary not found on PATH.")

        from_path = _as_bool(params.get("from_path"))
        passphrase = _checked_passphrase(params.get("passphrase"))
        cmd: list[str] = [binary, "--batch", "--yes", "--quiet"]
        if passphrase:
            cmd += ["--pinentry-mode", "loopback", "--passphrase-file", _MASK]
        if _as_bool(params.get("armor"), default=True) and mode in ("encrypt", "sign"):
            cmd.append("--armor")

        if mode == "encrypt":
            recipient = params.get("recipient")
            if not isinstance(recipient, str) or not recipient:
                raise ValueError("gpg encrypt: params['recipient'] required.")
            cmd += ["--recipient", recipient, "--encrypt"]
        elif mode == "decrypt":
            cmd += ["--decrypt"]
        elif mode == "sign":
            signer = params.get("signer")
            if isinstance(signer, str) and signer:
                cmd += ["--local-user", signer]
            cmd += ["--detach-sign"] if _as_bool(params.get("detached")) else ["--sign"]
        else:  # verify
            sig = params.get("signature")
            if not isinstance(sig, str) or not sig:
                raise ValueError("gpg verify: params['signature'] required.")

        output_path = params.get("output")
        if isinstance(output_path, str) and output_path:
            cmd += ["--output", output_path]

        # Build subprocess invocation. For verify we need to manage
        # signature + signed data separately; for the others the input
        # comes via stdin or as a file argument.
        try:
            if mode == "verify":
                return _run_verify(
                    binary=binary,
                    base_cmd=cmd,
                    passphrase=passphrase,
                    params=params,
                    from_path=from_path,
                    timeout_seconds=timeout_seconds,
                )

            if from_path:
                src = params.get("input")
                if not isinstance(src, str) or not src:
                    raise ValueError(
                        "gpg: from_path=True requires params['input'] path."
                    )
                cmd.append(str(Path(src).expanduser()))
                proc = _run_gpg(
                    cmd, passphrase=passphrase, timeout_seconds=timeout_seconds
                )
            else:
                payload = params.get("input")
                if payload is None:
                    payload = ""
                if not isinstance(payload, str):
                    raise ValueError(
                        "gpg in-memory mode: params['input'] must be str."
                    )
                proc = _run_gpg(
                    cmd,
                    passphrase=passphrase,
                    timeout_seconds=timeout_seconds,
                    input=payload,
                )
        except subprocess.TimeoutExpired as exc:
            raise RuntimeError(
                f"gpg exceeded timeout of {timeout_seconds}s"
            ) from exc

        return _build_result(
            mode=mode, params=params, cmd=cmd, proc=proc, passphrase=passphrase
        )

    def check(self) -> CheckResult:
        return check_binary(_GPG_CANDIDATES, label="gpg")


def _run_verify(
    *,
    binary: str,
    base_cmd: list[str],
    passphrase: str | None,
    params: dict[str, Any],
    from_path: bool,
    timeout_seconds: int,
) -> ToolResult:
    """``gpg --verify`` takes the signature path as the first positional
    argument and (optionally) the signed-data path as the second.

    For the in-memory case we materialise the inputs to temp files
    because ``gpg`` won't accept both via stdin simultaneously.
    """
    sig = params["signature"]
    payload = params.get("input")
    cmd = [*base_cmd, "--verify"]

    with tempfile.TemporaryDirectory() as tmp_dir:
        if from_path:
            sig_path = str(Path(sig).expanduser())
            data_path = str(Path(payload).expanduser()) if isinstance(payload, str) else None
        else:
            sig_path = str(Path(tmp_dir) / "sig.asc")
            Path(sig_path).write_text(str(sig), encoding="utf-8")
            data_path = str(Path(tmp_dir) / "data.txt")
            Path(data_path).write_text(
                str(payload) if payload is not None else "", encoding="utf-8"
            )
        cmd.append(sig_path)
        if data_path:
            cmd.append(data_path)
        proc = _run_gpg(cmd, passphrase=passphrase, timeout_seconds=timeout_seconds)
    # gpg --verify exits 0 on good sig, non-zero on bad. We surface this
    # as exit_code rather than raising — orchestration decides.
    return ToolResult(
        value=proc.returncode == 0,
        raw={"args": cmd[1:], "binary": binary},
        stdout=proc.stdout,
        stderr=proc.stderr,
        exit_code=proc.returncode,
    )


def _build_result(
    *,
    mode: str,
    params: dict[str, Any],
    cmd: list[str],
    proc: subprocess.CompletedProcess[str],
    passphrase: str | None,
) -> ToolResult:
    if proc.returncode != 0:
        err = (proc.stderr or _masked(proc.stdout, passphrase)).strip()
        raise ProcessExitError(
            f"gpg failed (exit {proc.returncode}): {err}", exit_code=proc.returncode
        )

    output_path = params.get("output")
    if isinstance(output_path, str) and output_path:
        # Output went to file — surface the path.
        value: Any = output_path
    else:
        value = proc.stdout

    return ToolResult(
        value=value,
        raw={"mode": mode, "args": cmd[1:]},
        stdout=proc.stdout,
        stderr=proc.stderr,
        exit_code=proc.returncode,
    )
