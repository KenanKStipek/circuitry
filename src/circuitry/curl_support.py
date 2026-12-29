"""Shared curl plumbing for every adapter and plugin that shells out to curl.

A curl invocation here must never put a secret or a request body on its own
command line, and must never let a local user's ``~/.curlrc`` silently
change its behaviour:

- :func:`run_curl` always puts ``-q`` first (so ``~/.curlrc`` is ignored),
  sends the URL and headers through a ``--config`` file (so a Bearer token,
  an ``x-api-key``, a query-string credential, or ``user:pass@`` in the URL
  never shows up in ``ps`` — argv carries no request data at all), and
  sends the request body, if any, on stdin via ``--data-binary @-`` (so
  neither argv's 128 KiB-per-argument limit on Linux nor ``ps`` visibility
  is a concern for a large prompt or image). The config file travels
  through an inherited pipe fd on POSIX (``--config /dev/fd/<n>``, never a
  temp file); Windows has no such fd, so there it's written to a file in
  the per-user temp directory and removed in a ``finally``.
- :func:`curl_failure_message` builds a failure message that reports what a
  caller needs — source name, target URL with userinfo and credential-like
  query values masked, curl's exit status, and the provider's own
  explanation — and never the argv or raw header/body content. Callers pass
  the known credential values as ``secrets``; the helper masks those too.
"""

from __future__ import annotations

import functools
import json
import os
import re
import subprocess
import tempfile
import time
import urllib.parse
from collections.abc import Callable, Iterable, Mapping, Sequence
from typing import Any

from . import http_conventions
from .core.cancellation import OutputSilent, SilenceLimit, run_tracked
from .core.output_limit import OutputLimitExceeded
from .reply_limit import ReplyLimit


def redact_host_url(url: str) -> str:
    """Mask a URL for a preflight ``host:{url}`` requirement text.

    Applies the same two masks :func:`curl_failure_message` already applies
    to a request URL — userinfo (``user:pass@``) stripped, then any
    credential-like query parameter masked — so a configured ``base_url``
    carrying a secret never reaches ``missing``, ``cof doctor``, or anything
    else that prints a preflight check's text.

    ``url`` is coerced with ``str()`` first: a misconfigured non-string
    ``base_url``/``expo_url`` (``runtime.adapters.ollama.base_url: 5``)
    must still produce a ``host:`` requirement, not crash a ``check()``
    that is already reporting a problem (``urlsplit`` requires a string
    or bytes and raises ``AttributeError`` on anything else).

    Uses :func:`http_conventions.redact_request_url`, not the weaker,
    private userinfo/query masks it is built from, directly: a password
    hidden behind a ``/``, ``?`` or ``#`` in ``url`` (issue #778) must
    not reach this preflight text either.
    """
    return http_conventions.redact_request_url(str(url))


def _mask_secrets(text: str, secrets: Iterable[str]) -> str:
    for secret in secrets:
        if secret:
            text = text.replace(secret, "***")
    return text


def parse_error_body(stdout: str) -> str | None:
    """Best-effort short explanation from a provider's JSON error body.

    OpenAI/Anthropic/Azure-shaped bodies nest the message under
    ``error.message``; Ollama and others use a flat ``error`` string.
    Falls back to the raw body (truncated) when neither shape matches, and
    to ``None`` when there is nothing to report.
    """
    text = (stdout or "").strip()
    if not text:
        return None
    try:
        parsed: Any = json.loads(text)
    except json.JSONDecodeError:
        return text[:200]
    if isinstance(parsed, dict):
        error = parsed.get("error")
        if isinstance(error, dict):
            message = error.get("message")
            if isinstance(message, str) and message:
                return message
        if isinstance(error, str) and error:
            return error
    return text[:200]


def parse_error_code(stdout: str) -> str | None:
    """The provider's own error code from a JSON error body.

    ``error.code`` when that is a non-empty string, else ``error.type`` when
    that is a non-empty string; ``None`` otherwise, including an integer
    code (it duplicates the HTTP status) or a flat ``{"error": "<text>"}``
    body.
    """
    text = (stdout or "").strip()
    if not text:
        return None
    try:
        parsed: Any = json.loads(text)
    except json.JSONDecodeError:
        return None
    error = parsed.get("error") if isinstance(parsed, dict) else None
    if not isinstance(error, dict):
        return None
    for key in ("code", "type"):
        value = error.get(key)
        if isinstance(value, str) and value:
            return value
    return None


