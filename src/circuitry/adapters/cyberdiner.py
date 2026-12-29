"""Adapter for CyberDiner — a job-queue LLM broker.

CyberDiner's expo API is a job queue: a prompt is submitted as a job and
the result is fetched by polling — expo has no single blocking
completion endpoint. This adapter hides that behind circuitry's
synchronous ``generate()``: submit, poll, block until the job completes,
then return the text. That is exactly what cookd's own ``ask`` command
does (``apps/cook/cookd/src/commands/ask.rs`` in
KenanKStipek/CyberDiner), using the same two endpoints: ``POST
{expo_url}/beta/jobs`` with ``{prompt, tierName}`` and a bearer token
returns a ``jobId``; ``GET {expo_url}/beta/jobs/{jobId}`` is polled
(default every 500ms) until the job leaves the in-flight states
(``pending``/``assigned``/``running``) and reaches a terminal one
(``complete``/``completed``/``failed``/``cancelled``/``timedOut``). No
asyncio, no threads — a prompt effect simply blocks like it does on every
other adapter.

``timedOut`` is expo's own verdict, not ours: its timeout service retires
a job no cook claimed within ~5 minutes (``job.timed_out``,
``reason=claim_timeout``). Treating it as terminal is what keeps a dead
job from being polled until this client's much longer
``timeout_seconds`` expires, under an error message that blames the
client's clock for a server-side outcome.

Wire format — ground truth is ``apps/expo/src/models/job.rs`` in
KenanKStipek/CyberDiner, which carries ``#[serde(rename_all =
"camelCase")]`` and returns every job inside an ``ApiEnvelope``:

* request:  ``{"prompt": ..., "tierName": ...}`` (expo also accepts an
  optional ``priority`` of ``normal``/``fast``; the adapter omits it —
  a future ``runtime.adapters.cyberdiner.priority`` config knob)
* response: ``{"data": {"jobId", "status", "tierName", "priority",
  "prompt", "createdAt", "result", "tokensProcessed", "durationMs",
  "completedAt", "assignedAt", "errorCode", "errorMessage"}}`` — for
  both the create call and every poll.

Two spellings of terminal success are accepted: cookd's client checks
``complete`` while expo's ``ReportResultRequest`` writes ``completed``.
Accepting both is deliberate defensiveness, not indecision.

Authentication: a CyberDiner API key (``ck_...``, minted via expo's
``api_keys`` routes or the web app), supplied as
``runtime.adapters.cyberdiner.token``. The adapter treats it as an
opaque bearer string — no prefix validation; expo's auth middleware
decides what's valid.

Uses stdlib ``urllib.request`` only (see ``plugins/http.py`` for the
same idiom) — no new dependency for a single job-broker adapter.

Backpressure: ``max_in_flight`` (0 = unbounded, the default) bounds how many
``generate()`` calls may hold a submitted-but-not-yet-terminal job at once,
enforced with a ``threading.Semaphore`` shared across every call on this
adapter instance. A caller that fans out more concurrent iterations than the
fleet can actually service within expo's ~5 minute claim window (an
orchestration ``loop: flow: tree`` submits up to ``max_concurrency`` jobs the
moment a worker frees up, with no ramp-up) drives the excess straight into
``timedOut``/``reason=claim_timeout`` — the queued caller waits for a permit
instead, so the next submission only fires once a job actually completes
(circuitry#77 / CyberDiner orders 17542, 17675, 17685).
"""

from __future__ import annotations

import json
import threading
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field, replace
from typing import Any

from .. import http_conventions
from ..core.cancellation import acquire_promptly
from ..curl_support import redact_host_url
from ..preflight import CheckResult
from ..reply_limit import ReplyLimit, reply_limit
from .base import GenerateOptions, GenerateResult, ignored_options_warning

#: Terminal success. Both spellings are real: cookd's client polls for
#: ``complete``, expo's ``ReportResultRequest`` writes ``completed``.
_SUCCESS_STATUSES = frozenset({"complete", "completed"})

