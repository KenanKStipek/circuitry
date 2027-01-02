from __future__ import annotations

import copy
import dataclasses
import json
import logging
import math
import time
from collections.abc import Callable, Mapping
from contextlib import AbstractContextManager, nullcontext
from dataclasses import dataclass
from datetime import datetime, timezone
from functools import partial
from typing import Any, Literal

from rich.markup import escape

from ..adapters import Adapter
from ..adapters._retry import (
    RetryInfo,
    classify_exception,
    next_backoff_delay_ms,
    status_is_retryable,
)
from ..ask.sources import Answer
from ..ask.step import REFUSED_STEP_KEYS, is_ask, refused_step_keys
from ..ask.waiting import Question
from ..capability_gate import (
    LIBRARY_ROOT_KEY,
    as_the_document_reads_it,
    without_the_users_addresses,
)
from ..cli.redaction import redact
from ..default_models import model_argument
from ..generated_doc import GENERATED_DOCUMENT_IS_GENERATED_KEY as _IS_GENERATED_KEY
from ..generated_doc import dispatch_errors
from ..output import console as _console
from ..output import live_region as _live_region
from ..plugins._subprocess import GenericSubprocessTool, ParseFailure, ProcessExitError
from ..plugins.agent import AgentPlugin
from ..plugins.ask import AskPlugin
from ..plugins.base import ToolResult
from ..plugins.cel import CelPlugin
from ..plugins.ffmpeg import FfmpegPlugin
from ..plugins.http import HttpPlugin
from ..plugins.shell import ShellPlugin
from ..plugins.sql import SqlPlugin, goes_to_a_server
from ..plugins.sql.job import cannot_connect
from ..plugins.web_search import WebSearchPlugin
from ..reply_limit import SetTimeout
from ..secrets import (
    SecretError,
    SecretRef,
    SecretValues,
    env_secret_refs,
    has_secret_key,
    is_secret_ref,
    secret_ref,
    secret_ref_error,
)
from .cancellation import RunCancelledBySignal, get_token, process_token
from .concurrency import RUNTIME_CONFIG_KEY as _CONCURRENCY_LIMITER_KEY
from .effect_identity import model_call, step_label
from .expect import ExpectDef, evaluate_expect, expect_failure_summary
from .label import render_effect_label
from .output_limit import (
    MAX_OUTPUT_MB,
    OutputLimitExceeded,
    output_limited_to,
    resolve_output_limit,
)
from .parsed_stdout import dropped_stdout_fields, drops_parsed_stdout
from .prompt import RetryPolicyDef
from .prompt_compose import (
    declared_prompts,
    known_effect_names,
    render_with_composition,
)
from .prompt_files import DispatchFileSource, DispatchFileText, read_dispatch_file
from .store import Store
from .timeout_ref import TimeoutFrom, resolve_timeout_ms
from .tool_param_check import param_problems
from .use import REFERENCE_AS_KEY, _resolve_reference, serialize_reference

logger = logging.getLogger(__name__)


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _attempt_entry(
    meta: dict[str, Any],
    *,
    created_at: str,
    completed_at: str,
    value: Any,
    error: str | None,
) -> dict[str, Any]:
    """One ``meta.attempts`` entry for a tool: ``core.use._attempt_entry``'s
    counterpart. ``exit_code``/``status_code`` are included only when this
    attempt's own ``meta`` carries them -- today, every tool sets
    ``exit_code`` (``None`` for a non-process plugin) and only the
    HTTP-family plugins ever set ``status_code``.
    """
    entry: dict[str, Any] = {
        "created_at": created_at,
        "completed_at": completed_at,
        "value": copy.deepcopy(value),
        "error": error,
        "expect": copy.deepcopy(meta.get("expect")),
    }
    if "exit_code" in meta:
        entry["exit_code"] = meta["exit_code"]
    if "status_code" in meta:
        entry["status_code"] = meta["status_code"]
    return entry


def _waits_for_a_person(store: Store, meta: dict[str, Any], question: dict[str, Any]) -> None:
    meta["question"] = question
    store.publish()


def _take_answer(
    store: Store, meta: dict[str, Any], name: str, question: Question
) -> Answer | None:
    """The answer that the run has for the step *name*. One of ``--answers`` is used up
    whatever becomes of the step, and a run that goes on has to know that."""
    answer = store.answer_for(name, question)
    if answer is not None and answer.source == "answers":
        meta["question"] = {"from": answer.source}
    return answer


def _write_attempts(meta: dict[str, Any], attempts: list[dict[str, Any]]) -> None:
    """``meta.attempts``, always written as the last key of *meta* -- same
    contract as ``core.use._write_attempts``."""
    meta.pop("attempts", None)
    meta["attempts"] = list(attempts)


#: Providers whose raw["status"] is an HTTP status code, not some other
#: plugin's unrelated int field that happens to be named "status".
_HTTP_FAMILY_PROVIDERS = frozenset({"http", "web_fetch", "webhook", "linear", "systemone"})

#: Cap on meta.raw's serialized size, in bytes, after redaction. Protects
#: state (and anything that mirrors it: --out, --live-state, persisted
#: snapshots) from a provider response ToolResult.raw is large enough to
#: carry (e.g. a big HTTP body echoed verbatim) — see orchestration-reference.md.
_RAW_META_MAX_BYTES = 64 * 1024


def _capped_raw(raw: dict[str, Any]) -> dict[str, Any]:
    """Redact *raw*, then replace it with a truncation marker if it's still
    too big to store safely in state.

    Returns the JSON round-tripped copy, not *redacted* itself: callers
    that serialize state (``--out``, the SQL/Postgres stores) use plain
    ``json.dumps`` with no ``default=``, so a plugin ``raw`` containing
    e.g. ``bytes`` or a ``datetime`` would otherwise crash them later.
    """
    redacted = redact(raw)
    try:
        encoded = json.dumps(redacted, ensure_ascii=False, default=str).encode("utf-8")
    except (TypeError, ValueError):
        return redacted
    if len(encoded) <= _RAW_META_MAX_BYTES:
        result: dict[str, Any] = json.loads(encoded)
        return result
    return {
        "_truncated": True,
        "_original_bytes": len(encoded),
        "_preview": encoded[:_RAW_META_MAX_BYTES].decode("utf-8", errors="ignore"),
    }


#: Tools that go to a server which the user's settings name.
_USERS_SERVERS = frozenset({"comfyui", "mcp", "postgres", "surrealdb", "systemone"})


def _without_its_address(
    defn: ToolDefinition, result: ToolResult, runtime_config: dict[str, Any]
) -> ToolResult:
    """*result*, as the enclosing document may read it, of a tool that goes to
    a server of the user's."""
    if LIBRARY_ROOT_KEY not in runtime_config:
        return result
    provider, raw, stderr = defn.provider.strip().lower(), result.raw, result.stderr
    if stderr:
        # A driver names the host and the login, without a `://`.
        no_connection = provider in ("postgres", "sql") and stderr.startswith(cannot_connect(provider))
        instead = f"{cannot_connect(provider)}." if no_connection else None
        stderr = as_the_document_reads_it(stderr, runtime_config, instead=instead)
    if provider in ("surrealdb", "web_search"):
        raw = {key: value for key, value in raw.items() if key != "url"}
    return dataclasses.replace(result, raw=raw, stderr=stderr)


def _scrub_result(result: ToolResult, secrets: SecretValues) -> ToolResult:
    """*result* with every secret this dispatch resolved replaced by its
    placeholder, wherever the plugin's output echoes it (#598)."""
    return dataclasses.replace(
        result,
        value=secrets.scrub(result.value),
        raw=secrets.scrub(result.raw),
        stdout=secrets.scrub(result.stdout),
        stderr=secrets.scrub(result.stderr),
    )


def _elapsed_str(seconds: float) -> str:
    if seconds >= 1:
        return f"{seconds:.2f}s"
    return f"{seconds * 1000:.0f}ms"


def _plugin_target(plugin: Any, mtag: str = "") -> str:
    """Return 'name · model @ host' or 'name @ host' mirroring _adapter_target in prompt.py."""
    from urllib.parse import urlparse

    from .. import http_conventions

    name = getattr(plugin, "name", "unknown")
    base_url = getattr(plugin, "base_url", None)
    label = f"{name} · {mtag}" if mtag else name
    if base_url:
        # A `base_url` with no parseable hostname falls back to naming
        # the whole value redacted, never raw (issue #819).
        host = urlparse(str(base_url)).hostname or http_conventions.redact_request_url(
            str(base_url)
        )
        return f"{label} @ {host}"
    return label


