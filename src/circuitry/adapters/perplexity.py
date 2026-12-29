"""Adapter for Perplexity (perplexity.ai), through its Agent API: a model that
searches the web and says where an answer comes from.

``POST {base_url}/v1/agent`` takes an ``input`` of role-tagged items and answers
with an ``output`` of typed ones: ``message`` for the text, ``search_results``
for the sources, one per search. Reference:
https://docs.perplexity.ai/api-reference/agent-post

Authentication: ``PERPLEXITY_API_KEY`` (https://console.perplexity.ai).
"""

from __future__ import annotations

import json
import os
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import Any, ClassVar, NamedTuple

from ..curl_support import (
    curl_error_code,
    curl_failure_message,
    run_curl,
    run_curl_streaming,
)
from ..default_models import (
    DEFAULT_MODELS,
    built_in_default,
    unknown_default_model_hint,
)
from ..line_split import skipped_stream_lines_warning, split_json_lines
from ..preflight import CheckResult
from ..reply_limit import ReplyLimit, reply_limit
from ._openai_compat import OpenAICompatibleConfig, chat_messages, check_dependencies
from ._retry import AdapterCallError, RetryInfo, classify_curl_exit, status_is_retryable
from ._temperature import without_refused_temperature
from .base import (
    GenerateOptions,
    GenerateProgress,
    GenerateResult,
    ignored_options_warning,
)

#: What the Agent API has in place of each model of the older Sonar API, whose
#: names it refuses. An effort level brings its own model, instructions and
#: web search. The table is Perplexity's own:
#: https://docs.perplexity.ai/docs/agent-api/migrate-from-sonar/how-to
SONAR_MODELS: dict[str, dict[str, str]] = {
    "sonar": {"model": "perplexity/sonar"},
    "sonar-pro": {"effort": "fast"},
    "sonar-reasoning-pro": {"effort": "low"},
    "sonar-deep-research": {"effort": "high"},
}

#: Search settings that the Sonar API took at the top of a request and the
#: Agent API takes in the ``filters`` of its ``web_search`` tool.
_SEARCH_FILTERS = (
    "search_domain_filter",
    "search_recency_filter",
    "search_after_date_filter",
    "search_before_date_filter",
    "last_updated_after_filter",
    "last_updated_before_filter",
)

#: The HTTP status that an error inside a reply stands for, by its ``code`` or
#: ``type``. Any other error is not retried.
_ERROR_STATUS: dict[str, int] = {
    "invalid_request": 400,
    "request_rate_limit_exceeded": 429,
    "token_rate_limit_exceeded": 429,
    "overloaded": 429,
}

#: What a source keeps of a search result. The snippet stays out: it can be a
#: whole page.
_CITATION_TEXTS = ("title", "url", "date", "last_updated")


def _input_item(turn: Mapping[str, Any]) -> dict[str, Any]:
    """One turn of :func:`chat_messages`, as the Agent API takes it."""
    content = turn["content"]
    if isinstance(content, list):
        content = [
            {"type": "input_text", "text": part["text"]}
            if part["type"] == "text"
            else {"type": "input_image", "image_url": part["image_url"]["url"]}
            for part in content
        ]
    return {"type": "message", "role": turn["role"], "content": content}


def _request_body(
    *, model: str, prompt: str, options: GenerateOptions, stream: bool
) -> dict[str, Any]:
    """The request for ``prompt`` and ``options``; ``params`` go last, as written.

    A model searches only with the ``web_search`` tool, so it is added unless
    ``params`` brings ``tools`` of its own. An effort level has the tool, and
    needs it named only to set its options. What the Sonar API called something
    else moves to the Agent API's name for it; the Agent API refuses a field
    that it doesn't know.
    """
    body: dict[str, Any] = dict(SONAR_MODELS.get(model, {"model": model}))
    body["input"] = [_input_item(turn) for turn in chat_messages(prompt, options)]
    params = dict(options.params)
    if "tools" not in params:
        tool: dict[str, Any] = {"type": "web_search"}
        filters = {name: params.pop(name) for name in _SEARCH_FILTERS if name in params}
        if filters:
            tool["filters"] = filters
        if "num_search_results" in params:
            tool["max_results"] = params.pop("num_search_results")
        search_options = params.get("web_search_options")
        if isinstance(search_options, Mapping) and "user_location" in search_options:
            others = dict(search_options)
            tool["user_location"] = others.pop("user_location")
            if others:
                params["web_search_options"] = others
            else:
                del params["web_search_options"]
        if "model" in body or len(tool) > 1:
            body["tools"] = [tool]
    if options.temperature is not None:
        body["temperature"] = options.temperature
    if options.max_tokens is not None:
        body["max_output_tokens"] = options.max_tokens
    if "reasoning_effort" in params:
        body["reasoning"] = {"effort": params.pop("reasoning_effort")}
    body.update(params)
    if stream:
        body["stream"] = True
    return body


