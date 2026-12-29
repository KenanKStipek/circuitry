"""Tests for the CyberDiner adapter (submit/poll job broker).

Fakes every opener's own ``open`` (the adapter now always builds an
explicit opener, the shared proxy rule, rather than calling the bare
``urllib.request.urlopen`` convenience function -- see
``_patch_opener_open``, the same
idiom ``tests/plugins/test_http.py`` uses), and fakes ``time.monotonic``/
``time.sleep`` so poll-cadence and timeout behavior is deterministic
without real delays.
"""

from __future__ import annotations

import io
import itertools
import json as _json
from pathlib import Path
from typing import Any
from urllib.error import HTTPError, URLError

import pytest

from circuitry.adapters.conformance import validate_generate_result
from circuitry.adapters.cyberdiner import CyberdinerAdapter, _resolve_tier
from circuitry.adapters.factory import build_adapter
from circuitry.api import run_orchestration
from circuitry.cli.config import CircuitryConfig, resolve_config
from circuitry.cli.redaction import REDACTED
from circuitry.cli.registry import resolve_bundled
from circuitry.cli.runtime_shim import RunRequest, run

# ---------------------------------------------------------------------------
# urlopen / clock fakes
# ---------------------------------------------------------------------------


class _FakeResponse:
    def __init__(self, *, status: int, body: bytes) -> None:
        self.status = status
        self._body = body
        self.headers: dict[str, str] = {}

    def read(self) -> bytes:
        return self._body

    def __enter__(self) -> _FakeResponse:
        return self

    def __exit__(self, *args: Any) -> None:
        return None


class _ScriptedUrlopen:
    """Returns one canned response per call, in order; records each request."""

    def __init__(self, responses: list[dict[str, Any]]) -> None:
        self._responses = responses
        self.calls: list[dict[str, Any]] = []

    def __call__(self, req: Any, timeout: float = 0) -> _FakeResponse:
        self.calls.append(
            {
                "url": req.full_url,
                "method": req.get_method(),
                "headers": dict(req.header_items()),
                "body": req.data.decode("utf-8") if req.data else None,
                "raw_body": req.data,
                "timeout": timeout,
            }
        )
        idx = len(self.calls) - 1
        payload = self._responses[min(idx, len(self._responses) - 1)]
        return _FakeResponse(status=200, body=_json.dumps(payload).encode("utf-8"))


class _FakeClock:
    def __init__(self, start: float = 0.0) -> None:
        self.now = start

    def monotonic(self) -> float:
        return self.now

    def sleep(self, seconds: float) -> None:
        self.now += seconds


def _patch_opener_open(monkeypatch: pytest.MonkeyPatch, fake: Any) -> None:
    """Replaces every opener's own ``open`` -- a single choke point both
    the bare ``urllib.request.urlopen`` convenience function and an
    explicit ``build_opener(...).open(...)`` call (what
    ``http_conventions.open_with_proxy_rule`` now uses, issue #778) go
    through, so either call shape lands on *fake*.
    """

    def bound(self: Any, req: Any, data: Any = None, timeout: Any = None) -> Any:
        return fake(req, timeout)

    monkeypatch.setattr("urllib.request.OpenerDirector.open", bound)


def _install_clock(monkeypatch: pytest.MonkeyPatch) -> _FakeClock:
    clock = _FakeClock()
    monkeypatch.setattr("circuitry.adapters.cyberdiner.time.monotonic", clock.monotonic)
    monkeypatch.setattr("circuitry.adapters.cyberdiner.time.sleep", clock.sleep)
    return clock


def _job(**fields: Any) -> dict[str, Any]:
    """One expo job response: camelCase fields inside the ``data`` envelope.

    Ground truth: ``apps/expo/src/models/job.rs`` in KenanKStipek/CyberDiner
    (``#[serde(rename_all = "camelCase")]`` + ``ApiEnvelope{data}``). The
    fakes must mirror it exactly — a fake in the wrong shape is how the
    original wire-format bug shipped green.
    """
    return {"data": fields}


def _adapter(**overrides: Any) -> CyberdinerAdapter:
    fields: dict[str, Any] = {
        "expo_url": "https://expo.example.test",
        "token": "ck_test_token_123",
        "default_tier": "cheap",
        "poll_interval_ms": 500,
        "timeout_seconds": 30,
    }
    fields.update(overrides)
    return CyberdinerAdapter(**fields)


# ---------------------------------------------------------------------------
# Tier mapping
# ---------------------------------------------------------------------------


# CyberDiner's seeded tier names (expo `scripts/seed-tiers.sh`).
_REAL_TIERS = [
    "cheap",
    "fast-cheap",
    "fast",
    "good-cheap",
    "good",
    "good-fast",
    "alpha",
]