def curl_error_code(stdout: str, secrets: Iterable[str] = ()) -> str | None:
    """:func:`parse_error_code` of *stdout*, with *secrets* masked first."""
    return parse_error_code(_mask_secrets(stdout, [s for s in secrets if s]))


def curl_failure_message(
    *,
    source: str,
    model: str | None = None,
    url: str,
    returncode: int,
    stdout: str,
    stderr: str,
    hint: str = "",
    secrets: Iterable[str] = (),
) -> str:
    """Render a curl failure without ever including the curl command line.

    ``source`` is the adapter or plugin name. ``secrets`` are the raw
    credential values sent on this request (API key, bearer token, ...);
    they are masked out of ``stdout``/``stderr`` before the body is parsed
    and truncated, so a secret split by truncation can't survive as a
    partial match. ``url`` is named through :func:`http_conventions.
    redact_request_url` -- the one function that redacts a request URL
    for error text on either engine -- so a password hidden anywhere in
    it, including behind a ``/``, ``?`` or ``#``, never reaches the
    message. ``hint`` is never redacted here: a caller that builds one
    naming a URL (e.g. ollama's "not reachable" hint) must redact it
    itself before passing it in, through the same function.
    """
    secrets = [s for s in secrets if s]
    stderr = _strip_markers(stderr)
    stdout = _mask_secrets(stdout, secrets)
    stderr = _mask_secrets(stderr, secrets)
    detail = parse_error_body(stdout) or stderr.strip() or "no response body"
    # A response body a provider echoes back may itself contain a URL
    # with userinfo (issue #819) -- scrubbed before it's ever shown,
    # the same as every other surface that names a request URL.
    detail = http_conventions.scrub_embedded_urls(detail)
    model_part = f" model={model!r}" if model else ""
    message = (
        f"{source} request failed (curl exit {returncode}){model_part} "
        f"url={http_conventions.redact_request_url(url)}: {detail}"
    )
    if hint:
        message += f" {hint}"
    return _mask_secrets(message, secrets)


# Curl's config-file format is line-oriented: a bare CR or LF inside a
# value ends that line early, letting the rest be read as a new option
# (`output`, `upload-file`, `url`, ...). No URL, header name or header
# value in this codebase is operator/document-controlled today, but
# `run_curl` is the shared entry point for every curl call, so this is
# enforced rather than assumed.
_FORBIDDEN_HEADER_CHARS = ("\r", "\n", "\0")

# A write to _run_curl_posix's pipe blocks once its kernel buffer fills
# (64 KiB on Linux, 16-64 KiB on macOS), before curl has even started, so
# --max-time can't save it; an oversized config would hang the call
# forever instead of failing. Comfortably under the smallest common
# buffer size.
_MAX_CONFIG_BYTES = 60_000


def _validate_no_control_chars(value: str, label: str) -> None:
    if any(ch in value for ch in _FORBIDDEN_HEADER_CHARS):
        raise ValueError(f"{label} contains a forbidden control character")


def _escape_config_value(value: str) -> str:
    """Curl's config-file quoting recognises ``\\\\`` and ``\\"`` inside a
    double-quoted value; both are escaped here so a value containing either
    can't break out of its line."""
    return value.replace("\\", "\\\\").replace('"', '\\"')


def _curl_config_file(
    url: str,
    headers: Sequence[tuple[str, str]],
    *,
    proxy_url: str | None,
    form_fields: Sequence[tuple[str, str]] = (),
) -> str:
    """The ``--config`` file content for ``url``, ``headers``, the
    proxy decision and any multipart ``form_fields`` — the whole
    request, so argv never carries any of it (#314: a query-string
    credential, ``user:pass@`` in the URL, or userinfo in a proxy URL
    is otherwise visible in ``ps`` just like a header would be).

    *proxy_url* is the shared proxy rule's own decision
    (:func:`http_conventions.resolve_proxy`), never curl's: a value
    means ``proxy = "<value>"`` plus
    ``noproxy = ""`` (so curl's own ``no_proxy``/``NO_PROXY`` read can't
    override the decision that already accounted for it); ``None`` means
    ``noproxy = "*"`` (so curl never reads ``*_proxy``/``*_PROXY`` either,
    and connects directly whatever the environment says).

    *form_fields* (issue #818) are each written as a curl config
    ``form = "<name>=<value>"`` line, curl's own config-file spelling
    of ``-F``/``--form`` -- a value beginning with ``@`` names a file
    curl itself reads and uploads, never something this process reads
    first (``_upload_image`` passes ``image=@<path>`` this way, so the
    path travels off argv exactly like everything else here, and curl,
    not this process, ever opens it).
    """
    _validate_no_control_chars(url, "url")
    lines = [f'url = "{_escape_config_value(url)}"']
    for name, value in headers:
        _validate_no_control_chars(name, "header name")
        _validate_no_control_chars(value, "header value")
        lines.append(f'header = "{name}: {_escape_config_value(value)}"')
    for name, value in form_fields:
        _validate_no_control_chars(name, "form field name")
        _validate_no_control_chars(value, "form field value")
        lines.append(f'form = "{name}={_escape_config_value(value)}"')
    if proxy_url is not None:
        _validate_no_control_chars(proxy_url, "proxy")
        lines.append(f'proxy = "{_escape_config_value(proxy_url)}"')
        lines.append('noproxy = ""')
    else:
        lines.append('noproxy = "*"')
    return "\n".join(lines) + "\n"