#: Terminal *server-side* timeout: expo's timeout service moves a job no
#: cook claimed in time (~5 minutes) out of the queue and emits
#: ``job.timed_out`` with ``reason=claim_timeout``. Polling past that point
#: is polling a job expo has already declared dead, so it is terminal here
#: too — see ``_normalize_status`` for why one key covers every spelling.
_TIMED_OUT_STATUSES = frozenset({"timedout"})

_TERMINAL_STATUSES = (
    _SUCCESS_STATUSES | _TIMED_OUT_STATUSES | frozenset({"failed", "cancelled"})
)

#: Tier names expo seeds a deployment with. Suggestions only — expo's
#: ``tier_service`` is the authority, a deployment can define others, and
#: ``valid_tiers`` in config supersedes this list when set.
SEED_TIERS: tuple[str, ...] = (
    "cheap",
    "fast-cheap",
    "fast",
    "good-cheap",
    "good",
    "good-fast",
    "alpha",
)


def _resolve_tier(
    model: str,
    default_tier: str,
    valid_tiers: tuple[str, ...] = (),
    *,
    adapter_name: str = "cyberdiner",
) -> str:
    """Map an orchestration ``model:`` onto a CyberDiner tier name.

    The tier vocabulary belongs to the network, not to this client: expo's
    ``tier_service::validate_tier`` is the authority, and its 400 already
    surfaces through the adapter's actionable HTTP error path. So any
    non-empty tier passes through untouched. Set ``valid_tiers`` in adapter
    config to opt into client-side validation against a known list.
    """
    tier = (model or "").strip() or (default_tier or "").strip()
    if not tier:
        raise ValueError(
            f"{adapter_name}: no tier resolved. Pin `model:` in the "
            f"orchestration or set runtime.adapters.{adapter_name}.default_tier."
        )
    if valid_tiers and tier not in valid_tiers:
        valid = ", ".join(valid_tiers)
        raise ValueError(
            f"{adapter_name}: unknown tier {tier!r}. Configured "
            f"runtime.adapters.{adapter_name}.valid_tiers: {valid}."
        )
    return tier


def _unwrap(body: dict[str, Any], url: str) -> dict[str, Any]:
    """Peel expo's ``ApiEnvelope`` off a job response.

    Every expo job route answers ``{"data": {...}}``. A response without
    that envelope means we are not talking to the API we think we are —
    say so, rather than letting a ``.get()`` chain silently produce an
    empty completion.
    """
    data = body.get("data")
    if not isinstance(data, dict):
        raise RuntimeError(
            f"cyberdiner: response from {http_conventions.redact_request_url(url)} is not a "
            "CyberDiner job envelope — expected a top-level `data` object (expo wraps "
            f"every job in ApiEnvelope). Got: {json.dumps(body)[:200]}"
        )
    return data


def _normalize_status(status: Any) -> str:
    """Fold a wire status onto a comparison key: lowercase, alphanumerics only.

    expo's job model carries ``#[serde(rename_all = "camelCase")]``, so its
    ``TimedOut`` variant should reach us as ``timedOut`` — but the same
    state is spelled ``TimedOut`` in the Rust enum and ``timed_out`` in the
    ``job.timed_out`` event name, and this client cannot see which one a
    given deployment serializes. Every spelling lands on one key, which is
    the same defensiveness already applied to ``complete``/``completed``:
    the cost of accepting a variant expo never sends is zero, and the cost
    of missing the one it does send is a ten-minute hang per dead job.
    """
    return "".join(ch for ch in str(status or "").lower() if ch.isalnum())


def _error_detail(job: dict[str, Any]) -> str:
    """Trailing ``(errorCode=…, errorMessage=…)`` for whichever expo sent."""
    parts = [
        f"{key}={value!r}"
        for key in ("errorCode", "errorMessage")
        if (value := job.get(key))
    ]
    return f" ({', '.join(parts)})" if parts else ""