@pytest.mark.parametrize("tier", _REAL_TIERS)
def test_tier_mapping_real_network_tier_passes_through(tier: str) -> None:
    assert _resolve_tier(tier, "cheap") == tier


def test_tier_mapping_empty_model_uses_default_tier() -> None:
    assert _resolve_tier("", "good") == "good"
    assert _resolve_tier("   ", "good") == "good"


def test_tier_mapping_trims_surrounding_whitespace() -> None:
    assert _resolve_tier("  good-fast \n", "cheap") == "good-fast"


def test_tier_mapping_unknown_tier_passes_through_by_default() -> None:
    """The network owns the tier list — the client must not second-guess it."""
    assert _resolve_tier("tier-that-shipped-yesterday", "cheap") == (
        "tier-that-shipped-yesterday"
    )


def test_tier_mapping_no_tier_at_all_is_actionable() -> None:
    with pytest.raises(ValueError, match="default_tier") as exc:
        _resolve_tier("", "")
    assert "model:" in str(exc.value)


def test_tier_mapping_valid_tiers_opt_in_rejects_unknown_tier() -> None:
    with pytest.raises(ValueError, match="valid_tiers: cheap, good-fast") as exc:
        _resolve_tier("gpt-4o-mini", "cheap", ("cheap", "good-fast"))
    assert "gpt-4o-mini" in str(exc.value)


def test_tier_mapping_valid_tiers_opt_in_allows_listed_tier() -> None:
    assert _resolve_tier("good-fast", "cheap", ("cheap", "good-fast")) == "good-fast"


# ---------------------------------------------------------------------------
# Happy path
# ---------------------------------------------------------------------------


def test_generate_happy_path_submit_poll_complete(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-1", status="pending", tierName="good-fast"),
            _job(jobId="job-1", status="running", tierName="good-fast"),
            _job(
                jobId="job-1",
                status="complete",
                tierName="good-fast",
                result="hello world",
                tokensProcessed=42,
                durationMs=1234,
                completedAt="2026-08-13T00:00:00Z",
                errorCode=None,
                errorMessage=None,
            ),
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter()
    result = adapter.generate(model="good-fast", prompt="hi", timeout_seconds=10)

    assert result.text == "hello world"
    assert result.raw["jobId"] == "job-1"
    assert result.raw["status"] == "complete"
    assert result.raw["tierName"] == "good-fast"
    assert result.raw["durationMs"] == 1234
    # The whole terminal `data` object rides along for anyone who wants it.
    assert result.raw["data"]["completedAt"] == "2026-08-13T00:00:00Z"
    assert result.tokens_sent is None
    assert result.tokens_received == 42
    assert validate_generate_result(result, adapter_name="cyberdiner") == []

    # Submit call.
    submit_call = scripted.calls[0]
    assert submit_call["method"] == "POST"
    assert submit_call["url"] == "https://expo.example.test/beta/jobs"
    assert _json.loads(submit_call["body"]) == {"prompt": "hi", "tierName": "good-fast"}

    # Poll calls hit the jobId endpoint.
    for call in scripted.calls[1:]:
        assert call["method"] == "GET"
        assert call["url"] == "https://expo.example.test/beta/jobs/job-1"


def test_userinfo_with_no_port_never_reaches_urllib_unstripped(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Issue #778: an ``expo_url`` with userinfo and no port
    (``https://user:pass@host/``) builds a plain
    ``urllib.request.Request`` whose ``host`` keeps the userinfo
    verbatim, which then makes CPython's own ``http.client`` raise a
    bare, credential-bearing ``InvalidURL("nonnumeric port: ...")`` --
    the ``Request`` is now built from the already-stripped URL, so
    urllib never sees the userinfo at all.
    """
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen([_job(jobId="job-c", status="complete", result="ok")])
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter(expo_url="https://user:pass@expo.example.test")
    result = adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)

    assert result.text == "ok"
    assert scripted.calls[0]["url"] == "https://expo.example.test/beta/jobs"


def test_submit_request_body_is_exactly_prompt_and_tier_name(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Byte-exact request body: expo 422s on anything but `prompt` + `tierName`.

    `priority` is optional on expo's `CreateJobRequest` and deliberately
    omitted here — a future adapter-config knob, not a silent default.
    """
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen([_job(jobId="job-b", status="complete", result="ok")])
    _patch_opener_open(monkeypatch, scripted)

    _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)

    body = scripted.calls[0]["raw_body"]
    assert body == b'{"prompt": "hi", "tierName": "cheap"}'


@pytest.mark.parametrize("terminal_status", ["complete", "completed"])
def test_generate_accepts_both_terminal_success_spellings(
    monkeypatch: pytest.MonkeyPatch, terminal_status: str
) -> None:
    """cookd's client polls for `complete`; expo's report route writes `completed`."""
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-1c", status="assigned"),
            _job(jobId="job-1c", status=terminal_status, result="both work"),
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    result = _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)

    assert result.text == "both work"
    assert result.raw["status"] == terminal_status


def test_generate_treats_assigned_as_in_flight(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-1d", status="pending"),
            _job(jobId="job-1d", status="assigned", assignedAt="2026-08-13T00:00:00Z"),
            _job(jobId="job-1d", status="running"),
            _job(jobId="job-1d", status="complete", result="done"),
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    result = _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)

    assert result.text == "done"
    assert len(scripted.calls) == 4


def test_generate_tokens_received_is_none_when_expo_omits_the_counter(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [_job(jobId="job-1e", status="complete", result="ok", tokensProcessed=None)]
    )
    _patch_opener_open(monkeypatch, scripted)

    result = _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)

    assert result.tokens_received is None
    assert validate_generate_result(result, adapter_name="cyberdiner") == []