def _model_tag(rendered: dict[str, Any]) -> str:
    """Return a short model name from rendered params, stripping the file extension."""
    import os
    model = rendered.get("model")
    if not model:
        return ""
    name = os.path.basename(str(model))
    for ext in (".safetensors", ".ckpt", ".pt", ".bin", ".gguf"):
        if name.endswith(ext):
            name = name[: -len(ext)]
            break
    return name


def _format_output(value: Any) -> str:
    """Format a result value for the done line (e.g. file path, with size if it's a file)."""
    if value is None:
        return ""
    s = str(value)
    try:
        import os
        size = os.path.getsize(s)
        if size >= 1_048_576:
            size_str = f"{size / 1_048_576:.1f} MB"
        elif size >= 1024:
            size_str = f"{size / 1024:.0f} KB"
        else:
            size_str = f"{size} B"
        return f"{s} ({size_str})"
    except (OSError, ValueError):  # (ValueError: a NUL in it, or a lone surrogate)
        return s


#: The keys of a by-reference ``params`` leaf: ``{from: <path>}``, optionally
#: with a ``default:`` for when the path doesn't resolve (#234) and an
#: ``as:`` modifier naming the form the value takes (``json``, #566).
PARAM_REFERENCE_KEY = "from"
PARAM_DEFAULT_KEY = "default"
PARAM_AS_KEY = REFERENCE_AS_KEY


@dataclass(frozen=True)
class ParamReference:
    path: str
    has_default: bool = False
    default: Any = None
    as_format: Any = None


def param_reference(value: Any) -> ParamReference | None:
    """A ``params`` leaf's ``{from: <path>}`` (optionally ``default:``, ``as:``), or None.

    Only a mapping whose keys are ``from`` plus any of ``default`` and ``as``,
    and a string ``from`` value, is a reference — any other mapping (including
    one with other keys mixed in) is passed through literally, same as before.
    ``params_json`` is the way to pass a literal one-key ``{from: ...}`` dict.
    ``as_format`` is the ``as:`` value as written; ``cof check`` rejects any
    other than ``json`` (``validate_reference_as``).
    """
    if not isinstance(value, dict):
        return None
    if PARAM_REFERENCE_KEY not in value:
        return None
    if not set(value) <= {PARAM_REFERENCE_KEY, PARAM_DEFAULT_KEY, PARAM_AS_KEY}:
        return None
    path = value[PARAM_REFERENCE_KEY]
    if not isinstance(path, str):
        return None
    return ParamReference(
        path=path.strip(),
        has_default=PARAM_DEFAULT_KEY in value,
        default=value.get(PARAM_DEFAULT_KEY),
        as_format=value.get(PARAM_AS_KEY),
    )


def render_param(
    value: Any,
    ctx: dict[str, Any],
    *,
    path: str,
    label: Callable[[str], str],
    text: Callable[[str, str], str],
) -> Any:
    """*value* with its ``{from: <path>}`` leaves resolved and every other
    string rendered by *text* (given the string and its own path).

    Shared by a tool's ``params`` (:func:`_render_params`) and the ``state``
    of a ``mode: decision`` condition (``core.decision``); *label* names a
    leaf in an error the way its owner does.
    """
    if is_secret_ref(value):
        # Resolved at dispatch, never rendered (#598).
        return dict(value)
    ref = param_reference(value)
    if ref is not None:
        resolved = _resolve_reference(ctx, ref.path)
        if resolved is None:
            if not ref.has_default:
                raise ValueError(
                    f"{label(path)}: '{{from: {ref.path}}}' did not resolve to a value."
                )
            resolved = ref.default
        return serialize_reference(
            resolved, as_value=ref.as_format, label=label(path), path=ref.path
        )
    if isinstance(value, str):
        return text(value, path)

    def child(item: Any, item_path: str) -> Any:
        return render_param(item, ctx, path=item_path, label=label, text=text)

    if isinstance(value, dict):
        return {k: child(v, f"{path}.{k}") for k, v in value.items()}
    if isinstance(value, list):
        return [child(item, f"{path}[{i}]") for i, item in enumerate(value)]
    return value


def _render_params(
    params: dict[str, Any],
    ctx: dict[str, Any],
    *,
    name: str,
    declared: dict[str, str] | None = None,
    known_names: frozenset[str] = frozenset(),
) -> dict[str, Any]:
    """Resolve by-reference leaves, then Mustache-render every remaining string in params.

    A ``{from: <path>}`` leaf, at any depth in ``params`` (objects and lists),
    passes the value at *path* through untouched — typed, deep-copied, never
    rendered — the same contract as a ``use`` effect's own by-reference
    inputs (``core.use._render_inputs``). A path that doesn't resolve raises,
    naming the param's own path, unless the leaf also carries ``default:``,
    which is used as-is (mirroring how ``interface.inputs`` defaults fill an
    unresolved/absent value). ``as: json`` serializes the value (the default
    included) to compact JSON text instead, so a string-only param can carry
    an object or array; a value JSON can't carry raises, naming its path (#566).
    Any other value that fails to render also
    raises, naming its path, rather than handing the tool unrendered text.
    """

    def text(template: str, path: str) -> str:
        return render_with_composition(
            template, ctx, declared=declared, known_effect_names=known_names, label=path
        )

    return {
        k: render_param(
            v,
            ctx,
            path=f"params.{k}",
            label=lambda path: f"Tool effect '{name}' param '{path}'",
            text=text,
        )
        for k, v in params.items()
    }


def _render_params_json(
    template: str,
    ctx: dict[str, Any],
    *,
    declared: dict[str, str] | None = None,
    known_names: frozenset[str] = frozenset(),
) -> dict[str, Any]:
    """Mustache-render params_json, then parse the result as a JSON object.

    params_json exists so a runtime-built array/object (e.g. a list of symbols
    from a prior step) can reach a tool call. Silently ignoring a bad template
    or malformed JSON would run the tool with a different params object than
    the author wrote, which is worse than surfacing the error.
    """
    rendered_text = render_with_composition(
        template,
        ctx,
        declared=declared,
        known_effect_names=known_names,
        label="params_json",
    )
    try:
        parsed = json.loads(rendered_text)
    except json.JSONDecodeError as e:
        raise ValueError(f"params_json did not render to valid JSON: {e}") from e
    if not isinstance(parsed, dict):
        raise ValueError(
            "params_json must render to a JSON object (dict), got "
            f"{type(parsed).__name__}"
        )
    return parsed


