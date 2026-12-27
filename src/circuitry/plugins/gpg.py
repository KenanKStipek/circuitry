"""GPG tool plugin — encrypt / decrypt / sign / verify via the ``gpg`` binary.

Multi-mode wrapper rather than a raw pass-through: each mode constructs
a sensible argument list so YAML callers don't need to memorise GPG's
flag conventions.

Params:
  - ``mode``: ``"encrypt" | "decrypt" | "sign" | "verify"``.
  - ``input``: payload (string) when ``from_path`` is False (default),
    else a path to read.
  - ``output`` (optional): path to write result to.
  - ``recipient`` (encrypt): public-key UID.
  - ``signer`` (sign): private-key UID (omit for default key).
  - ``armor`` (encrypt/sign, bool, default True): produce ASCII-armored
    output.
  - ``detached`` (sign, bool, default False): produce a detached
    signature.
  - ``signature`` (verify, str|path): signature to verify against.
  - ``passphrase`` (optional): for non-interactive operations. Passed
    in a file (``--passphrase-file``) that only the user can read and that
    is gone when the step ends, since every user of the computer can see a
    command's arguments. Errors and ``meta.stderr`` show ``***`` in its
    place, and the arguments in ``meta.raw`` in place of that file.
  - ``from_path`` (bool, default False).
"""

from __future__ import annotations

import os
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.cancellation import run_tracked
from ..preflight import CheckResult
from ._subprocess import ProcessExitError, check_binary, resolve_binary
from .base import ToolResult, _as_bool

_GPG_CANDIDATES = ("gpg", "gpg2")
_VALID_MODES = ("encrypt", "decrypt", "sign", "verify")
_MASK = "***"


def _passphrase_file(folder: str, passphrase: Any) -> str:
    """A file in *folder* with the passphrase, for ``gpg`` to read."""
    path = os.path.join(folder, "passphrase")
    with open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as file:
        file.write(os.fsencode(str(passphrase)))
    return path


def _recorded_args(cmd: list[str], passphrase: Any) -> list[str]:
    """*cmd*'s arguments as ``meta.raw`` records them: the file with the
    passphrase is another one in every run, and gone after it."""
    args = cmd[1:]
    if passphrase:
        args[args.index("--passphrase-file") + 1] = _MASK
    return args


def _masked(text: str, passphrase: Any) -> str:
    return text.replace(str(passphrase), _MASK) if passphrase else text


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
        if mode not in _VALID_MODES:
            raise ValueError(
                f"gpg: mode must be one of {_VALID_MODES}, got {mode!r}"
            )

        binary = resolve_binary(_GPG_CANDIDATES)
        if binary is None:
            raise RuntimeError("gpg: binary not found on PATH.")

        cmd: list[str] = [binary, "--batch", "--yes", "--quiet"]
        passphrase = params.get("passphrase")
        if not passphrase:
            return self._run(cmd, mode, params, timeout_seconds)
        # Only its user can open the folder, and it is gone on every way out.
        with tempfile.TemporaryDirectory() as folder:
            file = _passphrase_file(folder, passphrase)
            cmd += ["--pinentry-mode", "loopback", "--passphrase-file", file]
            return self._run(cmd, mode, params, timeout_seconds)

    def _run(
        self, cmd: list[str], mode: str, params: dict[str, Any], timeout_seconds: int
    ) -> ToolResult:
        """Runs *cmd*, a ``gpg`` that has its passphrase, in *mode*."""
        from_path = _as_bool(params.get("from_path"))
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
                    binary=cmd[0],
                    base_cmd=cmd,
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
                proc = run_tracked(cmd, timeout=int(timeout_seconds))
            else:
                payload = params.get("input")
                if payload is None:
                    payload = ""
                if not isinstance(payload, str):
                    raise ValueError(
                        "gpg in-memory mode: params['input'] must be str."
                    )
                proc = run_tracked(cmd, timeout=int(timeout_seconds), input=payload)
        except subprocess.TimeoutExpired as exc:
            raise RuntimeError(
                f"gpg exceeded timeout of {timeout_seconds}s"
            ) from exc

        return _build_result(
            mode=mode, params=params, cmd=cmd, proc=proc, passphrase=params.get("passphrase")
        )

    def check(self) -> CheckResult:
        return check_binary(_GPG_CANDIDATES, label="gpg")


def _run_verify(
    *,
    binary: str,
    base_cmd: list[str],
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
    passphrase = params.get("passphrase")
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
        proc = run_tracked(cmd, timeout=int(timeout_seconds))
    # gpg --verify exits 0 on good sig, non-zero on bad. We surface this
    # as exit_code rather than raising — orchestration decides.
    return ToolResult(
        value=proc.returncode == 0,
        raw={"args": _recorded_args(cmd, passphrase), "binary": binary},
        stdout=proc.stdout,
        stderr=_masked(proc.stderr, passphrase),
        exit_code=proc.returncode,
    )


def _build_result(
    *,
    mode: str,
    params: dict[str, Any],
    cmd: list[str],
    proc: subprocess.CompletedProcess[str],
    passphrase: Any,
) -> ToolResult:
    if proc.returncode != 0:
        err = _masked((proc.stderr or proc.stdout or "").strip(), passphrase)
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
        raw={"mode": mode, "args": _recorded_args(cmd, passphrase)},
        stdout=proc.stdout,
        stderr=_masked(proc.stderr, passphrase),
        exit_code=proc.returncode,
    )