# ---------------------------------------------------------------------------
# The `data` envelope
# ---------------------------------------------------------------------------


def test_missing_envelope_on_submit_is_actionable_not_a_key_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    # Root-level camelCase, no envelope — what a non-expo server might answer.
    scripted = _ScriptedUrlopen([{"jobId": "job-8", "status": "complete"}])
    _patch_opener_open(monkeypatch, scripted)

    with pytest.raises(RuntimeError, match="`data` object") as exc:
        _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)
    assert "https://expo.example.test/beta/jobs" in str(exc.value)


def test_missing_envelope_on_poll_is_actionable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-9", status="pending"),
            {"jobId": "job-9", "status": "complete", "result": "nope"},
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    with pytest.raises(RuntimeError, match="`data` object") as exc:
        _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)
    assert "/beta/jobs/job-9" in str(exc.value)


def test_null_envelope_is_actionable(monkeypatch: pytest.MonkeyPatch) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen([{"data": None, "error": "something went sideways"}])
    _patch_opener_open(monkeypatch, scripted)

    with pytest.raises(RuntimeError, match="not a CyberDiner job envelope"):
        _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)


def test_envelope_without_job_id_is_actionable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen([_job(status="pending", tierName="cheap")])
    _patch_opener_open(monkeypatch, scripted)

    with pytest.raises(RuntimeError, match="missing jobId"):
        _adapter().generate(model="cheap", prompt="hi", timeout_seconds=10)


