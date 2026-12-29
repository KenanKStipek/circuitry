from __future__ import annotations

import json
from collections.abc import Callable
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Protocol

from ..cli.redaction import redact

if TYPE_CHECKING:
    from ..preflight import CheckResult

#: Cap on the response-body excerpt `http_error_excerpt` returns — enough
#: to carry a validation reason without turning a failure message into the
#: whole body (see `_RAW_META_MAX_BYTES` in `core/tool.py` for the same
#: concern on `meta.raw`).
_ERROR_EXCERPT_MAX_CHARS = 500

#: Appended to a trusted-only-param refusal (#604): names the fix for a
#: limited document. A bundled or library entry can be ejected (`cof eject
#: <name>`) and the copy run by path; anything else can be run by path
#: directly.
LIMITED_WRITE_FIX = (
    " — a bundled or library entry can be ejected (`cof eject <name>`) and "
    "run by path instead"
)


def http_error_excerpt(
    body: str,
    *,
    max_chars: int = _ERROR_EXCERPT_MAX_CHARS,
    scrub_secrets: Callable[[str], str] | None = None,
) -> str:
    """A bounded, redacted explanation of an HTTP error response body, for
    the http-family tool plugins (`http`, `web_fetch`, `webhook`, `linear`).

    Prefers the JSON `error`/`message`/`detail` field when the body parses
    as one (ComfyUI-shaped bodies nest it under `error.message`; most APIs
    use one of the three flat), falling back to the first `max_chars`
    characters of the raw body otherwise. Unlike `meta.raw` (redacted
    centrally by `core/tool.py`'s `_capped_raw`), a plugin's own `stderr`/
    error string is never redacted downstream, so this redacts the body
    itself, the same `cli/redaction.redact` deny-list `meta.raw` uses,
    before any of it reaches a failure message.

    *scrub_secrets*, when given, also replaces a resolved secret with its
    placeholder in whichever field this returns (#600): a raw-text scrub of
    *body* before it ever reaches this function (as `http`'s caller already
    does) still misses a secret the server wrote with JSON escapes (a
    literal slash as a backslash-slash pair, or a non-ASCII character as a
    six-character backslash-u escape) — decoding undoes the escaping, so
    the parsed `error.message` this picks out can hold the literal value
    even when the undecoded raw text never matched.
    """

    def _finish(text: str) -> str:
        return scrub_secrets(text) if scrub_secrets is not None else text

    text = (body or "").strip()
    if not text:
        return ""
    try:
        parsed: Any = json.loads(text)
    except json.JSONDecodeError:
        redacted_text = redact(text)
        finished = _finish(redacted_text if isinstance(redacted_text, str) else text)
        return finished[:max_chars]
    if isinstance(parsed, dict):
        redacted = redact(parsed)
        if isinstance(redacted, dict):
            error = redacted.get("error")
            if isinstance(error, dict):
                message = error.get("message")
                if isinstance(message, str) and message:
                    return _finish(message)[:max_chars]
            if isinstance(error, str) and error:
                return _finish(error)[:max_chars]
            for key in ("message", "detail"):
                value = redacted.get(key)
                if isinstance(value, str) and value:
                    return _finish(value)[:max_chars]
        # No recognized reason field (e.g. GraphQL-style `errors: [...]` or a
        # validation body with its own shape): fall back to the whole body,
        # but the *redacted* copy, never the raw `text` — a sibling
        # credential-shaped field (e.g. an echoed `api_key`) must not reach
        # the failure message just because it wasn't under `error`/`message`/
        # `detail`. `redact(text)` on the raw string only matches when the
        # whole string is itself a JWT/key/URL, so it would let this through.
        # `_finish` runs before the `[:max_chars]` cut (#600): a secret JSON
        # decoding exposed (an escaped slash, a `\uXXXX` character) can start
        # anywhere in the serialized text, including just before the cut.
        return _finish(json.dumps(redacted, ensure_ascii=False))[:max_chars]
    if isinstance(parsed, list):
        redacted_list = redact(parsed)
        return _finish(json.dumps(redacted_list, ensure_ascii=False))[:max_chars]
    redacted_text = redact(text)
    finished = _finish(redacted_text if isinstance(redacted_text, str) else text)
    return finished[:max_chars]