# curl's `--write-out` format for capturing a response's `Retry-After`
# header (#319) without putting anything on argv or in a temp file:
# `%{stderr}` redirects the rest of the format to stderr instead of curl's
# default of stdout, which here carries the response body and must stay
# clean for `json.loads`. `%header{retry-after}` was added in curl 7.84.0
# (`_curl_supports_retry_after_header` gates it so older curl just doesn't
# get the flag). The marker prefix lets `extract_retry_after` find this
# specific line among whatever else curl writes to stderr (its own
# `curl: (22) ...` error line is also there on a failure).
_RETRY_AFTER_MARKER = "circuitry-retry-after:"
_RETRY_AFTER_WRITE_OUT_FORMAT = (
    "%{stderr}" + _RETRY_AFTER_MARKER + "%header{retry-after}\n"
)
_RETRY_AFTER_LINE_RE = re.compile(re.escape(_RETRY_AFTER_MARKER) + r"(.*)")

# The same for the response's HTTP status, for a caller that asks for it
# (`run_curl`'s `report_status`): curl itself only names a 4xx/5xx, and a
# redirect, which it doesn't follow here, looks like a success.
_HTTP_STATUS_MARKER = "circuitry-http-status:"
_HTTP_STATUS_WRITE_OUT_FORMAT = "%{stderr}" + _HTTP_STATUS_MARKER + "%{http_code}\n"
_HTTP_STATUS_LINE_RE = re.compile(re.escape(_HTTP_STATUS_MARKER) + r"(\d{3})")

#: The real `subprocess.Popen` class, captured at import time. The
#: curl-version probe below must always exercise the actual installed
#: curl, never a test's faked response for the request call `run_curl`
#: itself makes — tests commonly `monkeypatch.setattr("subprocess.Popen",
#: fake_popen)` for exactly one call's shape, and a second, unexpected
#: `curl --version` call routed through that same fake would break them.
#: A captured *class* reference, not `subprocess.run` (which internally
#: resolves `Popen` by a live module-attribute lookup at call time, so a
#: test patching `subprocess.Popen` would still reach it even through a
#: captured `subprocess.run` reference).
_real_popen_cls = subprocess.Popen