def test_generate_uses_default_tier_when_model_empty(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [_job(jobId="job-2", status="complete", result="ok")]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter(default_tier="good")
    result = adapter.generate(model="", prompt="hi", timeout_seconds=10)

    assert result.raw["tierName"] == "good"
    assert _json.loads(scripted.calls[0]["body"])["tierName"] == "good"


def test_generate_uses_default_tier_when_model_is_whitespace(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [_job(jobId="job-2b", status="complete", result="ok")]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter(default_tier="good-cheap")
    result = adapter.generate(model="   ", prompt="hi", timeout_seconds=10)

    assert result.raw["tierName"] == "good-cheap"
    assert _json.loads(scripted.calls[0]["body"])["tierName"] == "good-cheap"


def test_generate_unknown_tier_is_submitted_and_expo_400_surfaces_actionably(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Tier validation belongs to expo; its 400 is the actionable error."""
    _install_clock(monkeypatch)
    seen: list[str] = []

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        seen.append(_json.loads(req.data.decode("utf-8"))["tierName"])
        raise HTTPError(
            url=req.full_url,
            code=400,
            msg="Bad Request",
            hdrs=None,  # type: ignore[arg-type]
            fp=io.BytesIO(b'{"error":"unknown tier \'gpt-4o-mini\'"}'),
        )

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter()
    with pytest.raises(RuntimeError, match="HTTP 400") as exc:
        adapter.generate(model="gpt-4o-mini", prompt="hi", timeout_seconds=10)

    assert seen == ["gpt-4o-mini"]
    assert "unknown tier" in str(exc.value)


def test_generate_valid_tiers_opt_in_raises_before_any_request(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    scripted = _ScriptedUrlopen([_job(jobId="job-x", status="complete")])
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter(valid_tiers=("cheap", "good-fast"))
    with pytest.raises(ValueError, match="valid_tiers: cheap, good-fast"):
        adapter.generate(model="not-a-tier", prompt="hi", timeout_seconds=10)
    assert scripted.calls == []


# ---------------------------------------------------------------------------
# Terminal-status errors
# ---------------------------------------------------------------------------


def test_generate_failed_status_raises_with_error_message(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-3", status="pending"),
            _job(
                jobId="job-3",
                status="failed",
                errorCode="COOK_ERROR",
                errorMessage="model exploded",
            ),
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter()
    with pytest.raises(RuntimeError, match="model exploded"):
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)


@pytest.mark.parametrize("wire_status", ["timedOut", "TimedOut", "timed_out"])
def test_generate_timed_out_status_is_terminal_and_stops_polling(
    monkeypatch: pytest.MonkeyPatch, wire_status: str
) -> None:
    """expo's claim timeout ends the poll loop immediately, not at our deadline.

    Every spelling of the status is honored: the wire value is expo's
    camelCase ``timedOut``, but the Rust enum reads ``TimedOut`` and the
    event name ``job.timed_out``, and a client that recognizes only one of
    them polls a dead job until ``timeout_seconds`` runs out.
    """
    clock = _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-9", status="pending"),
            _job(jobId="job-9", status=wire_status),
            _job(jobId="job-9", status=wire_status),
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter(poll_interval_ms=500)
    with pytest.raises(RuntimeError) as exc:
        adapter.generate(model="good-fast", prompt="hi", timeout_seconds=600)

    message = str(exc.value)
    assert "job-9" in message
    assert "timed out server-side before being claimed" in message
    assert "reason=claim_timeout" in message
    assert "good-fast" in message
    # The client timeout is never reached: one submit + one poll, ~0.5s.
    assert len(scripted.calls) == 2
    assert clock.now == pytest.approx(0.5)
    # And it does not masquerade as the client-side timeout error.
    assert "complete in time" not in message


def test_generate_timed_out_status_includes_expo_error_fields(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-10", status="pending"),
            _job(
                jobId="job-10",
                status="timedOut",
                errorCode="CLAIM_TIMEOUT",
                errorMessage="no cook claimed the job within 300s",
            ),
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter()
    with pytest.raises(RuntimeError) as exc:
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=600)

    message = str(exc.value)
    assert "CLAIM_TIMEOUT" in message
    assert "no cook claimed the job within 300s" in message


def test_generate_cancelled_status_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [
            _job(jobId="job-4", status="pending"),
            _job(jobId="job-4", status="cancelled"),
        ]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter()
    with pytest.raises(RuntimeError, match="cancelled"):
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)


# ---------------------------------------------------------------------------
# Timeout / poll cadence
# ---------------------------------------------------------------------------


def test_poll_timeout_raises_naming_timeout_and_job_id(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    clock = _install_clock(monkeypatch)

    def always_running(req: Any, timeout: float = 0) -> _FakeResponse:
        if req.get_method() == "POST":
            body = _job(jobId="job-5", status="pending")
        else:
            body = _job(jobId="job-5", status="running")
        return _FakeResponse(status=200, body=_json.dumps(body).encode("utf-8"))

    _patch_opener_open(monkeypatch, always_running)

    adapter = _adapter(poll_interval_ms=500)
    with pytest.raises(RuntimeError, match=r"job-5 wasn't complete in time .*its limit of 1 second\.") as exc:
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=1)
    assert clock.now >= 1.0
    assert "job-5" in str(exc.value)


def test_poll_cadence_honors_poll_interval(monkeypatch: pytest.MonkeyPatch) -> None:
    """Each poll must be spaced by poll_interval_ms, not busy-looped."""
    _install_clock(monkeypatch)
    calls: list[float] = []

    def always_running(req: Any, timeout: float = 0) -> _FakeResponse:
        import circuitry.adapters.cyberdiner as mod

        calls.append(mod.time.monotonic())
        if req.get_method() == "POST":
            body = _job(jobId="job-6", status="pending")
        else:
            body = _job(jobId="job-6", status="running")
        return _FakeResponse(status=200, body=_json.dumps(body).encode("utf-8"))

    _patch_opener_open(monkeypatch, always_running)

    adapter = _adapter(poll_interval_ms=500)
    with pytest.raises(RuntimeError, match="complete in time"):
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=2)

    # Poll calls (excluding the initial submit) should be ~0.5s apart.
    poll_times = calls[1:]
    for prev, nxt in itertools.pairwise(poll_times):
        assert nxt - prev == pytest.approx(0.5)


# ---------------------------------------------------------------------------
# Auth header / missing config
# ---------------------------------------------------------------------------


def test_bearer_header_sent_with_token(monkeypatch: pytest.MonkeyPatch) -> None:
    _install_clock(monkeypatch)
    scripted = _ScriptedUrlopen(
        [_job(jobId="job-7", status="complete", result="ok")]
    )
    _patch_opener_open(monkeypatch, scripted)

    adapter = _adapter(token="ck_super_secret")
    adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)

    headers = {k.lower(): v for k, v in scripted.calls[0]["headers"].items()}
    assert headers.get("authorization") == "Bearer ck_super_secret"


def test_missing_token_raises_at_generate(monkeypatch: pytest.MonkeyPatch) -> None:
    adapter = _adapter(token="")
    with pytest.raises(RuntimeError, match="token not configured"):
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)


def test_missing_expo_url_raises_at_generate(monkeypatch: pytest.MonkeyPatch) -> None:
    adapter = _adapter(expo_url="")
    with pytest.raises(RuntimeError, match="expo_url not configured"):
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)


def test_an_unsupported_expo_url_scheme_is_a_value_error_not_a_runtime_error() -> None:
    """issue #778: a refused scheme/port is ``ValueError`` on both
    engines, matching ``http_conventions.check_url`` -- never the
    ``RuntimeError`` this adapter's own I/O-time failures raise.
    """
    adapter = _adapter(expo_url="ftp://expo.example.test")
    with pytest.raises(ValueError, match="unsupported URL scheme 'ftp'"):
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)


def test_a_bad_proxy_is_refused_before_any_request_reaches_the_server(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A proxy value this adapter can't use (an unsupported scheme
    here) is refused outright, never silently treated as "no proxy"
    and sent direct (issue #778).
    """
    for name in ("http_proxy", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("https_proxy", "socks5://proxy:1080")
    adapter = _adapter()

    with pytest.raises(ValueError, match="unsupported proxy scheme"):
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)


def test_http_error_wrapped_in_runtime_error(monkeypatch: pytest.MonkeyPatch) -> None:
    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise HTTPError(
            url=req.full_url,
            code=500,
            msg="Internal Server Error",
            hdrs=None,  # type: ignore[arg-type]
            fp=io.BytesIO(b"boom"),
        )

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter()
    with pytest.raises(RuntimeError, match="HTTP 500") as exc:
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)
    assert exc.value.__cause__ is not None


def test_connection_error_wrapped_in_runtime_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise URLError("Name or service not known")

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter()
    with pytest.raises(RuntimeError, match="Name or service not known") as exc:
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)
    assert exc.value.__cause__ is not None


def test_connection_error_never_names_a_password_in_the_url(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Issue #778: the connection-failure message names the URL
    through ``redact_request_url`` (``display_url``), so a password in
    ``expo_url`` never reaches it -- the same guarantee electricity's
    cyberdiner now gives too.
    """

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise URLError("Name or service not known")

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter(expo_url="https://alice:s3cr3t@expo.example.test")
    with pytest.raises(RuntimeError) as exc_info:
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)
    message = str(exc_info.value)
    assert "alice" not in message
    assert "s3cr3t" not in message
    assert message.startswith("cyberdiner: request to https://expo.example.test/beta/jobs failed:")


def test_connection_error_never_names_a_password_hidden_behind_a_slash_in_the_url(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Issue #778: a password made only of digits before the ``/``
    passes the strict-port check (the host is legitimately ``alice``),
    but the rest of it, hidden behind the ``/``, must still never reach
    the connection-failure message -- a plain ``redact_url`` leaves it
    untouched, since the parsed netloc (``alice:443``) has no ``@`` of
    its own.
    """

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise URLError("Name or service not known")

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter(expo_url="https://alice:443/secret@expo.example.test")
    with pytest.raises(RuntimeError) as exc_info:
        adapter.generate(model="cheap", prompt="hi", timeout_seconds=10)
    message = str(exc_info.value)
    assert "secret" not in message
    assert message.startswith(
        "cyberdiner: request to https://expo.example.test/beta/jobs failed:"
    )


def test_a_500_from_cyberdiner_retries_through_the_prompt_retry_loop(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#263 part 2 regression: cyberdiner raises a plain ``RuntimeError``
    (not :class:`AdapterCallError`), but its HTTP 500 must still classify as
    retryable via ``classify_exception``'s ``__cause__`` walk — before that
    fix, only adapters raising ``AdapterCallError`` ever retried."""
    from circuitry.core.compiler import compile_orchestration
    from circuitry.core.dynamic import DynamicRuntime
    from circuitry.core.store import Store

    calls = {"n": 0}

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        calls["n"] += 1
        if calls["n"] == 1:
            raise HTTPError(
                url=req.full_url,
                code=500,
                msg="Internal Server Error",
                hdrs=None,  # type: ignore[arg-type]
                fp=io.BytesIO(b"boom"),
            )
        return _FakeResponse(
            status=200,
            body=_json.dumps(
                {
                    "data": {
                        "jobId": "job-1",
                        "status": "complete",
                        "result": "ok",
                    }
                }
            ).encode("utf-8"),
        )

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter()
    orch = {
        "effects": [
            {
                "type": "prompt",
                "name": "task",
                "template": "hi",
                "retries": {"max_attempts": 2, "backoff_ms": 0},
            }
        ]
    }
    root = compile_orchestration(orch=orch, root_name="prime")
    store = Store({})

    DynamicRuntime(root, adapter=adapter, model="cheap").execute(store=store)

    assert store.get("prime.task.value") == "ok"
    assert store.get("prime.task.meta.retries_used") == 1
    assert calls["n"] == 2


def test_a_400_from_cyberdiner_does_not_retry(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A permanent client error must not spend the retry budget."""
    from circuitry.core.compiler import compile_orchestration
    from circuitry.core.dynamic import DynamicRuntime
    from circuitry.core.store import Store

    calls = {"n": 0}

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        calls["n"] += 1
        raise HTTPError(
            url=req.full_url,
            code=400,
            msg="Bad Request",
            hdrs=None,  # type: ignore[arg-type]
            fp=io.BytesIO(b"bad tier"),
        )

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter()
    orch = {
        "effects": [
            {
                "type": "prompt",
                "name": "task",
                "template": "hi",
                "retries": {"max_attempts": 3, "backoff_ms": 0},
            }
        ]
    }
    root = compile_orchestration(orch=orch, root_name="prime")
    store = Store({})

    with pytest.raises(RuntimeError):
        DynamicRuntime(root, adapter=adapter, model="cheap").execute(store=store)

    assert calls["n"] == 1


# ---------------------------------------------------------------------------
# check()
# ---------------------------------------------------------------------------


def test_check_missing_token_is_actionable(monkeypatch: pytest.MonkeyPatch) -> None:
    scripted = _ScriptedUrlopen([{"jobs": []}])
    _patch_opener_open(monkeypatch, scripted)

    r = _adapter(token="").check()
    assert r.ok is False
    assert "env:CYBERDINER token (runtime.adapters.cyberdiner.token)" in r.missing


def test_check_missing_expo_url_is_actionable() -> None:
    r = _adapter(expo_url="", token="").check()
    assert r.ok is False
    assert "env:CYBERDINER expo_url (runtime.adapters.cyberdiner.expo_url)" in r.missing


def test_check_unreachable_expo_reports_host(monkeypatch: pytest.MonkeyPatch) -> None:
    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise URLError("Connection refused")

    _patch_opener_open(monkeypatch, fake_urlopen)

    r = _adapter().check()
    assert r.ok is False
    assert "host:https://expo.example.test" in r.missing


def test_check_unreachable_expo_masks_userinfo_in_the_host_text(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise URLError("Connection refused")

    _patch_opener_open(monkeypatch, fake_urlopen)

    r = _adapter(expo_url="https://user:secret@expo.example.test").check()
    assert r.ok is False
    assert "host:https://expo.example.test" in r.missing
    assert not any("secret" in m for m in r.missing)


def test_check_ok_when_reachable(monkeypatch: pytest.MonkeyPatch) -> None:
    scripted = _ScriptedUrlopen([{"jobs": []}])
    _patch_opener_open(monkeypatch, scripted)

    r = _adapter().check()
    assert r.ok is True
    assert r.missing == []


def test_check_schemeless_expo_url_reports_host_instead_of_raising(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Issue #818: a schemeless `expo_url` with no `:` at all used to
    build a plain `urllib.request.Request` before `check_url` ran,
    which raises urllib's own bare "unknown url type" uncaught instead
    of being reported in the `host:` line."""

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise AssertionError("a schemeless expo_url must never reach urlopen")

    _patch_opener_open(monkeypatch, fake_urlopen)

    r = _adapter(expo_url="expo.example.test").check()
    assert r.ok is False
    assert any(m.startswith("host:") for m in r.missing)


def test_check_ok_when_server_answers_with_http_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A 401/404 still proves the host is reachable — only connection failures count."""

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise HTTPError(
            url=req.full_url,
            code=401,
            msg="Unauthorized",
            hdrs=None,  # type: ignore[arg-type]
            fp=io.BytesIO(b""),
        )

    _patch_opener_open(monkeypatch, fake_urlopen)

    r = _adapter().check()
    assert r.ok is True


# ---------------------------------------------------------------------------
# Factory build + config passthrough
# ---------------------------------------------------------------------------


def test_factory_builds_cyberdiner_adapter() -> None:
    adapter = build_adapter(adapter_name="cyberdiner", runtime={})
    assert isinstance(adapter, CyberdinerAdapter)
    assert adapter.name == "cyberdiner"


def test_factory_cyberdiner_config_passthrough() -> None:
    runtime = {
        "adapters": {
            "cyberdiner": {
                "expo_url": "https://expo.internal",
                "token": "ck_abc123",
                "default_tier": "fast",
                "valid_tiers": ["cheap", " good-fast ", ""],
                "poll_interval_ms": 250,
                "timeout_seconds": 45,
                "max_in_flight": 6,
            }
        }
    }
    adapter = build_adapter(adapter_name="cyberdiner", runtime=runtime)
    assert isinstance(adapter, CyberdinerAdapter)
    assert adapter.expo_url == "https://expo.internal"
    assert adapter.token == "ck_abc123"
    assert adapter.default_tier == "fast"
    assert adapter.valid_tiers == ("cheap", "good-fast")
    assert adapter.poll_interval_ms == 250
    assert adapter.timeout_seconds == 45
    assert adapter.max_in_flight == 6


def test_factory_cyberdiner_defaults_when_config_absent() -> None:
    adapter = build_adapter(adapter_name="cyberdiner", runtime={})
    assert isinstance(adapter, CyberdinerAdapter)
    assert adapter.expo_url == ""
    assert adapter.token == ""
    assert adapter.default_tier == "cheap"
    assert adapter.valid_tiers == ()
    assert adapter.poll_interval_ms == 500
    assert adapter.timeout_seconds == 30
    assert adapter.max_in_flight == 0


# ---------------------------------------------------------------------------
# In-flight backpressure (circuitry#77)
# ---------------------------------------------------------------------------


def test_max_in_flight_zero_does_not_gate_concurrent_calls(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The default (0) is unbounded — no semaphore, no behavior change.

    A shared ``threading.Barrier`` (not a sleep) makes the overlap
    deterministic: all six ungated calls must arrive together, so the peak
    is exactly 6 on any machine, under any load. If a regression ever
    gated the calls, fewer than six would arrive and the barrier itself
    times out — the broken-barrier error is recorded and re-raised in the
    main thread so the test fails loudly instead of hanging.
    """
    import threading

    active = [0]
    peak = [0]
    lock = threading.Lock()
    barrier = threading.Barrier(6, timeout=5)
    barrier_errors: list[BaseException] = []
    thread_errors: list[BaseException] = []

    def fake_urlopen(req: Any, timeout: float = 0) -> _FakeResponse:
        with lock:
            active[0] += 1
            peak[0] = max(peak[0], active[0])
        try:
            barrier.wait()
        except threading.BrokenBarrierError as exc:
            with lock:
                barrier_errors.append(exc)
            raise
        with lock:
            active[0] -= 1
        job = {"data": {"jobId": "job-1", "status": "complete", "result": "ok"}}
        return _FakeResponse(status=200, body=_json.dumps(job).encode("utf-8"))

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter()  # max_in_flight defaults to 0

    def _run() -> None:
        try:
            adapter.generate(model="cheap", prompt="hi", timeout_seconds=5)
        except BaseException as exc:  # re-raised in the main thread below
            with lock:
                thread_errors.append(exc)

    threads = [threading.Thread(target=_run) for _ in range(6)]
    for t in threads:
        t.start()
    for t in threads:
        t.join(timeout=10)
    assert all(not t.is_alive() for t in threads), (
        "a thread did not finish within the join timeout; it must have deadlocked"
    )

    if barrier_errors:
        raise AssertionError(
            "not all six concurrent calls reached the barrier together — a "
            "regression must be gating max_in_flight=0 calls"
        ) from barrier_errors[0]
    if thread_errors:
        raise thread_errors[0]

    assert peak[0] == 6


def test_max_in_flight_caps_concurrent_submissions(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A caller past max_in_flight blocks until a job completes, instead of
    piling every submission onto the fleet at once (circuitry#77: bursts
    deeper than the fleet drains within CyberDiner's claim window died
    TimedOut and were retried).

    A shared ``threading.Barrier`` sized to the cap replaces the sleep: each
    of the three waves of (at most) two concurrent calls must arrive at the
    barrier together, so hitting the cap is asserted deterministically
    instead of inferred from a wall-clock window. If a regression ever
    under-caps (fewer than two calls ever run together), the barrier times
    out instead of the test hanging or silently passing.
    """
    import threading

    cap = 2
    active = [0]
    peak = [0]
    lock = threading.Lock()
    barrier = threading.Barrier(cap, timeout=5)
    barrier_errors: list[BaseException] = []
    thread_errors: list[BaseException] = []

    def fake_urlopen(req: Any, timeout: float = 0) -> _FakeResponse:
        with lock:
            active[0] += 1
            peak[0] = max(peak[0], active[0])
        try:
            barrier.wait()
        except threading.BrokenBarrierError as exc:
            with lock:
                barrier_errors.append(exc)
            raise
        with lock:
            active[0] -= 1
        job = {"data": {"jobId": "job-1", "status": "complete", "result": "ok"}}
        return _FakeResponse(status=200, body=_json.dumps(job).encode("utf-8"))

    _patch_opener_open(monkeypatch, fake_urlopen)

    adapter = _adapter(max_in_flight=cap)
    results: list[str] = []

    def _run() -> None:
        try:
            text = adapter.generate(model="cheap", prompt="hi", timeout_seconds=5).text
        except BaseException as exc:  # re-raised in the main thread below
            with lock:
                thread_errors.append(exc)
        else:
            with lock:
                results.append(text)

    threads = [threading.Thread(target=_run) for _ in range(6)]
    for t in threads:
        t.start()
    for t in threads:
        t.join(timeout=10)
    assert all(not t.is_alive() for t in threads), (
        "a thread did not finish within the join timeout; it must have deadlocked"
    )

    if barrier_errors:
        raise AssertionError(
            f"fewer than {cap} concurrent calls ever reached the barrier together "
            "— max_in_flight must not be reaching its cap"
        ) from barrier_errors[0]
    if thread_errors:
        raise thread_errors[0]

    assert peak[0] == cap
    assert sorted(results) == ["ok"] * 6


# ---------------------------------------------------------------------------
# Redaction
# ---------------------------------------------------------------------------

_NOOP_ORCH = (
    """
effects:
  - type: tool
    name: noop
    provider: json
    params: {mode: stringify, input: "noop"}
""".strip()
    + "\n"
)


def test_token_is_redacted_in_effective_settings(tmp_path: Path) -> None:
    cfg = CircuitryConfig(
        default_adapter="cyberdiner",
        runtime={
            "adapters": {
                "cyberdiner": {
                    "expo_url": "https://expo.example.test",
                    "token": "ck_super_secret_do_not_leak",
                }
            }
        },
    )
    orch_path = tmp_path / "noop.yml"
    orch_path.write_text(_NOOP_ORCH, encoding="utf-8")

    result = run(
        RunRequest(
            orchestration_path=orch_path,
            state_path=None,
            out_path=None,
            dry_run=True,
            validate_only=True,
            config=cfg,
        )
    )
    assert result.ok is True

    embedded = result.state["runtime"]["effective_settings"]["runtime"]
    cyberdiner_cfg = embedded["adapters"]["cyberdiner"]
    assert cyberdiner_cfg["token"] == REDACTED
    assert cyberdiner_cfg["expo_url"] == "https://expo.example.test"


# ---------------------------------------------------------------------------
# Bundled example — the demo, against a fake expo
# ---------------------------------------------------------------------------


def test_a_run_without_a_model_submits_the_configured_default_tier(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Nobody chose a model: `default_tier` decides, not Ollama's default (#1017)."""
    monkeypatch.delenv("CIRCUITRY_MODEL", raising=False)
    _install_clock(monkeypatch)
    submitted: list[dict[str, Any]] = []

    def fake_urlopen(req: Any, timeout: float = 0) -> _FakeResponse:
        if req.data:
            submitted.append(_json.loads(req.data.decode("utf-8")))
        body = _job(jobId="job-1", status="complete", result="hi")
        return _FakeResponse(status=200, body=_json.dumps(body).encode("utf-8"))

    _patch_opener_open(monkeypatch, fake_urlopen)
    entry = {"expo_url": "https://expo.example.test", "token": "ck_test", "default_tier": "good"}
    config_path = tmp_path / "config.json"
    config_path.write_text(
        _json.dumps(
            {"default_adapter": "cyberdiner", "runtime": {"adapters": {"cyberdiner": entry}}}
        ),
        encoding="utf-8",
    )
    orch_path = tmp_path / "ask.yml"
    orch_path.write_text("effects:\n  - {type: prompt, name: ask, template: hi}\n", encoding="utf-8")

    result = run_orchestration(
        orchestration_path=orch_path, config=resolve_config(explicit_path=config_path)
    )

    assert result.ok is True
    assert [job["tierName"] for job in submitted] == ["good"]


def test_bundled_example_puts_a_real_tier_on_the_wire(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """`cof run learn/cyberdiner_hello` submits `tierName: cheap`, nothing else."""
    _install_clock(monkeypatch)
    submitted: list[dict[str, Any]] = []

    def fake_urlopen(req: Any, timeout: float = 0) -> _FakeResponse:
        if req.data:
            submitted.append(_json.loads(req.data.decode("utf-8")))
        body = _job(jobId="job-demo", status="complete", result="Cybernetics is.")
        return _FakeResponse(status=200, body=_json.dumps(body).encode("utf-8"))

    _patch_opener_open(monkeypatch, fake_urlopen)

    orch_path = resolve_bundled("learn/cyberdiner_hello")
    assert orch_path is not None and orch_path.exists()

    result = run_orchestration(
        orchestration_path=orch_path,
        state={"question": "What is cybernetics?"},
        config=CircuitryConfig(
            runtime={
                "adapters": {
                    "cyberdiner": {
                        "expo_url": "https://expo.example.test",
                        "token": "ck_test_token_123",
                    }
                }
            },
        ),
    )

    assert result.ok is True
    assert submitted and submitted[0]["tierName"] == "cheap"
    assert set(submitted[0]) == {"prompt", "tierName"}
    assert result.state["prime"]["ask"]["meta"]["model"] == "cheap"