@dataclass(frozen=True)
class ToolResult:
    value: Any
    raw: dict[str, Any]
    stdout: str | None = None
    stderr: str | None = None
    exit_code: int | None = None
    #: Whether the tool call itself succeeded. ``False`` is the one signal
    #: ToolRuntime treats as a failure without an exception: it sets
    #: ``meta.error`` and applies the effect's ``on_error`` exactly as it
    #: would for a raised exception. Plugins that can detect a genuine
    #: failure without raising (e.g. an HTTP-family plugin surfacing a
    #: 4xx/5xx response instead of raising on it) set this; everything else
    #: defaults to ``True`` and keeps raising for real errors.
    ok: bool = True
    #: A plugin that spends model usage (currently only ``agent``, over its
    #: session's turns) reports it here; ``None`` otherwise. ToolRuntime
    #: copies a value that isn't ``None`` into ``meta.tokens_sent``,
    #: ``meta.tokens_received`` and ``meta.cost_usd`` — the same fields a
    #: ``prompt`` effect sets — so the run's totals and the ``dynamic``
    #: tree's token sums count it without a special case.
    tokens_sent: int | None = None
    tokens_received: int | None = None
    #: Cache reads/writes behind ``tokens_sent`` (which already includes
    #: them), each ``None`` unless the plugin's own call reported one
    #: (#627) -- copied the same way into ``meta.tokens_cached_in``/
    #: ``meta.tokens_cache_write`` when not ``None``.
    tokens_cached_in: int | None = None
    tokens_cache_write: int | None = None
    cost_usd: float | None = None
    #: ``True`` when ``value`` is the parsed JSON of ``stdout`` (``parse:
    #: json`` on a subprocess-family plugin). ``runtime.state.parsed_stdout:
    #: drop`` keeps such a ``stdout`` out of state (#592).
    stdout_parsed: bool = False
    #: What the user should know about a call that succeeded. ToolRuntime logs
    #: each one and records them in ``meta.warnings``, and the effect's ``end``
    #: line in ``--events`` carries them.
    warnings: tuple[str, ...] = ()


def _as_bool(value: Any, *, default: bool = False) -> bool:
    """String-aware boolean coercion for a tool param.

    Mustache renders a templated ``false`` as the literal string
    ``"False"``, and Python's ``bool("False")`` is ``True`` — plain
    ``bool(params.get(...))`` silently inverts a templated-false boolean
    param. ``None`` (the key absent) returns *default*; an actual ``bool``
    passes through; a string is false when it (case-insensitively, after
    stripping whitespace) is one of ``"false"``, ``"0"``, ``"no"``,
    ``"off"``, ``"n"`` or empty, true otherwise; anything else falls back to
    Python's own ``bool()``.
    """
    if value is None:
        return default
    if isinstance(value, bool):
        return value
    if isinstance(value, str):
        return value.strip().lower() not in ("false", "0", "no", "off", "n", "")
    return bool(value)


def _as_int(value: Any, *, param: str) -> int | None:
    """The whole number that *value* is, also as a text, as a template gives it;
    ``None`` where there is nothing. *param* names it in the error."""
    if isinstance(value, str):
        value = value.strip()
    if value is None or value in ("", [], {}):
        return None
    try:
        return int(value)
    except (TypeError, ValueError, OverflowError):
        raise ValueError(f"{param} must be a whole number, got {value!r}.") from None


_KINDS: dict[type, str] = {str: "text", list: "list", dict: "mapping"}


def _of_kind(
    value: Any, kind: type, *, param: str, what: str = "it", empty_text: bool = False
) -> Any:
    """*value*, which has to be a text, a list or a mapping, as *kind* says;
    ``None`` where it isn't there, or, with *empty_text*, is an empty text. One of
    another kind is an error, not left out: the tool would do something else than
    was meant. A number isn't made a text either, as YAML has changed it by then
    (``0012``, ``1700000000.123400``). *param* and *what* name it in the error."""
    if value is None or (empty_text and value == ""):
        return None
    if isinstance(value, kind):
        return value
    wanted = _KINDS[kind]
    hint = ""
    if kind is not str:
        hint = f" A template gives a text; {{from: <path>}} passes a {wanted} as it is."
    elif not isinstance(value, (list, dict)):
        hint = f" Put {what} in quotes."
    raise ValueError(f"{param} must be a {wanted}, got {type(value).__name__}.{hint}")


class ToolPlugin(Protocol):
    @property
    def name(self) -> str: ...

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult: ...

    def check(self) -> CheckResult: ...


def validate_tool_result(result: ToolResult, *, plugin_name: str) -> list[str]:
    """
    Validate plugin execute() output against normalized contract.

    Returns a list of diagnostics. Empty list means the contract is satisfied.
    """
    diagnostics: list[str] = []

    if not isinstance(result.raw, dict):
        diagnostics.append(
            f"{plugin_name}: 'raw' must be dict, got {type(result.raw).__name__}"
        )

    if result.stdout is not None and not isinstance(result.stdout, str):
        diagnostics.append(
            f"{plugin_name}: 'stdout' must be str|None, got {type(result.stdout).__name__}"
        )

    if result.stderr is not None and not isinstance(result.stderr, str):
        diagnostics.append(
            f"{plugin_name}: 'stderr' must be str|None, got {type(result.stderr).__name__}"
        )

    if result.exit_code is not None:
        if not isinstance(result.exit_code, int):
            diagnostics.append(
                f"{plugin_name}: 'exit_code' must be int|None, "
                f"got {type(result.exit_code).__name__}"
            )
        elif result.exit_code < 0:
            diagnostics.append(
                f"{plugin_name}: 'exit_code' must be >= 0, got {result.exit_code}"
            )

    if not isinstance(result.ok, bool):
        diagnostics.append(
            f"{plugin_name}: 'ok' must be bool, got {type(result.ok).__name__}"
        )

    return diagnostics