def _dicts(value: Any) -> list[dict[str, Any]]:
    return [item for item in value if isinstance(item, dict)] if isinstance(value, list) else []


def _int(value: Any) -> int | None:
    return value if isinstance(value, int) and not isinstance(value, bool) else None


def _of_type(items: list[dict[str, Any]], kind: str) -> list[dict[str, Any]]:
    return [item for item in items if item.get("type") == kind]


def _citations(output: list[dict[str, Any]]) -> tuple[dict[str, Any], ...]:
    """The sources of every search, by their ``id``: ``[2]`` or ``[web:2]`` in
    the text means the one with the id 2."""
    found: list[dict[str, Any]] = []
    for item in _of_type(output, "search_results"):
        for result in _dicts(item.get("results")):
            if not (isinstance(result.get("url"), str) and result["url"]):
                continue
            number = _int(result.get("id"))
            citation: dict[str, Any] = {} if number is None else {"id": number}
            for key in _CITATION_TEXTS:
                value = result.get(key)
                if isinstance(value, str) and value:
                    citation[key] = value
            found.append(citation)
    return tuple(sorted(found, key=lambda c: c.get("id", float("inf"))))


def _result(raw: dict[str, Any], warnings: tuple[str, ...]) -> GenerateResult:
    """What a finished reply says, streamed or not."""
    output = _dicts(raw.get("output"))
    text = "".join(
        part["text"]
        for message in _of_type(output, "message")
        for part in _of_type(_dicts(message.get("content")), "output_text")
        if isinstance(part.get("text"), str)
    )
    finish_reason = raw["status"]
    incomplete = raw.get("incomplete_details")
    if finish_reason == "incomplete" and isinstance(incomplete, dict):
        reason = incomplete.get("reason")
        finish_reason = reason if isinstance(reason, str) and reason else finish_reason

    usage = raw.get("usage")
    usage = usage if isinstance(usage, dict) else {}
    details = usage.get("input_tokens_details")
    details = details if isinstance(details, dict) else {}
    cached_in = _int(details.get("cache_read_input_tokens"))
    cost = usage.get("cost")
    cost = cost if isinstance(cost, dict) and cost.get("currency") == "USD" else {}
    total_cost = cost.get("total_cost")
    return GenerateResult(
        text=text.strip(),
        raw=raw,
        # Counts the cache's tokens too, unlike Anthropic's `input_tokens`.
        tokens_sent=_int(usage.get("input_tokens")),
        tokens_received=_int(usage.get("output_tokens")),
        tokens_cached_in=_int(details.get("cached_tokens")) if cached_in is None else cached_in,
        tokens_cache_write=_int(details.get("cache_creation_input_tokens")),
        finish_reason=finish_reason,
        warnings=warnings,
        cost_usd=float(total_cost)
        if isinstance(total_cost, (int, float)) and not isinstance(total_cost, bool)
        else None,
        citations=_citations(output),
    )


def _error_of(raw: Mapping[str, Any]) -> Any:
    """The error of a reply that holds no answer, ``None`` for one that does."""
    if raw.get("error") is not None:
        return raw["error"]
    if raw.get("status") in ("completed", "incomplete"):
        return None
    return {"message": f"the reply holds no answer (status: {raw.get('status')!r})"}