def _as_int(value: Any) -> int | None:
    """Coerce a JSON number to ``int``, or ``None`` if it isn't one."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    return int(value)


@dataclass(frozen=True)
class CyberdinerAdapter:
    name: str = "cyberdiner"
    expo_url: str = ""
    token: str = ""
    default_tier: str = "cheap"
    # Empty = pass-through: the network validates tier names. Populate it
    # (from config) only to fail fast against a known-good list.
    valid_tiers: tuple[str, ...] = ()
    poll_interval_ms: int = 500
    # Per-HTTP-request socket timeout; distinct from generate()'s
    # timeout_seconds, which bounds the whole submit+poll sequence.
    timeout_seconds: int = 30
    # Max jobs this adapter instance will hold in flight at once. 0 (default)
    # is unbounded — opt in when a caller's loop concurrency can outpace the
    # fleet's actual claim rate.
    max_in_flight: int = 0
    _in_flight: threading.Semaphore | None = field(
        default=None, init=False, repr=False, compare=False
    )

    def __post_init__(self) -> None:
        if self.max_in_flight > 0:
            object.__setattr__(
                self, "_in_flight", threading.Semaphore(self.max_in_flight)
            )

    def _request(
        self,
        *,
        method: str,
        url: str,
        payload: dict[str, Any] | None,
        timeout: float,
    ) -> dict[str, Any]:
        # Checked and proxied the same way the `http` tool is -- never
        # urllib's own default opener, which would decide the proxy
        # under its own, different convention and let a `file://`
        # `expo_url` read a local file (issue #778).
        http_conventions.check_url(url)
        display_url = http_conventions.redact_request_url(url)
        body = json.dumps(payload).encode("utf-8") if payload is not None else None
        # Userinfo stripped before urllib ever sees it (issue #778):
        # `Request.host` keeps it verbatim otherwise, so a userinfo
        # with no port (`http://user:pass@host/`) reaches `http.client`
        # unstripped and raises its own credential-bearing
        # `InvalidURL("nonnumeric port: ...")`.
        req = urllib.request.Request(
            http_conventions.strip_request_url_userinfo(url), data=body, method=method
        )
        req.add_header("Authorization", f"Bearer {self.token}")
        if body is not None:
            req.add_header("Content-Type", "application/json")

        try:
            with http_conventions.open_with_proxy_rule(req, timeout=timeout) as resp:
                text = resp.read().decode("utf-8", errors="replace")
        except urllib.error.HTTPError as exc:
            detail = ""
            try:
                detail = exc.read().decode("utf-8", errors="replace") if exc.fp else ""
            except Exception:
                detail = ""
            raise RuntimeError(
                f"cyberdiner: HTTP {exc.code} from {display_url}: {exc.reason}"
                + (f" — {detail}" if detail else "")
            ) from exc
        except urllib.error.URLError as exc:
            raise RuntimeError(
                f"cyberdiner: request to {display_url} failed: {exc.reason}"
            ) from exc

        try:
            return dict(json.loads(text)) if text else {}
        except json.JSONDecodeError as exc:
            raise RuntimeError(
                f"cyberdiner: non-JSON response from {display_url}: {text[:200]}"
            ) from exc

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
        sem = self._in_flight
        if sem is None:
            result = self._generate(
                model=model, prompt=prompt, timeout_seconds=timeout_seconds
            )
        else:
            acquire_promptly(sem)
            try:
                result = self._generate(
                    model=model, prompt=prompt, timeout_seconds=timeout_seconds
                )
            finally:
                sem.release()
        # A job carries only a prompt and a tier.
        return replace(result, warnings=ignored_options_warning(self.name, options))

    def _generate(
        self, *, model: str, prompt: str, timeout_seconds: int | None = None
    ) -> GenerateResult:
        if not self.expo_url:
            raise RuntimeError(
                f"{self.name}: expo_url not configured. Set "
                f"runtime.adapters.{self.name}.expo_url to your CyberDiner "
                "expo deployment's root URL."
            )
        if not self.token:
            raise RuntimeError(
                f"{self.name}: token not configured. Set "
                f"runtime.adapters.{self.name}.token to a CyberDiner API key "
                "(ck_...), minted via expo's api_keys routes or the web app."
            )

        tier = _resolve_tier(
            model, self.default_tier, tuple(self.valid_tiers), adapter_name=self.name
        )
        base = self.expo_url.rstrip("/")
        limit = self.reply_limit(timeout_seconds)
        assert limit.whole is not None
        req_timeout = max(0.001, min(float(self.timeout_seconds), limit.whole))
        deadline = time.monotonic() + limit.whole

        submit_url = f"{base}/beta/jobs"
        job = _unwrap(
            self._request(
                method="POST",
                url=submit_url,
                payload={"prompt": prompt, "tierName": tier},
                timeout=req_timeout,
            ),
            submit_url,
        )
        job_id = job.get("jobId")
        if not job_id:
            raise RuntimeError(f"cyberdiner: submit response missing jobId: {job!r}")

        poll_url = f"{base}/beta/jobs/{job_id}"
        poll_interval_seconds = max(0.0, self.poll_interval_ms) / 1000.0
        status = job.get("status")
        while _normalize_status(status) not in _TERMINAL_STATUSES:
            if time.monotonic() >= deadline:
                raise RuntimeError(
                    f"cyberdiner: job {job_id} wasn't complete in time "
                    f"(last status={status!r}): {limit.whole_words()}"
                )
            time.sleep(poll_interval_seconds)
            if time.monotonic() >= deadline:
                raise RuntimeError(
                    f"cyberdiner: job {job_id} wasn't complete in time "
                    f"(last status={status!r}): {limit.whole_words()}"
                )
            job = _unwrap(
                self._request(
                    method="GET",
                    url=poll_url,
                    payload=None,
                    timeout=req_timeout,
                ),
                poll_url,
            )
            status = job.get("status")

        terminal = _normalize_status(status)
        if terminal in _TIMED_OUT_STATUSES:
            raise RuntimeError(
                f"cyberdiner: job {job_id} timed out server-side before being "
                f"claimed (reason=claim_timeout) — no cook served tier "
                f"{tier!r} in time." + _error_detail(job)
            )
        if terminal == "failed":
            error_message = job.get("errorMessage") or "unknown error"
            raise RuntimeError(f"cyberdiner: job {job_id} failed: {error_message}")
        if terminal == "cancelled":
            raise RuntimeError(f"cyberdiner: job {job_id} was cancelled.")

        return GenerateResult(
            text=str(job.get("result") or ""),
            raw={
                "jobId": job_id,
                "status": status,
                "tierName": tier,
                "durationMs": job.get("durationMs"),
                "data": job,
            },
            tokens_sent=None,
            # expo reports one `tokensProcessed` counter per job, not a
            # prompt/completion split, so it lands on tokens_received as an
            # approximation: it includes the prompt's tokens too.
            tokens_received=_as_int(job.get("tokensProcessed")),
        )

    def list_models(self) -> list[str]:
        """Tier names to offer as ``model:`` values.

        The configured ``valid_tiers`` when set — that is this
        deployment's own vocabulary — else the seed names. No network
        call: expo has no tier-listing endpoint, and a picker should not
        need a token to show suggestions.
        """
        return list(self.valid_tiers) if self.valid_tiers else list(SEED_TIERS)

    def check(self) -> CheckResult:
        missing: list[str] = []
        if not self.token:
            missing.append(f"env:CYBERDINER token (runtime.adapters.{self.name}.token)")
        if not self.expo_url:
            missing.append(
                f"env:CYBERDINER expo_url (runtime.adapters.{self.name}.expo_url)"
            )
            return CheckResult(ok=False, missing=missing)

        url = self.expo_url.rstrip("/") + "/beta/jobs"
        try:
            # `check_url` (and the `Request` it guards) now run inside
            # this `try`, never before it (issue #818): a schemeless
            # `expo_url` with no `:` at all used to build a `Request`
            # first, which raises urllib's own bare "unknown url type"
            # uncaught, instead of being reported in the `host:` line
            # below like any other bad `expo_url` (wrong scheme/port)
            # or unusable proxy, which counts as unreachable here too,
            # the same as a connection failure (issue #778).
            http_conventions.check_url(url)
            req = urllib.request.Request(
                http_conventions.strip_request_url_userinfo(url), method="GET"
            )
            req.add_header("Authorization", f"Bearer {self.token}")
            with http_conventions.open_with_proxy_rule(req, timeout=2):
                pass
        except urllib.error.HTTPError:
            # Any HTTP response (even 401/404/405) means the host answered —
            # only connection-level failures count as unreachable.
            pass
        except Exception:
            missing.append(f"host:{redact_host_url(self.expo_url)}")

        return CheckResult(ok=not missing, missing=missing)
