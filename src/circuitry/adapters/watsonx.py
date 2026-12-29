"""Adapter for IBM watsonx.ai — Granite / Llama models via IBM Cloud.

Authentication is two-step: an API key is exchanged with IBM Cloud IAM
for a short-lived (~60 min) bearer token, which is then sent on the
generation request. Tokens are cached in-process keyed by the API key,
so successive runs in the same Python session reuse the token until
its expiry.

Required env:
  - ``WATSONX_API_KEY`` — IBM Cloud API key.
  - ``WATSONX_PROJECT_ID`` — watsonx.ai project the request runs against.

Optional:
  - ``WATSONX_REGION`` (default ``us-south``) — selects the ML endpoint.
    Override ``base_url`` for non-region or staging endpoints.
  - ``WATSONX_API_VERSION`` (default ``2024-03-14``).
  - ``runtime.adapters.watsonx.api_key_env`` — reads the IBM Cloud API key
    from a different variable (default ``WATSONX_API_KEY``).

Wire format is watsonx-native (``/ml/v1/text/generation``). The ``model``
parameter maps to ``model_id`` and the prompt becomes ``input``.
"""

from __future__ import annotations

import json
import os
import shutil
import threading
import time
from dataclasses import dataclass
from typing import Any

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

# Module-level token cache: api_key -> (token, expires_at_epoch_seconds).
# A 5-minute buffer is subtracted from the IAM-reported lifetime so we
# never use a token that's about to expire mid-flight.
_TOKEN_CACHE: dict[str, tuple[str, float]] = {}
_TOKEN_LOCK = threading.Lock()
_TOKEN_TTL_BUFFER_SECONDS = 300
#: For the token, which is no call to a model, when nobody set a limit.
_TOKEN_TIMEOUT_SECONDS = 120


def _exchange_iam_token(api_key: str, *, timeout_seconds: int) -> tuple[str, float]:
    url = "https://iam.cloud.ibm.com/identity/token"
    # The apikey form field is a secret: it goes on stdin with the rest of
    # the body, never as a `-d` argument.
    body = "grant_type=urn:ibm:params:oauth:grant-type:apikey&apikey=" + api_key
    try:
        proc = run_curl(
            url=url,
            headers={"Content-Type": "application/x-www-form-urlencoded"},
            data=body,
            timeout_seconds=timeout_seconds,
        )
    except FileNotFoundError as exc:
        raise RuntimeError("curl is not installed or not on PATH") from exc
    if proc.returncode != 0:
        raise AdapterCallError(
            curl_failure_message(
                source="watsonx-iam",
                model=None,
                url=url,
                returncode=proc.returncode,
                stdout=proc.stdout,
                stderr=proc.stderr,
                secrets=[api_key],
            ),
            retry_info=classify_curl_exit(proc.returncode, proc.stderr),
            error_code=curl_error_code(proc.stdout, [api_key]),
        )
    try:
        raw = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"watsonx IAM returned non-JSON response: {proc.stdout[:200]}"
        ) from exc
    token = raw.get("access_token")
    expires_in = int(raw.get("expires_in", 3600))
    if not isinstance(token, str) or not token:
        raise RuntimeError(f"watsonx IAM response missing access_token: {raw}")
    expires_at = time.time() + max(60, expires_in - _TOKEN_TTL_BUFFER_SECONDS)
    return (token, expires_at)


def _get_token(api_key: str, *, timeout_seconds: int) -> str:
    with _TOKEN_LOCK:
        cached = _TOKEN_CACHE.get(api_key)
        if cached is not None and cached[1] > time.time():
            return cached[0]
        token, expires_at = _exchange_iam_token(
            api_key, timeout_seconds=timeout_seconds
        )
        _TOKEN_CACHE[api_key] = (token, expires_at)
        return token


@dataclass(frozen=True)
class WatsonXAdapter:
    name: str = "watsonx"
    base_url: str = ""  # resolved from WATSONX_REGION when empty
    default_model: str = DEFAULT_MODELS["watsonx"]
    api_version: str = "2024-03-14"
    api_key_env: str = "WATSONX_API_KEY"

    def _resolve_base_url(self) -> str:
        if self.base_url:
            return self.base_url.rstrip("/")
        region = os.environ.get("WATSONX_REGION", "us-south").strip() or "us-south"
        return f"https://{region}.ml.cloud.ibm.com"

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
        api_key = os.environ.get(self.api_key_env, "")
        if not api_key:
            raise RuntimeError(f"watsonx: {self.api_key_env} not set.")
        project_id = os.environ.get("WATSONX_PROJECT_ID", "")
        if not project_id:
            raise RuntimeError("watsonx: WATSONX_PROJECT_ID not set.")

        token = _get_token(
            api_key,
            timeout_seconds=(
                _TOKEN_TIMEOUT_SECONDS if timeout_seconds is None else timeout_seconds
            ),
        )
        target_model = model or self.default_model
        api_version = (
            os.environ.get("WATSONX_API_VERSION") or self.api_version
        )

        url = (
            f"{self._resolve_base_url()}/ml/v1/text/generation"
            f"?version={api_version}"
        )
        payload: dict[str, Any] = {
            "model_id": target_model,
            "input": prompt,
            "project_id": project_id,
        }

        try:
            proc = run_curl(
                url=url,
                headers={
                    "Content-Type": "application/json",
                    "Authorization": f"Bearer {token}",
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
                    source="watsonx",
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
                    secrets=[api_key, token],
                ),
                retry_info=retry_info,
                error_code=curl_error_code(proc.stdout, [api_key, token]),
            )

        try:
            raw = json.loads(proc.stdout)
        except json.JSONDecodeError as exc:
            raise RuntimeError(
                f"watsonx returned non-JSON response: {proc.stdout[:200]}"
            ) from exc

        results = raw.get("results") or []
        text = ""
        tokens_sent: int | None = None
        tokens_received: int | None = None
        if isinstance(results, list) and results:
            first = results[0] if isinstance(results[0], dict) else {}
            text = str(first.get("generated_text", "") or "")
            tokens_sent = first.get("input_token_count")
            tokens_received = first.get("generated_token_count")

        return GenerateResult(
            text=text.strip() if text else "",
            raw=raw,
            tokens_sent=int(tokens_sent) if isinstance(tokens_sent, int) else None,
            tokens_received=int(tokens_received)
            if isinstance(tokens_received, int)
            else None,
            warnings=ignored_options_warning(self.name, options),
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if not os.environ.get(self.api_key_env):
            missing.append(f"env:{self.api_key_env}")
        if not os.environ.get("WATSONX_PROJECT_ID"):
            missing.append("env:WATSONX_PROJECT_ID")
        if shutil.which("curl") is None:
            missing.append("binary:curl")
        return CheckResult(ok=not missing, missing=missing)