def _error_retry_info(error: Any) -> RetryInfo:
    """An error inside a reply, classified like the HTTP status it stands for."""
    status = None
    if isinstance(error, dict):
        status = _int(error.get("code"))
        for key in ("code", "type"):
            name = error.get(key)
            if status is None and isinstance(name, str):
                status = _ERROR_STATUS.get(name)
    return RetryInfo(retryable=status is not None and status_is_retryable(status), status=status)


def _stream_event(line: str) -> dict[str, Any] | str | None:
    """The event of one line of the stream: ``None`` for a line without one,
    the line's own data when it is no JSON object."""
    line = line.strip()
    data = line[len("data:") :].strip() if line.startswith("data:") else ""
    if not data or data == "[DONE]":
        return None
    try:
        event = json.loads(data)
    except json.JSONDecodeError:
        return data
    return event if isinstance(event, dict) else data


class _StreamProgress:
    """Hands each text delta to *on_progress* as it arrives. The result comes
    from the complete stream afterwards (:func:`parse_agent_stream`).
    ``saw_event`` stays ``False`` when the server answered with one JSON body."""

    def __init__(self, on_progress: Callable[[GenerateProgress], None] | None) -> None:
        self._on_progress = on_progress
        self.saw_event = False

    def on_line(self, line: str) -> None:
        event = _stream_event(line)
        if event is None:
            return
        self.saw_event = True
        if self._on_progress is None or not isinstance(event, dict):
            return
        delta = event.get("delta")
        if (
            event.get("type") == "response.output_text.delta"
            and isinstance(delta, str)
            and delta
        ):
            self._on_progress(
                GenerateProgress(
                    delta_chars=len(delta), delta_count=1, delta_text=delta, kind="text"
                )
            )


class AgentStream(NamedTuple):
    """A complete stream of the Agent API, read."""

    #: The reply as the last event holds it; ``None`` when the stream broke off
    #: or failed.
    response: dict[str, Any] | None
    #: The error of a stream that ended with one.
    error: Any
    #: How many events could not be read, and the first of them.
    skipped: int
    first_skipped: str


def parse_agent_stream(stdout: str) -> AgentStream:
    """*stdout* read in full, into the reply that the same call without
    streaming gives.

    The reference calls the last event's ``response`` "full or partial", so the
    text and the sources come from their own events when it lacks them.
    """
    deltas: list[str] = []
    searches: list[dict[str, Any]] = []
    response: dict[str, Any] | None = None
    error: Any = None
    skipped = 0
    first_skipped = ""
    for line in split_json_lines(stdout):
        event = _stream_event(line)
        if event is None:
            continue
        if isinstance(event, str):
            skipped += 1
            first_skipped = first_skipped or event
            continue
        kind = event.get("type")
        if kind in ("response.failed", "response.cancelled") or event.get("error") is not None:
            error = error or event.get("error") or {}
        elif kind == "response.output_text.delta":
            if isinstance(event.get("delta"), str):
                deltas.append(event["delta"])
        elif kind == "response.reasoning.search_results":
            searches.append({"type": "search_results", "results": event.get("results")})
        elif kind in ("response.completed", "response.incomplete"):
            last = event.get("response")
            response = {
                "status": kind.removeprefix("response."),
                **(last if isinstance(last, dict) else {}),
            }
    if response is not None:
        output = _dicts(response.get("output"))
        if not _of_type(output, "search_results"):
            output = [*searches, *output]
        if not _of_type(output, "message"):
            part = {"type": "output_text", "text": "".join(deltas)}
            output = [*output, {"type": "message", "content": [part]}]
        response["output"] = output
    return AgentStream(response, error, skipped, first_skipped)