@functools.lru_cache(maxsize=1)
def _curl_supports_retry_after_header() -> bool:
    """Whether the installed curl is new enough for ``%header{...}`` in
    ``--write-out`` (added in curl 7.84.0). Cached: this runs curl once per
    process, not once per request."""
    try:
        proc = _real_popen_cls(
            ["curl", "--version"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        )
        with proc:
            try:
                stdout, _stderr = proc.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                # A hung probe must not block forever: leaving the `with`
                # block on a bare TimeoutExpired calls Popen.__exit__,
                # which waits again with no timeout at all (#357) -- kill
                # it ourselves first so that wait() is instant.
                proc.kill()
                proc.wait()
                return False
    except (OSError, subprocess.SubprocessError):
        return False
    match = re.match(r"curl (\d+)\.(\d+)\.(\d+)", stdout or "")
    if not match:
        return False
    version = tuple(int(g) for g in match.groups())
    return version >= (7, 84, 0)


def extract_retry_after(stderr: str) -> str | None:
    """The ``Retry-After`` header value :func:`run_curl` captured on
    ``stderr`` (via ``_RETRY_AFTER_WRITE_OUT_FORMAT``), verbatim — seconds
    or an HTTP date, whichever the provider sent. ``None`` when curl was too
    old to capture it, the response had no such header, or the request
    never produced an HTTP response at all (a connection failure never
    reaches the write-out stage).
    """
    match = _RETRY_AFTER_LINE_RE.search(stderr or "")
    if not match:
        return None
    value = match.group(1).strip()
    return value or None


def extract_http_status(stderr: str) -> int | None:
    """The HTTP status of the response that ``run_curl(report_status=True)``
    captured on ``stderr``. ``None`` when there was no HTTP response."""
    match = _HTTP_STATUS_LINE_RE.search(stderr or "")
    return (int(match.group(1)) or None) if match else None


def _strip_markers(text: str) -> str:
    """``text`` without the lines that :func:`run_curl` has curl write to
    stderr (``_RETRY_AFTER_MARKER``, ``_HTTP_STATUS_MARKER``), so that they
    never leak into a failure message built from that stderr."""
    markers = (_RETRY_AFTER_MARKER, _HTTP_STATUS_MARKER)
    lines = [ln for ln in text.splitlines() if not ln.startswith(markers)]
    return "\n".join(lines)


def _run_curl_posix(
    cmd: list[str], config_bytes: bytes, data: str | None,
    *, on_line: Callable[[str], None] | None = None, text: bool = True,
    silence: SilenceLimit | None = None,
) -> subprocess.CompletedProcess[Any]:
    """POSIX: the config travels through a pipe this process creates and
    keeps open just long enough for curl to read it via ``--config
    /dev/fd/<n>`` (an inherited file descriptor, passed with ``pass_fds``)
    — never a temp file. ``text=False`` (issue #818: ``comfyui``'s own
    image download) returns ``stdout``/``stderr`` as ``bytes``, for a
    binary response body."""
    read_fd, write_fd = os.pipe()
    try:
        os.write(write_fd, config_bytes)
        os.close(write_fd)
        return run_tracked(
            [*cmd, "--config", f"/dev/fd/{read_fd}"],
            input=data,
            pass_fds=(read_fd,),
            on_line=on_line,
            text=text,
            silence=silence,
        )
    finally:
        os.close(read_fd)


def _run_curl_windows(
    cmd: list[str], config_bytes: bytes, data: str | None,
    *, on_line: Callable[[str], None] | None = None, text: bool = True,
    silence: SilenceLimit | None = None,
) -> subprocess.CompletedProcess[Any]:
    """Windows: `Popen` rejects a non-empty ``pass_fds`` and there's no
    ``/dev/fd``, so the config is written to a file in the per-user temp
    directory (``%TEMP%``, private to the user by default ACL) instead, and
    always removed afterwards — including on error. ``text`` -- see
    :func:`_run_curl_posix`."""
    fd, path = tempfile.mkstemp(prefix="circuitry-curl-", suffix=".conf")
    try:
        with os.fdopen(fd, "wb") as config_file:
            config_file.write(config_bytes)
        return run_tracked(
            [*cmd, "--config", path], input=data, on_line=on_line, text=text, silence=silence
        )
    finally:
        os.remove(path)


def _build_config_and_cmd(
    *,
    url: str,
    headers: Mapping[str, str] | Sequence[tuple[str, str]],
    data: str | None,
    timeout_seconds: float | None,
    extra_args: Sequence[str] = (),
    fail: bool = True,
    form_fields: Sequence[tuple[str, str]] = (),
    report_status: bool = False,
) -> tuple[bytes, list[str]]:
    """``(config_bytes, cmd)`` shared by :func:`run_curl` and
    :func:`run_curl_streaming`: the same ``--config`` file content, the
    same base flags, the same Retry-After write-out marker and the same
    ``--data-binary @-`` decision. ``extra_args`` (``--no-buffer`` for the
    streaming caller) is appended last, after the write-out flag.

    Refused before any I/O when ``url``'s scheme isn't http/https or
    its port is strictly invalid -- a schemeless ``url`` (a configured
    ``base_url`` of ``localhost:11434``, say) means ``http://``, never
    refused for that alone, and curl is given it that way: left to read
    ``file:/etc/hosts`` by itself, it opens the file. The proxy decision is Circuitry's own
    (:func:`http_conventions.resolve_proxy`), written into the config
    file so curl's own environment reading never applies either way.

    *fail* (default ``True``) adds ``--fail-with-body``, so a 4xx/5xx
    response fails the curl invocation itself -- :func:`probe_head`
    passes ``False``, since any HTTP response (even 401/404/405) means
    the host answered, matching main's own pre-#778 probe and
    electricity's own ``head_probe`` (issue #778).
    """
    normalized_url = url if "://" in url else f"http://{url}"
    http_conventions.check_url(normalized_url)
    parts = urllib.parse.urlsplit(normalized_url)
    proxy_url = http_conventions.resolve_proxy(
        parts.scheme, parts.hostname or "", os.environ, port=parts.port
    )

    header_items = list(headers.items()) if isinstance(headers, Mapping) else list(headers)
    config_bytes = _curl_config_file(
        normalized_url, header_items, proxy_url=proxy_url, form_fields=form_fields
    ).encode()
    if len(config_bytes) > _MAX_CONFIG_BYTES:
        raise ValueError(
            f"url + headers are {len(config_bytes)} bytes, over the "
            f"{_MAX_CONFIG_BYTES}-byte limit for a single curl --config write"
        )
    cmd = [
        "curl",
        "-q",
        "--silent",
        "--show-error",
        # curl takes a dozen other schemes, `file` among them.
        "--proto",
        "=http,https",
        *(["--fail-with-body"] if fail else []),
        *([] if timeout_seconds is None else ["--max-time", f"{timeout_seconds:.10g}"]),
    ]
    write_out = _RETRY_AFTER_WRITE_OUT_FORMAT if _curl_supports_retry_after_header() else ""
    if report_status:
        write_out += _HTTP_STATUS_WRITE_OUT_FORMAT
    if write_out:
        cmd += ["--write-out", write_out]
    if data is not None:
        cmd += ["--data-binary", "@-"]
    cmd += list(extra_args)
    return config_bytes, cmd


def run_curl(
    *,
    url: str,
    headers: Mapping[str, str] | Sequence[tuple[str, str]] = (),
    data: str | None = None,
    timeout_seconds: int | ReplyLimit,
    form_fields: Sequence[tuple[str, str]] = (),
    text: bool = True,
    report_status: bool = False,
) -> subprocess.CompletedProcess[Any]:
    """Run curl with ``-q`` first, the URL, headers and any
    ``form_fields`` off argv, and ``data`` (if given) on stdin.

    The URL, headers and ``form_fields`` all travel through ``--config``
    (see :func:`_curl_config_file`) — on POSIX via an inherited pipe fd
    (:func:`_run_curl_posix`), on Windows via a per-user temp file removed
    in a ``finally`` (:func:`_run_curl_windows`), since Windows' `Popen`
    has neither `pass_fds` nor `/dev/fd`. The body, when present, travels
    on the *actual* stdin via ``--data-binary @-``; the config can't use
    that channel too, since a request can have both (never with
    ``form_fields``, which already builds its own multipart body curl
    sends in place of ``data``). Raises ``ValueError`` if ``url`` plus
    ``headers`` plus ``form_fields`` exceed ``_MAX_CONFIG_BYTES`` (that
    config is written to a pipe before curl starts on POSIX, and an
    oversized write would block forever instead of respecting
    ``timeout_seconds``). May raise ``FileNotFoundError`` if curl is not
    on PATH — callers translate that into their own error. ``text=False``
    (issue #818: ``comfyui``'s own image download) returns
    ``stdout``/``stderr`` as ``bytes``, for a binary response body.
    *report_status* has curl write the response's HTTP status to ``stderr``
    too, for :func:`extract_http_status`. A :class:`ReplyLimit` as
    *timeout_seconds* is for a call to a model: when it ends the call,
    ``stderr`` says so in its words.
    """
    limit, seconds = (
        (timeout_seconds, timeout_seconds.whole)
        if isinstance(timeout_seconds, ReplyLimit)
        else (None, int(timeout_seconds))
    )
    config_bytes, cmd = _build_config_and_cmd(
        url=url,
        headers=headers,
        data=data,
        timeout_seconds=seconds,
        extra_args=_connect_timeout(limit),
        form_fields=form_fields,
        report_status=report_status,
    )
    started_at = time.monotonic()
    try:
        if os.name == "nt":
            proc = _run_curl_windows(cmd, config_bytes, data, text=text)
        else:
            proc = _run_curl_posix(cmd, config_bytes, data, text=text)
        return proc if limit is None else _in_words_of(limit, proc, started_at)
    except OutputLimitExceeded as exc:
        raise OutputLimitExceeded("the response body has", exc.limit) from None


def _connect_timeout(limit: ReplyLimit | None) -> tuple[str, ...]:
    """curl gives up on connecting after five minutes by itself, sooner than
    the limits that nobody set."""
    if limit is None or limit.is_set:
        return ()
    longest = limit.first_byte if limit.whole is None else limit.whole
    return ("--connect-timeout", f"{longest:.10g}")


def _ended_by_limit(cmd: Any, words: str) -> subprocess.CompletedProcess[Any]:
    """A call that a time limit ended, as curl reports one: exit 28. What had
    come is left out, since an error shows a body in place of the reason."""
    return subprocess.CompletedProcess(cmd, 28, "", f"curl: (28) {words}")


def _in_words_of(
    limit: ReplyLimit, proc: subprocess.CompletedProcess[Any], started_at: float
) -> subprocess.CompletedProcess[Any]:
    """*proc*, or, when *limit* is what ended it, the same in its words. curl
    also exits with 28 when the system gives up on connecting."""
    if proc.returncode != 28 or limit.whole is None:
        return proc
    if time.monotonic() - started_at < limit.whole:
        return proc
    return _ended_by_limit(proc.args, limit.whole_words())


def probe_head(url: str, *, timeout_seconds: int) -> subprocess.CompletedProcess[str]:
    """``HEAD url`` through the same ``--config`` plumbing as :func:`run_curl`
    -- a schemeless ``url`` normalized and the proxy decision applied
    before any I/O, argv carrying nothing a configured ``base_url``'s
    userinfo could put on ``ps`` (issue #778), for a surface that only
    needs to know a server answers, not to read its body. ``fail=False``:
    any HTTP response, even a 401/404/405, means the host is reachable --
    this probe cares only about a connection-level failure, matching
    main's own pre-#778 probe and electricity's own ``head_probe`` (issue
    #778).
    """
    config_bytes, cmd = _build_config_and_cmd(
        url=url,
        headers=(),
        data=None,
        timeout_seconds=timeout_seconds,
        extra_args=("--head",),
        fail=False,
    )
    if os.name == "nt":
        return _run_curl_windows(cmd, config_bytes, None)
    return _run_curl_posix(cmd, config_bytes, None)


def run_curl_streaming(
    *,
    url: str,
    headers: Mapping[str, str] | Sequence[tuple[str, str]] = (),
    data: str | None = None,
    limit: ReplyLimit,
    on_line: Callable[[str], None],
) -> subprocess.CompletedProcess[str]:
    """Like :func:`run_curl`, but calls ``on_line`` with each line of the
    response body as curl writes it, rather than only once the whole call
    is done.

    Everything :func:`run_curl` guarantees still holds: ``-q`` first, the
    URL/headers off argv via the same ``--config`` plumbing, the body (if
    any) on stdin, the Retry-After write-out marker and credential masking,
    and the same :func:`~circuitry.core.cancellation.run_tracked`
    registration — a cancelled run or a timed-out call kills this curl
    exactly as it kills a non-streaming one. ``--no-buffer`` is added so
    curl flushes each chunk to stdout as it arrives rather than waiting for
    its own output buffer to fill. The returned ``CompletedProcess`` carries
    the complete joined stdout, the same ``returncode``/``stderr`` a failed
    call would have without streaming, so :func:`curl_failure_message` on a
    failure needs no special casing.

    A *limit* without ``whole`` seconds ends the call only when nothing has
    come for too long, measured here: curl's own ``--speed-time`` counts bytes
    a second, and a slow model writes very few (#1164). curl keeps the TCP
    connection alive by default.
    """
    config_bytes, cmd = _build_config_and_cmd(
        url=url,
        headers=headers,
        data=data,
        timeout_seconds=limit.whole,
        extra_args=("--no-buffer", *_connect_timeout(limit)),
    )
    silence = (
        SilenceLimit(limit.first_byte, limit.silence) if limit.whole is None else None
    )
    started_at = time.monotonic()
    run = _run_curl_windows if os.name == "nt" else _run_curl_posix
    try:
        proc = run(cmd, config_bytes, data, on_line=on_line, silence=silence)
    except OutputSilent as exc:
        words = limit.silence_words(before_first_byte=exc.before_first_byte)
        return _ended_by_limit(exc.cmd, words)
    return _in_words_of(limit, proc, started_at)
