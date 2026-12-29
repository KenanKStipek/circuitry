"""Adapter for Replicate (replicate.com) — community-hosted models with
its own asynchronous predictions API.

Authentication: ``REPLICATE_API_TOKEN`` (https://replicate.com/account/api-tokens).

Replicate's wire format isn't OpenAI-compatible: predictions are POSTed
to ``/v1/models/{owner}/{name}/predictions`` (or ``/v1/predictions``
with a ``version`` field for pinned model versions). The default async
flow returns ``status: starting`` and requires polling. This adapter
uses the ``Prefer: wait=N`` header so the response holds open until the
prediction completes (or the wait window elapses) — yielding a
synchronous-feeling call within ``timeout_seconds`` without explicit
polling. If the prediction is still running at the wait deadline the
adapter raises with the prediction id so callers can resume.

Models are identified as ``{owner}/{name}`` (e.g.
``meta/meta-llama-3-70b-instruct``). Output is concatenated from the
prediction's ``output`` array (Replicate streams completion tokens).
"""

from __future__ import annotations

import json
import os
import re
import shutil
from dataclasses import dataclass

from ..curl_support import curl_error_code, curl_failure_message, run_curl
from ..default_models import (
    DEFAULT_MODELS,
    built_in_default,
    unknown_default_model_hint,
)
from ..preflight import CheckResult
from ..reply_limit import ReplyLimit, reply_limit
from ._retry import AdapterCallError, classify_curl_exit
from .base import GenerateOptions, GenerateResult, ignored_options_warning

#: ``owner/name``: a part of the address asked, which mustn't lead elsewhere.
_OWNER_AND_NAME = re.compile(r"(?!\.\.?/)[\w.:-]+/(?!\.\.?$)[\w.:-]+", re.ASCII)


@dataclass(frozen=True)
class ReplicateAdapter:
    name: str = "replicate"
    base_url: str = "https://api.replicate.com/v1"
    default_model: str = DEFAULT_MODELS["replicate"]
    api_key_env: str = "REPLICATE_API_TOKEN"

    def reply_limit(self, timeout_seconds: int | None) -> ReplyLimit:
        """See :func:`~circuitry.adapters.base.adapter_reply_limit`."""
        return reply_limit(self.name, timeout_seconds, streamed=False)

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int | None = None,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        api_token = os.environ.get(self.api_key_env, "")
        if not api_token:
            raise RuntimeError(f"replicate: {self.api_key_env} not set.")
        target_model = (model or self.default_model).strip()
        if not _OWNER_AND_NAME.fullmatch(target_model):
            raise ValueError(
                f"replicate: model must be 'owner/name' (got {target_model!r})."
            )

        # Cap the synchronous wait at the lesser of timeout and 60s
        # (Replicate's own per-request hold limit).
        wait = 60 if timeout_seconds is None else max(1, min(int(timeout_seconds), 60))
        url = f"{self.base_url.rstrip('/')}/models/{target_model}/predictions"
        payload = {"input": {"prompt": prompt}}

        try:
            proc = run_curl(
                url=url,
                headers={
                    "Content-Type": "application/json",
                    "Authorization": f"Bearer {api_token}",
                    "Prefer": f"wait={wait}",
                },
                data=json.dumps(payload),
                timeout_seconds=self.reply_limit(timeout_seconds),
            )
        except FileNotFoundError as exc:
            raise RuntimeError("curl is not installed or not on PATH") from exc

        if proc.returncode != 0:
            retry_info = classify_curl_exit(proc.returncode, proc.stderr)
            raise AdapterCallError(
                curl_failure_message(
                    source="replicate",
                    model=target_model,
                    url=url,
                    returncode=proc.returncode,
                    stdout=proc.stdout,
                    stderr=proc.stderr,
                    hint=unknown_default_model_hint(
                        self.name,
                        asked_for=model,
                        built_in=built_in_default(self),
                        status=retry_info.status,
                        body=proc.stdout,
                    ),
                    secrets=[api_token],
                ),
                retry_info=retry_info,
                error_code=curl_error_code(proc.stdout, [api_token]),
            )
        try:
            raw = json.loads(proc.stdout)
        except json.JSONDecodeError as exc:
            raise RuntimeError(
                f"Replicate returned non-JSON response: {proc.stdout[:200]}"
            ) from exc

        status = raw.get("status")
        if status not in ("succeeded", "processing", "starting"):
            err = raw.get("error") or status
            raise RuntimeError(f"Replicate prediction failed: {err}")
        if status != "succeeded":
            pred_id = raw.get("id", "?")
            raise RuntimeError(
                f"Replicate prediction {pred_id!r} did not complete within "
                f"wait={wait}s (status={status!r}). Re-issue with a longer "
                "timeout or poll /v1/predictions/{id}."
            )

        output = raw.get("output", [])
        if isinstance(output, list):
            text = "".join(str(chunk) for chunk in output)
        else:
            text = str(output) if output is not None else ""

        # Replicate doesn't expose token counts on the prediction.
        return GenerateResult(
            text=text.strip(),
            raw=raw,
            tokens_sent=None,
            tokens_received=None,
            warnings=ignored_options_warning(self.name, options),
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if not os.environ.get(self.api_key_env):
            missing.append(f"env:{self.api_key_env}")
        if shutil.which("curl") is None:
            missing.append("binary:curl")
        return CheckResult(ok=not missing, missing=missing)