@dataclass(frozen=True)
class PerplexityAdapter:
    """
    Perplexity Agent API adapter (curl-based).

    Config options (in config.json under runtime.adapters.perplexity):
      - base_url: what ``/v1/agent`` is added to (defaults to
        https://api.perplexity.ai)
      - default_model: Default model if not specified (defaults to its entry in
        circuitry.default_models)
      - api_key_env: Name of the environment variable to read the key from
        (defaults to PERPLEXITY_API_KEY)
    """

    accepts_images: ClassVar[bool] = True
    #: The stream's text events carry the answer alone; reasoning and searches
    #: have events of their own.
    distinguishes_thinking: ClassVar[bool] = True
    name: str = "perplexity"
    base_url: str = "https://api.perplexity.ai"
    default_model: str = DEFAULT_MODELS["perplexity"]
    api_key_env: str = "PERPLEXITY_API_KEY"
    streams: bool = True

    def reply_limit(self, timeout_seconds: int | None) -> ReplyLimit:
        """See :func:`~circuitry.adapters.base.adapter_reply_limit`."""
        return reply_limit(self.name, timeout_seconds, streamed=self.streams)

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int | None = None,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        asked_for = model
        model = model or self.default_model
        options, option_warnings = without_refused_temperature(
            self.name, model, options or GenerateOptions()
        )
        option_warnings += ignored_options_warning(
            self.name,
            options,
            used=frozenset({"temperature", "max_tokens", "params", "messages", "images"}),
        )
        api_key = os.environ.get(self.api_key_env, "") if self.api_key_env else ""
        if self.api_key_env and not api_key:
            raise RuntimeError(
                f"API key not found for {self.api_key_env}. "
                f"Export {self.api_key_env}=... in the environment."
            )

        url = f"{self.base_url.rstrip('/')}/v1/agent"
        headers = {"Content-Type": "application/json"}
        if api_key:
            headers["Authorization"] = f"Bearer {api_key}"
        data = json.dumps(
            _request_body(model=model, prompt=prompt, options=options, stream=self.streams)
        )

        def failure(
            returncode: int, stdout: str, stderr: str, retry_info: RetryInfo
        ) -> AdapterCallError:
            hint = unknown_default_model_hint(
                self.name,
                asked_for=asked_for,
                built_in=built_in_default(self),
                status=retry_info.status,
                body=stdout,
            )
            return AdapterCallError(
                curl_failure_message(
                    source="perplexity",
                    model=model,
                    url=url,
                    returncode=returncode,
                    stdout=stdout,
                    stderr=stderr,
                    hint=hint,
                    secrets=[api_key],
                ),
                retry_info=retry_info,
                error_code=curl_error_code(stdout, [api_key]),
            )

        progress = _StreamProgress(options.on_progress)
        limit = self.reply_limit(timeout_seconds)
        try:
            if self.streams:
                proc = run_curl_streaming(
                    url=url,
                    headers=headers,
                    data=data,
                    limit=limit,
                    on_line=progress.on_line,
                )
            else:
                proc = run_curl(
                    url=url, headers=headers, data=data, timeout_seconds=limit
                )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

        if proc.returncode != 0:
            # A stream that broke off leaves a part of the answer in stdout;
            # only a complete HTTP error (22) has a body worth reporting.
            stdout = proc.stdout if proc.returncode == 22 or not self.streams else ""
            raise failure(
                proc.returncode,
                stdout,
                proc.stderr,
                classify_curl_exit(proc.returncode, proc.stderr),
            )

        raw: Any
        error: Any = None
        if progress.saw_event:
            raw, error, skipped, first_skipped = parse_agent_stream(proc.stdout)
            if skipped:
                option_warnings += (
                    skipped_stream_lines_warning(self.name, skipped, first_skipped, [api_key]),
                )
            if raw is None and error is None:
                raise failure(
                    18,
                    "",
                    "curl: (18) transfer closed with outstanding read data remaining",
                    classify_curl_exit(18, ""),
                )
        else:
            try:
                raw = json.loads(proc.stdout)
            except json.JSONDecodeError:
                raw = None
            if not isinstance(raw, dict):
                raise RuntimeError(f"Perplexity returned no JSON object: {proc.stdout[:200]}")

        if error is None:
            error = _error_of(raw)
        if error is not None:
            raise failure(22, json.dumps({"error": error}), "", _error_retry_info(error))
        return _result(raw, option_warnings)

    def check(self) -> CheckResult:
        return check_dependencies(
            OpenAICompatibleConfig(
                base_url=self.base_url,
                api_key_env=self.api_key_env,
                default_model=self.default_model,
            )
        )