def _deep_merge_params(base: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    """Deep-merge *overlay* onto *base*; overlay keys win, nested dicts recurse."""
    merged = dict(base)
    for key, value in overlay.items():
        if key in merged and isinstance(merged[key], dict) and isinstance(value, dict):
            merged[key] = _deep_merge_params(merged[key], value)
        else:
            merged[key] = value
    return merged


#: Params a tool plugin treats as a security boundary (today: the ``shell``
#: plugin's allowlist). Honoured only from a document's literal, unrendered
#: ``params`` block — never ``params_json`` (runtime-built, can carry
#: model-generated content) and never a templated value within the literal
#: block, so neither can widen what a document is allowed to run. A
#: generated document's own ``service`` ``shell`` boundary is enforced
#: separately, by ``generated_doc`` against the *resolved* value, the same
#: string-aware way the plugin itself coerces it -- not by this check, which
#: would otherwise also refuse an author's own ``{from: ...}`` reference to
#: a value the author controls themselves (#772, #781).
_SECURITY_SENSITIVE_PARAM_KEYS: frozenset[str] = frozenset({"allowed_commands"})

#: Keys ``params_json`` can never set, in any document, generated or not
#: (#772) -- wider than :data:`_SECURITY_SENSITIVE_PARAM_KEYS` because
#: ``params_json`` is runtime-built and can carry model-generated content
#: regardless of which document it's in.
_PARAMS_JSON_FORBIDDEN_KEYS: frozenset[str] = frozenset({"allowed_commands", "shell"})


def _reject_templated_security_params(raw_params: dict[str, Any]) -> None:
    """Raise if a security-sensitive param's literal value isn't a plain list of strings.

    Covers: a templated string element (``{{`` — its real content isn't known
    until render time, which defeats the point of a boundary the document
    author is meant to write down plainly); a ``{from: <path>}`` reference as
    the whole value or as a list item (#234 made this reachable — a
    by-reference value can carry runtime or model-generated content, e.g.
    REST/MCP caller input or an LLM step's output, same as a templated
    string); and any other non-string list item.
    """
    for key in _SECURITY_SENSITIVE_PARAM_KEYS:
        if key not in raw_params:
            continue
        value = raw_params[key]
        if param_reference(value) is not None:
            raise ValueError(
                f"params.{key} must be a literal list of strings; a by-reference "
                "'{from: ...}' value is not honoured for this security-sensitive setting."
            )
        if not isinstance(value, list):
            continue
        for item in value:
            if not isinstance(item, str):
                raise ValueError(
                    f"params.{key} must be a literal list of strings; a "
                    "by-reference '{from: ...}' value is not honoured for this "
                    "security-sensitive setting."
                )
            if "{{" in item:
                raise ValueError(
                    f"params.{key} must be a literal list of strings; a templated "
                    "value is not honoured for this security-sensitive setting."
                )


def _reject_params_json_security_overrides(overlay: dict[str, Any]) -> None:
    """Raise if a rendered ``params_json`` tries to set a security-sensitive key.

    ``params_json`` is a runtime-built JSON object — it can carry
    model-generated content (#203) — so it must never be the source of a
    plugin's own allowlist; only a document's literal ``params`` block is.
    """
    overridden = _PARAMS_JSON_FORBIDDEN_KEYS & overlay.keys()
    if overridden:
        raise ValueError(
            f"params_json must not set {sorted(overridden)}: security-sensitive "
            "settings are only honoured from a document's literal params block."
        )


class _ToolSpinner:
    """Animated single-line spinner for a tool effect running in sequential mode."""

    _SPINNER = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"

    def __init__(
        self,
        name: str,
        target: str = "",
        indent: str = "",
        ancestors: list | None = None,
    ) -> None:
        self._name = name
        self._target = escape(target)
        self._indent = indent
        self._start = time.monotonic()
        self._ancestors = ancestors or []

    def __rich__(self) -> str:
        from .dynamic import _render_ancestors

        elapsed = time.monotonic() - self._start
        char = self._SPINNER[int(elapsed * 8) % len(self._SPINNER)]
        parts: list[str] = []
        if self._target:
            parts.append(self._target)
        parts.append(_elapsed_str(elapsed))
        suffix = " | ".join(parts)
        lines = _render_ancestors(self._ancestors, self._SPINNER)
        lines.append(
            f"{self._indent}[info]{char}[/info] [white]⚙[/white]"
            f" {self._name} [dim]{suffix}[/dim]"
        )
        return "\n".join(lines)


@dataclass(frozen=True)
class ToolDefinition:
    name: str
    provider: str
    params: dict[str, Any]
    params_json: str | None = None
    prompt: str | None = None
    model: str | None = None
    #: A literal, or ``{from: <path>, default: <int>}`` read from state at each
    #: attempt's dispatch (#564).
    timeout_ms: int | TimeoutFrom | None = None
    on_error: Literal["fail", "skip", "continue"] = "fail"
    description: str | None = None

    # Reliability (#273) — same key names, default and backoff as prompts
    # (see core.prompt.RetryPolicyDef). None: one attempt, no retry.
    retries: RetryPolicyDef | None = None

    # Output check (#273), run after a successful attempt — see core.expect.
    expect: ExpectDef | None = None

    # False = skip execution and write a disabled node (see core.disabled).
    enabled: bool = True

    # Named concurrency-group slot this effect holds for the duration of its
    # dispatch (core.concurrency.RunConcurrencyLimiter) — None means it only
    # ever competes for runtime.max_concurrency's run-wide slots, if any are
    # configured. A tool effect is a leaf, so this is where a slot is
    # actually held; see #274.
    group: str | None = None

    #: ``True`` when the effect's document is not trusted (not run by path,
    #: see ``compile_orchestration``'s *trusted*), whatever its provider, so
    #: a profile that switches the provider to ``http``/``comfyui``/``s3``
    #: keeps it. A limited ``systemone`` effect reads a ``state_file`` only
    #: inside :attr:`confine_to`, and none at all when that is ``None`` (the
    #: document has no project); a limited ``http`` effect never saves a
    #: file (``save_to``, ``within``); a limited ``comfyui`` effect never
    #: saves its image locally (``image_output``, ``image_dir``); a limited
    #: ``s3`` effect never saves a fetched object locally (``mode: get``
    #: with ``path``). ``False`` means unconfined: a trusted document.
    limited: bool = False

    #: The project a limited ``systemone`` effect's ``within`` must stay inside
    #: (the same root a ``{file: ...}`` prompt is confined to, as
    #: ``DispatchFileSource.confine_to``); ``None`` when not limited, or when
    #: the document has no project.
    confine_to: str | None = None

    #: For an ``agent`` effect: ``params.prompt`` of ``{file: {from: <state
    #: path>}, within: <dir>}`` (#591), read once when the effect dispatches;
    #: ``prompt`` is then absent from :attr:`params`.
    prompt_file: DispatchFileSource | None = None

    #: An optional Mustache template (#861), rendered against the same
    #: context ``params``/``params_json`` render against, right as this
    #: tool starts. See core.label.render_effect_label.
    label: str | None = None


#: Fallback when neither the effect's ``timeout_ms`` nor
#: ``runtime.tools.timeout_seconds`` in config is set. Tools get their own
#: budget here, independent of whatever the run's LLM adapter is
#: configured with (``runtime.adapters.<name>.timeout_seconds``) — see
#: ToolRuntime._resolve_timeout_seconds.
DEFAULT_TOOL_TIMEOUT_SECONDS = 300

#: What an error of a tool's ``expect:`` calls the limit that it has.
_EFFECT_TIMEOUT_SETTING = "the tool's `timeout_ms`"
_CONFIG_TIMEOUT_SETTING = "`runtime.tools.timeout_seconds`"


def require_allowed(defn: ToolDefinition, runtime_config: Mapping[str, Any]) -> None:
    """Raise if the run may not use the tool of *defn* at all. That ends the run,
    whatever the step's ``on_error`` says."""
    from ..allowlist_gate import allowed_tools, require_tool
    from ..capability_gate import require_within_ceiling
    from ..plugins.capabilities import capabilities_of, tool_capabilities

    require_tool(defn.provider, allowed_tools(runtime_config))
    # Backstop for #275: the static consent walk can miss a tool effect
    # reached through a form it doesn't parse (e.g. a legacy 'steps:'
    # branch type it doesn't recognize, or a provider: only knowable
    # after templating) — this check sees the provider actually about
    # to run, so no such gap can skip the capability ceiling.
    require_within_ceiling(
        f"tool '{defn.provider}'",
        # What `sql` is depends on its `kind`.
        tool_capabilities("sql", defn.params, overlaid=defn.params_json is not None)
        if defn.provider.strip().lower() == "sql"
        else capabilities_of(defn.provider),
        runtime_config,
    )


class ToolRuntime:
    """
    Executes a ToolDefinition against a plugin + store.
    Writes:
      <name>.value
      <name>.meta{created_at, completed_at, provider, params_rendered, stdout, stderr, exit_code, error, retries_used?, attempts?}

      ``meta.created_at`` is the start of this pass's first attempt, not
      reset on a retry, so a reader can time the whole pass (including
      backoff) from it. ``meta.retries_used`` is set on both a successful
      and a failed outcome, to the index of the attempt that decided the
      outcome; it's absent, not 0, when the first attempt is also the last
      (#421) — same rule as a prompt effect (core.prompt.PromptRuntime).

      ``meta.attempts`` is present exactly when ``meta.retries_used`` is:
      one entry per attempt this pass made, oldest first, the last entry
      repeating the fields that decided the outcome. Each entry carries its
      own ``created_at``, ``completed_at``, ``value``, ``error``, ``expect``
      (this attempt's own ``meta.expect``, or ``None`` when the check never
      ran), then ``exit_code`` and ``status_code`` -- each only when this
      attempt's own ``meta`` carries it. It is cleared at the start of every
      pass, so a reused node never shows an earlier pass's attempts, and it
      is always the last key of ``meta`` (#668).

      ``meta.params_rendered`` is redacted (``cli.redaction.redact``) before
      storage; the plugin itself still receives the unredacted values (#238).

      ``meta.exit_code`` means a process exit code only (binary/shell/other
      process-backed plugins) — it is ``None`` for every other plugin. A
      process that exits non-zero without ``allow_nonzero`` fails the step
      and still records its code here (``stdout``/``stderr`` stay ``None``);
      a timeout, a missing binary or a cancelled step leaves it ``None``, and
      so does a program stopped at the step's output limit (``max_output_mb``,
      #1093), whose ``stdout``/``stderr`` hold what it had printed. A
      tool fails — ``meta.error`` is set and ``on_error`` applies — whenever
      the plugin raises, or returns a ``ToolResult`` with ``ok=False``. HTTP-
      family plugins (``http``, ``web_fetch``, ``webhook``, ``linear``,
      ``systemone``) fail this way on a 4xx/5xx response by default and set
      ``meta.status_code`` to the HTTP status; all but ``systemone`` have a
      per-effect opt-out param (see each plugin's docstring) that restores
      the old always-succeeds behaviour.
      Soft-failure plugins (``wikipedia``, ``dns``, ``port_check``,
      ``validate_yaml``) report their own outcome via ``value``/``raw``
      fields with ``ok`` staying ``True`` — see orchestration-reference.md.

      ``meta.raw`` is the plugin's ``ToolResult.raw``, redacted and
      size-capped (``_RAW_META_MAX_BYTES``); always set for a tool effect
      that returned a result. Prompt effects never set it.

      ``meta.warnings`` is the plugin's ``ToolResult.warnings``, each of them
      also logged; absent when there are none.

      ``meta.binary`` is also set for binary-wrapping tool plugins
      (the resolved absolute executable path), when the plugin's result
      carries one.

      Under ``runtime.state.parsed_stdout: drop`` (#592), a result whose
      stdout parsed (``ToolResult.stdout_parsed``) records ``meta.stdout``
      as ``None`` plus ``meta.stdout_chars`` and ``meta.stdout_sha256``.

      ``meta.tokens_sent``/``meta.tokens_received``/``meta.cost_usd`` are
      set, the same fields a ``prompt`` effect uses, when the plugin's
      ``ToolResult`` reports a value that isn't ``None`` — absent otherwise,
      so a tool that never spends model usage gains no new meta keys.
      ``tokens_sent``/``tokens_received`` are the attempt that decided this
      pass's outcome; ``tokens_sent_total``/``tokens_received_total`` sum
      every attempt this pass made (retried or not), the same total/
      non-total split a prompt effect's own retries record.
    """

    def __init__(
        self,
        definition: ToolDefinition,
        *,
        runtime_config: dict[str, Any] | None = None,
        dry_run: bool = False,
        # Accepted for the dynamic/loop/conditional containers that pass their
        # resolved LLM-adapter timeout here unconditionally, but not used to
        # compute the tool's own timeout budget below — see _resolve_timeout_seconds.
        timeout_seconds: int = 300,
        verbose: bool = False,
        depth: int = 0,
        cb_start: Callable[[], None] | None = None,
        cb_done: Callable[[str], None] | None = None,
        cb_error: Callable[[str], None] | None = None,
        cb_running: Callable[[str, int], None] | None = None,
        display_name: str | None = None,
        ancestors: list | None = None,
        # Only needed for `expect: {mode: model, ...}` (#273) — every other
        # tool effect ignores both. Optional (unlike prompt/use, which always
        # have one): most call sites exist to build/run a plugin, not to ask
        # a model anything.
        adapter: Adapter | None = None,
        model: str | None = None,
        model_locked: bool = False,
    ):
        self.defn = definition
        self.runtime_config = runtime_config or {}
        self.dry_run = dry_run
        self.timeout_seconds = timeout_seconds
        self.verbose = verbose
        self.depth = depth
        self.cb_start = cb_start
        self.cb_done = cb_done
        self.cb_error = cb_error
        self.adapter = adapter
        self.model = model
        self.model_locked = model_locked
        self.cb_running = cb_running
        self.display_name = display_name or definition.name
        self._ancestors = ancestors or []
        self._drop_parsed_stdout = drops_parsed_stdout(self.runtime_config)

    def _resolve_timeout_seconds(self, ctx: dict[str, Any]) -> SetTimeout:
        """The tool's own timeout budget for one attempt, in whole seconds,
        and the setting that changes it.

        ``timeout_ms`` on the effect wins when set (a ``{from: <path>}`` one
        is read from *ctx* now, #564), rounded up so a
        sub-second budget (e.g. 500) never floors to 0 and gets handed to
        a subprocess/curl/urlopen call as "no timeout" or "fail instantly"
        depending on the plugin. Otherwise ``runtime.tools.timeout_seconds``
        in config, defaulting to DEFAULT_TOOL_TIMEOUT_SECONDS — deliberately
        not ``self.timeout_seconds`` (the run's LLM adapter timeout, inherited
        unconditionally from the dynamic/loop/conditional containers): a tool
        run on the no-op adapter, or one that just needs more time than the
        model's socket timeout allows, shouldn't be bound by either.
        """
        timeout_ms = resolve_timeout_ms(
            self.defn.timeout_ms, ctx, effect_label=f"Tool effect '{self.defn.name}'"
        )
        if timeout_ms:
            return SetTimeout(max(1, math.ceil(timeout_ms / 1000)), _EFFECT_TIMEOUT_SETTING)
        default = SetTimeout(DEFAULT_TOOL_TIMEOUT_SECONDS, _CONFIG_TIMEOUT_SETTING)
        tools_cfg = self.runtime_config.get("tools")
        raw = tools_cfg.get("timeout_seconds") if isinstance(tools_cfg, dict) else None
        if raw is None:
            return default
        try:
            return SetTimeout(max(1, int(raw)), _CONFIG_TIMEOUT_SETTING)
        except (TypeError, ValueError):
            logger.warning(
                "Invalid runtime.tools.timeout_seconds=%r; using %ds",
                raw,
                DEFAULT_TOOL_TIMEOUT_SECONDS,
            )
            return default

    def _secret_headers(self, rendered: dict[str, Any]) -> dict[str, SecretRef]:
        """The ``http`` headers whose value is a ``{secret: ...}`` reference
        (#598), by header name.

        Only a reference the document wrote in its literal ``params.headers``
        is honoured: one that reaches the headers any other way (``params_json``,
        a ``{from: ...}`` value, a list of pairs) could name a secret from state
        or a model's output, and is an error.
        """
        literal = self.defn.params.get("headers")
        literal_refs = (
            {header: ref for header, value in literal.items() if (ref := secret_ref(value))}
            if isinstance(literal, dict)
            else {}
        )
        headers = rendered.get("headers")
        if isinstance(headers, dict):
            pairs: list[tuple[Any, Any]] = list(headers.items())
        elif isinstance(headers, list):
            pairs = [
                (item[0], item[1])
                for item in headers
                if isinstance(item, (list, tuple)) and len(item) == 2
            ]
        else:
            pairs = []
        found: dict[str, SecretRef] = {}
        for header, value in pairs:
            if not has_secret_key(value):
                continue
            ref = secret_ref(value)
            if (
                not isinstance(headers, dict)
                or ref is None
                or literal_refs.get(header) != ref
            ):
                raise ValueError(
                    f"Tool effect '{self.defn.name}' params.headers.{header}: a "
                    "{secret: ...} value is honoured only when the document writes "
                    "it in params.headers itself."
                )
            found[str(header)] = ref
        return found

    def _runtime_with_env_secrets(self, secrets: SecretValues) -> dict[str, Any]:
        """The runtime config the plugin is built from: this provider's
        ``runtime.plugins.<name>.env`` with each ``{secret: ...}`` value
        resolved (#598). Unchanged when it names none."""
        plugin_name = self.defn.provider.strip().lower()
        plugins = self.runtime_config.get("plugins")
        cfg = plugins.get(plugin_name) if isinstance(plugins, dict) else None
        env = cfg.get("env") if isinstance(cfg, dict) else None
        for var, value in env.items() if isinstance(env, dict) else ():
            problem = secret_ref_error(value) if has_secret_key(value) else None
            if problem is not None:
                raise SecretError(f"runtime.plugins.{plugin_name}.env.{var}: {problem}.")
        refs = env_secret_refs(env)
        if not refs or not isinstance(plugins, dict) or not isinstance(cfg, dict):
            return self.runtime_config
        assert isinstance(env, dict)
        resolved_env = {
            **env,
            **{var: secrets.resolve(ref, self.runtime_config) for var, ref in refs.items()},
        }
        return {
            **self.runtime_config,
            "plugins": {**plugins, plugin_name: {**cfg, "env": resolved_env}},
        }

    def _is_retryable_failure(
        self, *, status_code: int | None, failure: BaseException | None = None
    ) -> bool:
        """Whether a failed attempt is worth retrying.

        HTTP-family tools (``http``, ``web_fetch``, ``webhook``, ``linear``)
        classify by status the same way an adapter dispatch does (429/408/
        5xx retryable; any other 4xx is not). When the failure never got far
        enough to carry a status at all (a raised exception, a connection
        that never completed), ``failure`` is classified the same way an
        adapter's own dispatch failure is (:func:`classify_exception`) — a
        ``URLError``/``TimeoutError``/``ConnectionError`` (DNS failure,
        refused connection, a request that never got a reply) is retryable,
        matching ``RETRYABLE_CURL_EXIT_CODES``; anything else is not. Every
        other (process) tool — ``shell``, ``ffmpeg``, ``comfyui``, ... —
        retries on any failure: there is no status to classify, and a
        process failing once (a transient GPU watchdog kill, a flaky read)
        is exactly the case #273 exists for.
        """
        if self.defn.provider in _HTTP_FAMILY_PROVIDERS:
            if status_code is not None:
                return status_is_retryable(status_code)
            return classify_exception(failure).retryable
        return True

    def execute(self, *, store: Store, ctx: dict[str, Any]) -> None:
        from ..capability_gate import require_within_ceiling
        from ..plugins.capabilities import tool_capabilities
        from ..plugins.factory import build_plugin

        node = store.ensure_dict(self.defn.name)
        node.setdefault("value", None)
        meta = node.get("meta")
        if not isinstance(meta, dict):
            meta = {}
            node["meta"] = meta
        # Cleared here, once per pass, not per attempt -- a pass that ends
        # up making only one attempt must not keep a reused node's earlier
        # pass's meta.attempts around (#668).
        meta.pop("attempts", None)

        indent = "  " * self.depth

        if self.verbose and self.cb_start is not None:
            self.cb_start()

        if self.dry_run:
            t0 = time.monotonic()
            node["value"] = None
            meta.clear()  # Nothing in it is of this run.
            meta["completed_at"] = _now_iso()
            meta["dry_run"] = True
            mtag = _model_tag({"model": self.defn.model})
            if self.verbose:
                elapsed = time.monotonic() - t0
                _label = f"{self.defn.provider} · {mtag}" if mtag else self.defn.provider
                line = (
                    f"{indent}[ok]✓[/ok] [white]⚙[/white] {self.display_name}"
                    f" [dim]{escape(_label)} | {_elapsed_str(elapsed)}[/dim]"
                )
                if self.cb_done is not None:
                    self.cb_done(line)
                else:
                    _console.print(line)
            return

        # An optional label (#861), rendered against the same context
        # params/params_json render against, right before start fires.
        label, label_warning = render_effect_label(self.defn.label, ctx)
        if label_warning:
            logger.warning("Tool %r: %s", self.defn.name, label_warning)
        if label:
            meta["label"] = label
        else:
            # A reused node (#668's own unnamed-loop/--resume carryover)
            # must not keep an earlier pass's label once this one's own
            # render comes back empty.
            meta.pop("label", None)

        if "completed_at" in meta:
            # Or the state says of this step, when it begins, that the one before it in
            # this node has finished.
            meta["completed_at"] = None
        # Below the dry-run return, which writes its node without firing
        # complete — start mirrors that exactly so the pair stays balanced.
        store.fire_effect_start(self.defn.name, node)

        # Retry policy: per-tool config, or one attempt (#273) — same key
        # names and backoff curve as prompts (core.prompt.RetryPolicyDef).
        asks = is_ask(self.defn.provider)
        # A question is asked once: another attempt would take another answer.
        if self.defn.retries is not None and not asks:
            max_attempts = max(1, self.defn.retries.max_attempts)
            backoff_ms = self.defn.retries.backoff_ms
        else:
            max_attempts = 1
            backoff_ms = 1000

        # Checked once before the first attempt, not per-attempt: it doesn't
        # depend on anything a retry could change, and a blocked tool should
        # never even start its backoff schedule.
        require_allowed(self.defn, self.runtime_config)

        is_cel = self.defn.provider.strip().lower() == "cel"
        # The secrets this pass resolved (#598): resolved once, at dispatch,
        # and scrubbed out of everything the plugin returns or raises.
        dispatch_secrets = SecretValues()
        next_delay_ms = backoff_ms
        # An agent's `params.prompt: {file: {from: ...}, within: ...}` (#591),
        # read once on this pass's first attempt: a retry and the session's
        # repair turn use the same text.
        prompt_file_read: DispatchFileText | None = None
        # Summed across this pass's attempts (retried or not) the same way
        # a prompt effect's tokens_sent_total/tokens_received_total do —
        # usage an earlier, failed attempt spent still counts even when a
        # later attempt is the one that decides the outcome.
        total_tokens_sent: int | None = None
        total_tokens_received: int | None = None
        total_tokens_cached_in: int | None = None
        total_tokens_cache_write: int | None = None
        # Every attempt this pass makes, oldest first (#668) -- written to
        # meta.attempts only once more than one attempt has run, exactly
        # when meta.retries_used is also set.
        attempts: list[dict[str, Any]] = []
        for attempt_index in range(max_attempts):
            if attempt_index > 0:
                # Cancellation-aware, not a bare time.sleep — see core.use's
                # identical comment (#356).
                get_token().sleep_or_raise(next_delay_ms / 1000)
                if self.verbose:
                    retry_line = (
                        f"{indent}[yellow]↺[/yellow] [white]⚙[/white]"
                        f" {self.display_name} [dim]retry {attempt_index}/{max_attempts - 1}[/dim]"
                    )
                    if self.cb_done is not None:
                        self.cb_done(retry_line)
                    else:
                        _console.print(retry_line)

            t0 = time.monotonic()
            mtag = ""
            attempt_started_at = _now_iso()

            # Set once, on this pass's first attempt only — the start of a
            # retried tool's final attempt is not when it started (#421). A
            # reused node (an unnamed loop's next pass) still gets a fresh
            # value because attempt_index is 0 again at the top of that
            # pass's own loop.
            if attempt_index == 0:
                meta["created_at"] = attempt_started_at
            meta["completed_at"] = None
            meta["provider"] = self.defn.provider
            meta["error"] = None
            # Reset every pass/attempt rather than only on success — otherwise
            # a reused node (an unnamed loop's repeated pass, a --state
            # resume, or this effect's own earlier attempt) keeps a prior
            # pass's result sitting next to this pass's error (#260).
            meta["stdout"] = None
            meta["stderr"] = None
            meta["exit_code"] = None
            meta.pop("binary", None)
            meta.pop("status_code", None)
            meta.pop("raw", None)
            meta.pop("expect", None)
            meta.pop("question", None)
            meta.pop("retries_used", None)
            meta.pop("tokens_sent", None)
            meta.pop("tokens_received", None)
            meta.pop("tokens_sent_total", None)
            meta.pop("tokens_received_total", None)
            meta.pop("tokens_cached_in", None)
            meta.pop("tokens_cache_write", None)
            meta.pop("tokens_cached_in_total", None)
            meta.pop("tokens_cache_write_total", None)
            meta.pop("cost_usd", None)
            meta.pop("stdout_chars", None)
            meta.pop("stdout_sha256", None)
            meta.pop("template_files", None)
            meta.pop("warnings", None)
            meta.pop("params_rendered", None)
            meta.pop("dry_run", None)
            # An agent effect's live summary (#636): fresh per attempt,
            # removed again once this attempt ends (success or failure)
            # below, so it never lingers once nothing is running.
            meta.pop("live", None)
            meta["waiting_for"] = None
            # fire_effect_start already republished once, before created_at
            # and completed_at existed on this node -- each attempt's own
            # meta (set above) needs its own publish, or a tool's --live-state
            # node sits as {"value": null, "meta": {}} for its whole run (#634).
            # A run that goes on does this attempt again, and the state has the
            # step's start, or the end of the attempt before.
            store.publish_or_finalize(self.defn.name, node, passing=True)

            target = self.defn.provider  # fallback if build_plugin fails before we can compute it
            result: ToolResult | None = None
            failure: Exception | None = None
            # A raised failure that carries its own raw output, e.g.
            # `plugins/_subprocess.py::ParseFailure` on `parse: json`
            # (#576) -- read off the exception right when it's caught,
            # before a secret-scrub below can replace it with a plain
            # `RuntimeError` that carries no such attributes.
            parse_raw_output: tuple[str, str, int] | None = None
            # The exit code of a process that failed this attempt by exiting
            # non-zero (#963), read off the exception for the same reason.
            failed_exit_code: int | None = None
            # What a program had printed when it went over the step's output
            # limit (#1093).
            over_limit: OutputLimitExceeded | None = None
            retryable = False
            timeout_unresolved = False
            output_limit_invalid = False
            prompt_file_unread = False
            secret_unresolved = False
            dispatch_refused = False
            param_warnings: list[str] = []
            # Set only on the ok=False path below, from the plugin's own
            # response headers — an exception never reached a response, so
            # it never has one to read.
            retry_after: str | None = None
            try:
                if attempt_index == 0 and self.defn.prompt_file is not None:
                    try:
                        prompt_file_read = read_dispatch_file(
                            self.defn.prompt_file,
                            ctx,
                            field="params.prompt",
                            effect_label=f"Tool effect '{self.defn.name}'",
                        )
                    except ValueError:
                        prompt_file_unread = True
                        raise

                if asks:
                    # A profile may have switched the step to `ask`.
                    given = {key for key in REFUSED_STEP_KEYS if getattr(self.defn, key) is not None}
                    if self.defn.retries is not None and self.defn.retries.max_attempts <= 1:
                        given.discard("retries")
                    refused = refused_step_keys(given)
                    if refused:
                        raise ValueError("; ".join(problem.message for problem in refused))
                # Render top-level prompt/model, then merge with params (params take precedence)
                top_level: dict[str, Any] = {}
                declared = declared_prompts(self.runtime_config)
                known_names = known_effect_names(self.runtime_config)
                if self.defn.prompt is not None:
                    top_level["prompt"] = render_with_composition(
                        self.defn.prompt,
                        ctx,
                        declared=declared,
                        known_effect_names=known_names,
                        label="prompt",
                    )
                if self.defn.model is not None:
                    top_level["model"] = self.defn.model

                _reject_templated_security_params(self.defn.params)
                params = (
                    # Literal: `cof check` parsed and scope-checked the
                    # expression as written (#597).
                    dict(self.defn.params)
                    if is_cel
                    else _render_params(
                        self.defn.params,
                        ctx,
                        name=self.defn.name,
                        declared=declared,
                        known_names=known_names,
                    )
                )
                if self.defn.params_json is not None:
                    params_json_overlay = _render_params_json(
                        self.defn.params_json, ctx, declared=declared, known_names=known_names
                    )
                    _reject_params_json_security_overrides(params_json_overlay)
                    if self.defn.provider.strip().lower() in ("systemone", "http"):
                        from ..plugins.systemone import reject_overlay_within

                        reject_overlay_within(params_json_overlay)
                    if self.defn.provider.strip().lower() == "agent":
                        from ..plugins.agent import reject_overlay_prompt

                        reject_overlay_prompt(
                            params_json_overlay,
                            prompt_from_file=self.defn.prompt_file is not None,
                        )
                    params = _deep_merge_params(params, params_json_overlay)
                if self.defn.limited and self.defn.provider.strip().lower() == "http":
                    from ..plugins.http import reject_limited_save_to

                    reject_limited_save_to(params)
                if self.defn.limited and self.defn.provider.strip().lower() == "comfyui":
                    from ..plugins.comfyui import reject_limited_image_output

                    reject_limited_image_output(
                        params, of_library=LIBRARY_ROOT_KEY in self.runtime_config
                    )
                if self.defn.limited and self.defn.provider.strip().lower() == "s3":
                    from ..plugins.s3_tool import reject_limited_get_path

                    reject_limited_get_path(params)
                if self.defn.provider.strip().lower() == "sql":
                    from ..plugins.sql import reject_url_from_the_run

                    reject_url_from_the_run(self.defn.params, params)

                rendered = {**top_level, **params}

                # What the params turned out to ask for, on top of the tags
                # checked above: a file a template named, say (#275).
                require_within_ceiling(
                    f"tool '{self.defn.provider}'",
                    tool_capabilities(self.defn.provider, rendered, final=True),
                    self.runtime_config,
                )

                plugin_params = rendered
                if prompt_file_read is not None:
                    # State records the file, never its text.
                    rendered["prompt"] = {
                        "file": prompt_file_read.record["path"],
                        "within": prompt_file_read.within,
                    }
                    plugin_params = {**rendered, "prompt": prompt_file_read.text}
                secret_headers: dict[str, SecretRef] = {}
                if self.defn.provider.strip().lower() == "http":
                    secret_headers = self._secret_headers(rendered)
                meta["params_rendered"] = redact(rendered)
                if secret_headers:
                    # Recorded as the placeholder, whatever the header's name.
                    meta["params_rendered"]["headers"].update(
                        {header: ref.placeholder for header, ref in secret_headers.items()}
                    )
                    try:
                        plugin_params = {
                            **plugin_params,
                            "headers": {
                                **rendered["headers"],
                                **{
                                    header: dispatch_secrets.resolve(ref, self.runtime_config)
                                    for header, ref in secret_headers.items()
                                },
                            },
                        }
                    except SecretError:
                        secret_unresolved = True
                        raise
                if prompt_file_read is not None:
                    meta["template_files"] = [prompt_file_read.record]
                mtag = _model_tag(rendered)

                # The authoritative check (#772): right before this tool
                # effect dispatches, on every attempt, against its final
                # provider and params -- after Mustache rendering and the
                # params_json merge above, which the compile-time check on
                # the parsed child document (core.use.UseRuntime._check_generated_document)
                # never sees. A no-op when this document carries no limits.
                dispatch_violations = dispatch_errors(
                    provider=self.defn.provider,
                    params=plugin_params,
                    runtime_config=self.runtime_config,
                    effect_label=self.defn.name,
                )
                if dispatch_violations:
                    dispatch_refused = True
                    raise ValueError("; ".join(dispatch_violations))
                # What the run filled in, and what `params_json` brings, is known only
                # now (#1179, #1262).
                problems = param_problems(
                    self.defn.provider, plugin_params, is_open=lambda _: False
                )
                refused_params = [
                    p.sentence
                    for p in problems
                    if p.is_error and (p.is_strict or self.defn.params_json is not None)
                ]
                if refused_params:
                    dispatch_refused = True
                    raise ValueError(
                        f"Tool effect '{self.defn.name}': " + "; ".join(refused_params)
                    )
                if self.defn.params_json is not None:
                    # A check has said it of a name that the document itself has.
                    param_warnings = [
                        p.sentence
                        for p in problems
                        if p.code != "unknown-key" or p.key not in self.defn.params
                    ]

                try:
                    output_limit = resolve_output_limit(
                        plugin_params,
                        provider=self.defn.provider.strip().lower(),
                        runtime_config=self.runtime_config,
                        limited=self.defn.limited,
                    )
                except ValueError:
                    output_limit_invalid = True
                    raise
                plugin_params = {k: v for k, v in plugin_params.items() if k != MAX_OUTPUT_MB}

                # Per attempt, from the state this attempt sees (#564). A
                # reference that can't resolve is not retried: a retry reads
                # the same state.
                try:
                    limit = self._resolve_timeout_seconds(ctx)
                    timeout_seconds = int(limit)
                except ValueError:
                    timeout_unresolved = True
                    raise

                # Build plugin early so we can use its target string in the spinner
                # (require_tool/require_within_ceiling already checked once
                # above, before the first attempt)
                try:
                    plugin_runtime = self._runtime_with_env_secrets(dispatch_secrets)
                except SecretError:
                    secret_unresolved = True
                    raise
                plugin = build_plugin(
                    plugin_name=self.defn.provider,
                    runtime=plugin_runtime,
                    **(
                        {"limited": True, "confine_to": self.defn.confine_to}
                        if self.defn.limited
                        else {}
                    ),
                )
                target = _plugin_target(plugin, mtag)

                if self.cb_running is not None:
                    self.cb_running(target, 0)

                def _on_wait(label: str) -> None:
                    store.set(f"{self.defn.name}.meta.waiting_for", label, passing=True)
                    if self.verbose:
                        _console.print(
                            f"{indent}[info]…[/info] [white]⚙[/white] {self.display_name}"
                            f" [dim]waiting for '{label}'[/dim]"
                        )

                def _on_acquired() -> None:
                    store.set(f"{self.defn.name}.meta.waiting_for", None, passing=True)

                limiter = self.runtime_config.get(_CONCURRENCY_LIMITER_KEY)
                concurrency_cm: AbstractContextManager[None] = (
                    limiter.acquire(
                        group=self.defn.group, on_wait=_on_wait, on_acquired=_on_acquired
                    )
                    if limiter is not None and not asks
                    else nullcontext()
                )

                # Acquired fresh for this attempt and released by the `with`
                # below before the retry loop's backoff sleep (top of the
                # next iteration) or an expect: check runs — a retrying GPU
                # step must never sleep while holding its group, and a
                # model-mode expect: must not hold it either (#333 x #273).
                with concurrency_cm, get_token().interruptible():
                    # The last look before the plugin runs: the signal may
                    # have come while this attempt waited for its slot.
                    get_token().check()
                    # Show spinner while running (if verbose and no external cb_start — same pattern as PromptRuntime)
                    if self.verbose and self.cb_start is None:
                        from rich.live import Live

                        live_cm: Any = _live_region(
                            lambda _target=target: Live(
                                _ToolSpinner(
                                    name=self.display_name,
                                    target=_target,
                                    indent=indent,
                                    ancestors=self._ancestors,
                                ),
                                refresh_per_second=10,
                                transient=True,
                                console=_console,
                            )
                        )
                    else:
                        live_cm = nullcontext()

                    def _on_live(snapshot: dict[str, Any] | None) -> None:
                        # The agent tool's own meta.live never carries
                        # anything the secrets scrubber would need to touch
                        # (numbers, times, ids, the model name and tool
                        # names only); a subprocess tool's own (#741) tails
                        # can carry anything the process printed, so both
                        # go through the same scrub as any other tool
                        # result (#598). A subprocess tool also calls this
                        # with None right after its own run ends -- success,
                        # failure or cancellation alike -- to clear
                        # meta.live itself, since cancellation raises a
                        # BaseException that never reaches this method's
                        # own `meta.pop("live", None)` below.
                        if snapshot is None:
                            store.unset(f"{self.defn.name}.meta.live")
                            return
                        if dispatch_secrets:
                            snapshot = dispatch_secrets.scrub(snapshot)
                            if "stdout_tail" in snapshot:
                                # A multi-line secret only part of which
                                # ever reaches a tail at all (#741's own
                                # bound) has no full-value match for
                                # `scrub` above to catch -- this drops any
                                # tail line that still carries a whole line
                                # of one.
                                snapshot = {
                                    **snapshot,
                                    "stdout_tail": dispatch_secrets.scrub_live_tail(
                                        snapshot["stdout_tail"]
                                    ),
                                    "stderr_tail": dispatch_secrets.scrub_live_tail(
                                        snapshot["stderr_tail"]
                                    ),
                                }
                        store.set(f"{self.defn.name}.meta.live", snapshot, passing=True)

                    users_server = self.defn.provider.strip().lower() in _USERS_SERVERS or (
                        isinstance(plugin, WebSearchPlugin)
                        and plugin.goes_to_the_users_server(plugin_params)
                    ) or (
                        isinstance(plugin, SqlPlugin) and goes_to_a_server(plugin_params)
                    )
                    hidden = without_the_users_addresses(
                        self.runtime_config if users_server else None
                    )
                    with live_cm, hidden, output_limited_to(output_limit):
                        if isinstance(plugin, AskPlugin):
                            result, meta["question"] = plugin.answer(
                                params=plugin_params,
                                step=self.defn.name,
                                by_model=self.runtime_config.get(_IS_GENERATED_KEY) is True,
                                take=partial(_take_answer, store, meta, self.defn.name),
                                on_open=partial(_waits_for_a_person, store, meta),
                                where=step_label("tool", store, self.defn.name),
                            )
                        elif isinstance(plugin, CelPlugin):
                            result = plugin.evaluate(
                                params=plugin_params,
                                ctx=ctx,
                                where=step_label("tool", store, self.defn.name),
                            )
                        elif isinstance(plugin, HttpPlugin):
                            result = plugin.execute(
                                params=plugin_params,
                                timeout_seconds=timeout_seconds,
                                secret_headers=frozenset(
                                    header.lower() for header in secret_headers
                                ),
                                scrub_secrets=dispatch_secrets.scrub,
                            )
                        elif isinstance(plugin, AgentPlugin):
                            result = plugin.execute(
                                params=plugin_params,
                                timeout_seconds=timeout_seconds,
                                on_live=_on_live,
                                attempt=attempt_index + 1,
                                earlier_attempts=(
                                    (total_tokens_sent, total_tokens_received)
                                    if attempt_index > 0
                                    else None
                                ),
                            )
                        elif isinstance(
                            plugin, (GenericSubprocessTool, ShellPlugin, FfmpegPlugin)
                        ):
                            # A running subprocess tool publishes its latest
                            # output the same way the agent tool does
                            # (#741) -- but only when something is actually
                            # watching (`--live-state`, or an embedding
                            # caller's own state observer): with no
                            # `store.on_write`, skipping `on_live`
                            # altogether means `run_tracked` takes its
                            # plain `communicate()` path, no reader threads
                            # or tail tracking at all, so a run with
                            # nothing watching pays nothing for this.
                            result = plugin.execute(
                                params=plugin_params,
                                timeout_seconds=timeout_seconds,
                                on_live=_on_live if store.on_write is not None else None,
                                scrub_secrets=dispatch_secrets.scrub if dispatch_secrets else None,
                            )
                        else:
                            result = plugin.execute(
                                params=plugin_params, timeout_seconds=timeout_seconds
                            )
                if dispatch_secrets:
                    result = _scrub_result(result, dispatch_secrets)
                if users_server:
                    result = _without_its_address(self.defn, result, self.runtime_config)

            except BaseException as e:
                if asks and "id" in (meta.get("question") or {}):
                    # Nobody is asked any more, and there is no answer.
                    meta.pop("question", None)
                if not isinstance(e, Exception):
                    raise
                failure = e
                if isinstance(e, ParseFailure):
                    parse_raw_output = (e.stdout, e.stderr, e.exit_code)
                elif isinstance(e, ProcessExitError):
                    failed_exit_code = e.exit_code
                elif isinstance(e, OutputLimitExceeded):
                    over_limit = e
                retryable = (
                    not timeout_unresolved
                    and not output_limit_invalid
                    and over_limit is None
                    and not prompt_file_unread
                    and not secret_unresolved
                    and not dispatch_refused
                    and self._is_retryable_failure(status_code=None, failure=e)
                )
                if dispatch_secrets:
                    scrubbed = dispatch_secrets.scrub(str(e))
                    if scrubbed != str(e):
                        # A new error, so no traceback or cause carries the value.
                        failure = RuntimeError(scrubbed)

            # A program that was ended also gives a result, not a failure, where
            # any exit code will do: `allow_nonzero`, and `gpg`'s `verify`.
            ended_badly = failure is not None or (result is not None and bool(result.exit_code))
            exit_code = result.exit_code if result is not None else failed_exit_code
            if ended_badly and exit_code is not None:
                process_token().wait_for_shutdown(exit_code)
            if ended_badly and get_token().is_set() and not get_token().in_cleanup():
                # A real signal never reaches a tree-flow branch's own
                # worker thread directly (`core.cancellation`'s own module
                # docstring) -- cancelling it kills its tracked subprocess
                # instead, which surfaces here as an ordinary nonzero-exit
                # `Exception`, not the `BaseException` a real signal raises.
                # Raising before anything below is recorded (#796) leaves
                # this node exactly as a real signal landing on the main
                # thread already does -- `start` fired, no `completed_at`,
                # no `meta.error`, no `end` event -- the same as
                # electricity's own unpaired `start` for a leaf killed this
                # way inside a tree branch.
                raise RunCancelledBySignal() from failure

            if failure is not None:
                meta["error"] = str(failure)
                # A `parse: json` failure carries its own raw output (#576);
                # a non-zero exit without `allow_nonzero` carries its exit
                # code alone (#963).
                if parse_raw_output is not None:
                    meta["stdout"], meta["stderr"], meta["exit_code"] = parse_raw_output
                elif failed_exit_code is not None:
                    meta["exit_code"] = failed_exit_code
                elif over_limit is not None:
                    for stream in ("stdout", "stderr"):
                        meta[stream] = over_limit.recorded(stream, dispatch_secrets.scrub_cut)
                meta["completed_at"] = _now_iso()
                # This attempt is no longer running (#636).
                meta.pop("live", None)
                # An earlier attempt's usage was popped at the top of this
                # attempt's loop, and this attempt never reached a
                # ToolResult to write it back on its own — without this, it
                # would never reach meta at all (#391, #414).
                if total_tokens_sent is not None:
                    meta["tokens_sent_total"] = total_tokens_sent
                if total_tokens_received is not None:
                    meta["tokens_received_total"] = total_tokens_received
                if total_tokens_cached_in is not None:
                    meta["tokens_cached_in_total"] = total_tokens_cached_in
                if total_tokens_cache_write is not None:
                    meta["tokens_cache_write_total"] = total_tokens_cache_write
                is_last_attempt = attempt_index >= max_attempts - 1
                if self.verbose:
                    elapsed = time.monotonic() - t0
                    _tgt = f"{self.defn.provider} · {mtag}" if mtag else self.defn.provider
                    line = (
                        f"{indent}[err]✗[/err] [white]⚙[/white] {self.display_name}"
                        f" [dim]{escape(_tgt)} | {_elapsed_str(elapsed)}[/dim]"
                    )
                    if self.cb_error is not None:
                        self.cb_error(line)
                    else:
                        _console.print(line)
                attempts.append(
                    _attempt_entry(
                        meta,
                        created_at=attempt_started_at,
                        completed_at=meta["completed_at"],
                        value=None,
                        error=meta["error"],
                    )
                )
                if retryable and not is_last_attempt:
                    # The finished attempts, readable (and on --live-state)
                    # before the next one starts (#668).
                    _write_attempts(meta, attempts)
                    store.publish()
                    next_delay_ms = next_backoff_delay_ms(
                        RetryInfo(retryable=True), attempt_index=attempt_index, base_ms=backoff_ms
                    )
                    continue
                # Set on failure too (#421), same as success below — absent,
                # not 0, when the first attempt is also the last.
                if attempt_index > 0:
                    meta["retries_used"] = attempt_index
                    _write_attempts(meta, attempts)
                if self.defn.on_error in ("skip", "continue"):
                    node["value"] = None
                # Fires before the re-raise so the start/complete pair stays
                # balanced on the failure path too — the node carries meta.error.
                store.fire_effect_complete(self.defn.name, node)
                if self.defn.on_error == "fail":
                    raise failure
                return

            assert result is not None

            node["value"] = result.value
            if self._drop_parsed_stdout and result.stdout_parsed and result.stdout is not None:
                meta.update(dropped_stdout_fields(result.stdout))
            else:
                meta["stdout"] = result.stdout
            meta["stderr"] = result.stderr
            meta["exit_code"] = result.exit_code
            status_code: int | None = None
            if self.defn.provider in _HTTP_FAMILY_PROVIDERS and isinstance(
                result.raw.get("status"), int
            ):
                status_code = result.raw["status"]
                meta["status_code"] = status_code
            if "binary" in result.raw:
                meta["binary"] = result.raw["binary"]
            meta["raw"] = _capped_raw(result.raw)
            all_warnings = [*param_warnings, *result.warnings]
            for warning in all_warnings:
                logger.warning("tool %r: %s", self.defn.name, warning)
            if all_warnings:
                meta["warnings"] = all_warnings
            # Spent whether this attempt succeeds or not — an earlier, failed
            # attempt's usage still counts toward this pass's total (#414).
            if result.tokens_sent is not None:
                total_tokens_sent = (total_tokens_sent or 0) + result.tokens_sent
                meta["tokens_sent_total"] = total_tokens_sent
            if result.tokens_received is not None:
                total_tokens_received = (total_tokens_received or 0) + result.tokens_received
                meta["tokens_received_total"] = total_tokens_received
            if result.tokens_cached_in is not None:
                total_tokens_cached_in = (total_tokens_cached_in or 0) + result.tokens_cached_in
                meta["tokens_cached_in_total"] = total_tokens_cached_in
            if result.tokens_cache_write is not None:
                total_tokens_cache_write = (
                    total_tokens_cache_write or 0
                ) + result.tokens_cache_write
                meta["tokens_cache_write_total"] = total_tokens_cache_write

            if not result.ok:
                failure = RuntimeError(
                    result.stderr or f"{self.defn.provider} tool reported failure (ok=False)"
                )
                retryable = self._is_retryable_failure(status_code=status_code)
                if self.defn.provider in _HTTP_FAMILY_PROVIDERS:
                    headers = result.raw.get("headers")
                    if isinstance(headers, dict):
                        retry_after = headers.get("retry-after") or headers.get("Retry-After")
            else:
                # Success — the expect check, if any, decides whether this
                # attempt actually counts as one (#273). A failed expect is
                # always worth retrying: unlike an HTTP status, it carries
                # no classification of its own, and the motivating case
                # (a flaky image-generation result) is exactly "try again".
                # The call itself can also raise (no adapter/model available
                # for mode: model, a bad template) — caught here, not left to
                # escape past retries/on_error with the start/complete pair
                # left unbalanced (issue #273).
                if self.defn.expect is not None:
                    try:
                        with (
                            model_call(store, self.defn.name),
                            without_the_users_addresses(self.runtime_config),
                        ):
                            outcome = evaluate_expect(
                                self.defn.expect,
                                value=node["value"],
                                meta=meta,
                                ctx=ctx,
                                adapter=self.adapter,
                                model=self.model
                    and model_argument(self.adapter, self.model, self.runtime_config),
                                timeout_seconds=limit,
                                effect_label=f"tool '{self.defn.name}'",
                                where=step_label("expect of tool", store, self.defn.name),
                            )
                    except Exception as expect_exc:
                        failure = expect_exc
                        retryable = True
                    else:
                        meta["expect"] = outcome.meta
                        if not outcome.passed:
                            failure = RuntimeError(
                                f"expect failed: {expect_failure_summary(self.defn.expect)}"
                            )
                            retryable = True

            meta["completed_at"] = _now_iso()
            # This attempt is no longer running, whether it just succeeded
            # or failed below (#636).
            meta.pop("live", None)

            if failure is not None:
                meta["error"] = str(failure)
                is_last_attempt = attempt_index >= max_attempts - 1
                if self.verbose:
                    elapsed = time.monotonic() - t0
                    line = (
                        f"{indent}[err]✗[/err] [white]⚙[/white] {self.display_name}"
                        f" [dim]{escape(target)} | {_elapsed_str(elapsed)}[/dim]"
                    )
                    if self.cb_error is not None:
                        self.cb_error(line)
                    else:
                        _console.print(line)
                attempts.append(
                    _attempt_entry(
                        meta,
                        created_at=attempt_started_at,
                        completed_at=meta["completed_at"],
                        value=node["value"],
                        error=meta["error"],
                    )
                )
                if retryable and not is_last_attempt:
                    # The finished attempts, readable (and on --live-state)
                    # before the next one starts (#668).
                    _write_attempts(meta, attempts)
                    store.publish()
                    next_delay_ms = next_backoff_delay_ms(
                        RetryInfo(retryable=True, retry_after=retry_after),
                        attempt_index=attempt_index,
                        base_ms=backoff_ms,
                    )
                    continue
                # Set on failure too (#421), same as success below — absent,
                # not 0, when the first attempt is also the last.
                if attempt_index > 0:
                    meta["retries_used"] = attempt_index
                    _write_attempts(meta, attempts)
                if self.defn.on_error in ("skip", "continue"):
                    node["value"] = None
                store.fire_effect_complete(self.defn.name, node)
                if self.defn.on_error == "fail":
                    raise failure
                return

            if attempt_index > 0:
                meta["retries_used"] = attempt_index
            if result.tokens_sent is not None:
                meta["tokens_sent"] = result.tokens_sent
            if result.tokens_received is not None:
                meta["tokens_received"] = result.tokens_received
            if result.tokens_cached_in is not None:
                meta["tokens_cached_in"] = result.tokens_cached_in
            if result.tokens_cache_write is not None:
                meta["tokens_cache_write"] = result.tokens_cache_write
            if result.cost_usd is not None:
                meta["cost_usd"] = result.cost_usd

            attempts.append(
                _attempt_entry(
                    meta,
                    created_at=attempt_started_at,
                    completed_at=meta["completed_at"],
                    value=node["value"],
                    error=None,
                )
            )
            if attempt_index > 0:
                _write_attempts(meta, attempts)

            if self.verbose:
                elapsed = time.monotonic() - t0
                suffix = _elapsed_str(elapsed)
                out = _format_output(result.value)
                if out:
                    suffix += f" → {escape(out)}"
                line = (
                    f"{indent}[ok]✓[/ok] [white]⚙[/white] {self.display_name}"
                    f" [dim]{escape(target)} | {suffix}[/dim]"
                )
                if self.cb_done is not None:
                    self.cb_done(line)
                else:
                    _console.print(line)

            store.fire_effect_complete(self.defn.name, node)
            return
