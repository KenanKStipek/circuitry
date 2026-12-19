from __future__ import annotations

import json
import shutil
import urllib.request
from dataclasses import dataclass
from typing import Any, ClassVar

from .. import http_conventions
from ..curl_support import (
    curl_error_code,
    curl_failure_message,
    parse_error_body,
    probe_head,
    redact_host_url,
    run_curl,
    run_curl_streaming,
)
from ..line_split import skipped_stream_lines_warning, split_json_lines
from ..preflight import CheckResult
from ._retry import AdapterCallError, RetryInfo, classify_curl_exit
from .base import (
    DETERMINISTIC_SEED,
    GenerateOptions,
    GenerateProgress,
    GenerateResult,
    ImageInput,
    last_user_index,
)

#: ``params`` keys that are request fields in Ollama's API; every other key
#: is a model option and goes under ``options``.
_REQUEST_FIELDS = frozenset({"format", "keep_alive", "think"})


def _image_base64(image: ImageInput) -> str:
    if image.data is None:
        raise RuntimeError(
            f"ollama cannot fetch an image URL ({image.url}); "
            "download it and give the asset a local path."
        )
    return image.base64_data()


def _request(
    *, model: str, prompt: str, options: GenerateOptions, stream: bool
) -> tuple[str, dict[str, Any]]:
    """``(endpoint, body)``: ``/api/chat`` for role-tagged turns, else ``/api/generate``."""
    payload: dict[str, Any] = {"model": model, "stream": stream}
    images = [_image_base64(image) for image in options.images]
    if options.messages:
        endpoint = "/api/chat"
        messages: list[dict[str, Any]] = [
            {"role": m.role, "content": m.content} for m in options.messages
        ]
        if images:
            index = last_user_index(messages)
            if index is None:
                messages.append({"role": "user", "content": ""})
                index = len(messages) - 1
            messages[index]["images"] = images
        payload["messages"] = messages
    else:
        endpoint = "/api/generate"
        payload["prompt"] = prompt
        if images:
            payload["images"] = images

    model_options: dict[str, Any] = {}
    if options.temperature is not None:
        model_options["temperature"] = options.temperature
    if options.max_tokens is not None:
        model_options["num_predict"] = options.max_tokens
    if options.stop:
        model_options["stop"] = list(options.stop)
    for key, value in options.params.items():
        if key in _REQUEST_FIELDS:
            payload[key] = value
        else:
            model_options[key] = value
    if options.deterministic:
        model_options.setdefault("seed", DETERMINISTIC_SEED)
    if model_options:
        payload["options"] = model_options
    return endpoint, payload


def _result_from_final(raw: dict[str, Any], text: str, warning: str = "") -> GenerateResult:
    """``GenerateResult`` from Ollama's own reply shape, given the finished
    text and the final JSON object (the whole non-streamed body, or the
    last ``done: true`` line of a streamed one) — the one place both the
    streamed and non-streamed paths build their result, so they can't drift.
    *warning* (#880) is :func:`~circuitry.line_split.skipped_stream_lines_warning`
    for the streamed path, or ``""`` on the non-streamed one, which never
    skips a line.
    """
    tokens_sent = raw.get("prompt_eval_count")
    tokens_received = raw.get("eval_count")
    done_reason = raw.get("done_reason")
    return GenerateResult(
        text=(text or "").strip(),
        raw=raw,
        warnings=(warning,) if warning else (),
        tokens_sent=int(tokens_sent) if isinstance(tokens_sent, int) else None,
        tokens_received=int(tokens_received)
        if isinstance(tokens_received, int)
        else None,
        finish_reason=done_reason if isinstance(done_reason, str) else None,
    )


def _delta_text(event: dict[str, Any]) -> str:
    message = event.get("message")
    if isinstance(message, dict):
        content = message.get("content")
        return content if isinstance(content, str) else ""
    response = event.get("response")
    return response if isinstance(response, str) else ""


def _thinking_delta_text(event: dict[str, Any]) -> str:
    """One stream chunk's thinking text, if any -- ``message.thinking`` on
    the chat endpoint, ``thinking`` on the generate endpoint (#868). Only
    a non-empty string counts; a missing key, ``null`` or any other type
    gives none.
    """
    message = event.get("message")
    if isinstance(message, dict):
        thinking = message.get("thinking")
        return thinking if isinstance(thinking, str) else ""
    thinking = event.get("thinking")
    return thinking if isinstance(thinking, str) else ""


def _parse_ndjson_stream(
    stdout: str,
) -> tuple[dict[str, Any], str, bool, Any, int, str]:
    """``(final_raw, text, saw_done, error, skipped, first_skipped)`` from
    a completed NDJSON streaming body, parsed in full — the authoritative
    result for a streamed call, built the same way the non-streamed path
    builds its one JSON object's. ``final_raw`` is the last line that isn't
    an ``error`` payload; ``saw_done`` is whether any line carried
    ``done: true``; ``error`` is the first ``{"error": ...}`` line's own
    value, if any (Ollama can send one mid-stream, over an HTTP 200
    response, once generation has already started — curl's own
    ``--fail-with-body`` never catches this, since the status line was
    already 200). ``skipped`` counts a line that is neither blank (skipped
    by design) nor valid JSON carrying a dict (#880); ``first_skipped`` is
    the first such line, or ``""`` when ``skipped`` is 0.
    """
    final_raw: dict[str, Any] = {}
    text_parts: list[str] = []
    saw_done = False
    error: Any = None
    skipped = 0
    first_skipped = ""
    for raw_line in split_json_lines(stdout):
        line = raw_line.strip()
        if not line:
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            skipped += 1
            first_skipped = first_skipped or line
            continue
        if not isinstance(event, dict):
            skipped += 1
            first_skipped = first_skipped or line
            continue
        line_error = event.get("error")
        if line_error is not None and error is None:
            error = line_error
            continue
        final_raw = event
        if event.get("done") is True:
            saw_done = True
        delta = _delta_text(event)
        if delta:
            text_parts.append(delta)
    return final_raw, "".join(text_parts), saw_done, error, skipped, first_skipped


@dataclass(frozen=True)
class OllamaAdapter:
    accepts_images: ClassVar[bool] = True
    #: A stream chunk's own "thinking" (generate endpoint) or
    #: "message.thinking" (chat endpoint) tells a thinking delta from a
    #: text one -- #868.
    distinguishes_thinking: ClassVar[bool] = True
    name: str = "ollama"
    base_url: str = "http://localhost:11434"
    #: Whether this instance sends ``stream: true``; the instance-level
    #: override for ``runtime.adapters.<name>.stream: false``.
    streams: bool = True

    def _raise_curl_failure(
        self,
        *,
        proc: Any,
        url: str,
        timeout_seconds: int,
        model: str | None,
        streaming: bool = False,
    ) -> None:
        # curl exit 7 = couldn't connect (daemon down / wrong base_url);
        # 28 = --max-time elapsed (daemon reached, still generating);
        # 22 (--fail-with-body) = HTTP 4xx/5xx, body already parsed into
        # the message below. These are different problems — surface a
        # hint that names the actual next step instead of forcing the
        # user to decode curl, and don't tell someone whose server
        # answered that it isn't reachable.
        hint = ""
        if proc.returncode == 7:
            hint = (
                f"Ollama at {redact_host_url(self.base_url)} is not reachable. "
                "Start it (`ollama serve`), or set "
                f"`runtime.adapters.{self.name}.base_url` in your config. "
                "Run `cof doctor` to verify connectivity."
            )
        elif proc.returncode == 28:
            hint = (
                f"The model didn't finish within {int(timeout_seconds)}s. "
                f"Raise `runtime.adapters.{self.name}.timeout_seconds` in "
                "your config (a prompt's `timeout_ms` can only shorten "
                "it), or use a smaller/faster model."
            )
        elif proc.returncode == 22:
            body_message = parse_error_body(proc.stdout) or ""
            if model and "not found" in body_message.lower():
                hint = f"Try `ollama pull {model}` first."
        # On the streaming path, a non-22 failure (timeout, disconnect, ...)
        # leaves whatever the model had already answered in `proc.stdout`
        # (curl's `--no-buffer` flushes it there as it arrives) -- only a
        # complete HTTP response (22) has a body worth reporting; anything
        # else must fail with the same text a non-streamed call's own empty
        # stdout would give, never the model's own partial reply.
        stdout_for_message = proc.stdout if (proc.returncode == 22 or not streaming) else ""
        raise AdapterCallError(
            curl_failure_message(
                source="ollama",
                model=model,
                url=url,
                returncode=proc.returncode,
                stdout=stdout_for_message,
                stderr=proc.stderr,
                hint=hint,
            ),
            retry_info=classify_curl_exit(proc.returncode, proc.stderr),
            error_code=curl_error_code(stdout_for_message),
        )

    def _curl_json(
        self,
        *,
        url: str,
        method: str = "GET",
        payload: dict[str, Any] | None = None,
        timeout_seconds: int = 120,
        model: str | None = None,
    ) -> dict[str, Any]:
        headers: dict[str, str] = {}
        body: str | None = None
        if method.upper() == "POST":
            body = json.dumps(payload or {})
            headers["Content-Type"] = "application/json"

        try:
            proc = run_curl(
                url=url, headers=headers, data=body, timeout_seconds=timeout_seconds
            )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

        if proc.returncode != 0:
            self._raise_curl_failure(
                proc=proc, url=url, timeout_seconds=timeout_seconds, model=model
            )

        try:
            return json.loads(proc.stdout)
        except json.JSONDecodeError as e:
            raise RuntimeError(
                f"curl returned non-JSON response: {proc.stdout[:200]}"
            ) from e

    def _curl_json_streaming(
        self,
        *,
        url: str,
        payload: dict[str, Any],
        timeout_seconds: int,
        model: str | None,
        on_progress: Any,
    ) -> tuple[dict[str, Any], str, str]:
        """Issue a streaming ``POST`` and return ``(final_raw, text,
        warning)``, parsed from the *complete* ``proc.stdout`` once the
        call finishes (:func:`_parse_ndjson_stream`) — never from
        ``on_line``'s own incremental reading, whose only job is to drive
        *on_progress* as each line arrives. This is exactly how the
        non-streamed path parses its one JSON object, so the two can't
        drift, and a partial read that ``on_line`` happened to see (e.g. a
        line cut off by a disconnect, never valid JSON on its own) can
        never leak into the result. ``warning`` (#880) is
        :func:`~circuitry.line_split.skipped_stream_lines_warning` for any
        line :func:`_parse_ndjson_stream` had to skip, or ``""`` --
        including on the plain-JSON-body fallback below, where nothing was
        actually lost.
        """

        def on_line(line: str) -> None:
            if on_progress is None:
                return
            line = line.strip()
            if not line:
                return
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                return
            if not isinstance(event, dict) or event.get("error") is not None:
                return
            thinking = _thinking_delta_text(event)
            if thinking:
                on_progress(
                    GenerateProgress(
                        delta_chars=len(thinking),
                        delta_count=1,
                        delta_text=thinking,
                        kind="thinking",
                    )
                )
            delta = _delta_text(event)
            if delta:
                on_progress(
                    GenerateProgress(
                        delta_chars=len(delta), delta_count=1, delta_text=delta, kind="text"
                    )
                )

        body = json.dumps(payload)
        try:
            proc = run_curl_streaming(
                url=url,
                headers={"Content-Type": "application/json"},
                data=body,
                timeout_seconds=timeout_seconds,
                on_line=on_line,
            )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

        if proc.returncode != 0:
            self._raise_curl_failure(
                proc=proc, url=url, timeout_seconds=timeout_seconds, model=model, streaming=True
            )

        final_raw, text, saw_done, stream_error, skipped, first_skipped = _parse_ndjson_stream(
            proc.stdout
        )

        if not final_raw and stream_error is None:
            # The server answered a streaming request with one plain JSON
            # body instead of NDJSON — parse the whole body the
            # non-streamed way, so the two paths can't drift apart. Every
            # other line was a fragment of that same body, not a lost
            # one, so this never warns.
            try:
                final_raw = json.loads(proc.stdout)
            except json.JSONDecodeError as e:
                raise RuntimeError(
                    f"curl returned non-JSON response: {proc.stdout[:200]}"
                ) from e
            return final_raw, _delta_text(final_raw), ""

        if stream_error is not None:
            error_body = json.dumps({"error": stream_error})
            raise AdapterCallError(
                curl_failure_message(
                    source="ollama",
                    model=model,
                    url=url,
                    returncode=22,
                    stdout=error_body,
                    stderr="",
                ),
                retry_info=RetryInfo(retryable=False),
                error_code=curl_error_code(error_body),
            )

        if not saw_done:
            # The stream ended (curl exited 0) without ever delivering a
            # `done: true` line -- the connection closed, or the server
            # stopped writing, partway through the reply. Classified the
            # same way an actual mid-stream disconnect (curl exit 18) is.
            raise AdapterCallError(
                curl_failure_message(
                    source="ollama",
                    model=model,
                    url=url,
                    returncode=18,
                    stdout="",
                    stderr="curl: (18) transfer closed with outstanding read data remaining",
                ),
                retry_info=classify_curl_exit(18, ""),
            )

        return final_raw, text, skipped_stream_lines_warning(self.name, skipped, first_skipped)

    def list_models(self, *, timeout_seconds: float = 2.0) -> list[str]:
        """Locally installed tag names, e.g. ``["gpt-oss:20b", "phi3:mini"]``.

        Optional adapter hook (see
        :mod:`circuitry.adapters.models`): it exists to fill a picker, so
        an unreachable daemon is an empty list, not an error. stdlib
        urllib and a short timeout — nothing here is worth blocking a UI
        or requiring ``curl`` for. Checked and proxied the same way every
        other request this adapter makes is (issue #778) -- never
        urllib's own default opener.
        """
        url = self.base_url.rstrip("/") + "/api/tags"
        try:
            http_conventions.check_url(url)
            req = urllib.request.Request(url)
            with http_conventions.open_with_proxy_rule(req, timeout=timeout_seconds) as resp:
                payload = json.loads(resp.read().decode("utf-8", errors="replace"))
        except Exception:
            return []

        entries = payload.get("models") if isinstance(payload, dict) else None
        if not isinstance(entries, list):
            return []
        names = [
            entry["name"].strip()
            for entry in entries
            if isinstance(entry, dict)
            and isinstance(entry.get("name"), str)
            and entry["name"].strip()
        ]
        return sorted(names)

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int = 120,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        options = options or GenerateOptions()
        endpoint, payload = _request(
            model=model, prompt=prompt, options=options, stream=self.streams
        )
        url = self.base_url.rstrip("/") + endpoint
        warning = ""
        if self.streams:
            raw, text, warning = self._curl_json_streaming(
                url=url,
                payload=payload,
                timeout_seconds=timeout_seconds,
                model=model,
                on_progress=options.on_progress,
            )
        else:
            raw = self._curl_json(
                url=url,
                method="POST",
                payload=payload,
                timeout_seconds=timeout_seconds,
                model=model,
            )
            text = _delta_text(raw)

        # Ollama commonly returns:
        # - prompt_eval_count (tokens processed for prompt)
        # - eval_count (tokens generated)
        return _result_from_final(raw, text, warning)

    def check(self) -> CheckResult:
        missing: list[str] = []
        if shutil.which("curl") is None:
            missing.append("binary:curl")
        else:
            # Probe the Ollama daemon. Failure here is non-fatal at validate
            # time; doctor surfaces it as actionable.
            try:
                # Routed through the same `--config` plumbing as every
                # other curl call this adapter makes -- never a bare
                # `--proxy <url>` on argv, where `ps` would show a proxy
                # credential, and a schemeless `base_url`
                # (`localhost:11434`) normalized the same way
                # `_build_config_and_cmd` normalizes one for `run_curl`,
                # rather than checked raw (issue #778).
                url = self.base_url.rstrip("/") + "/api/tags"
                proc = probe_head(url, timeout_seconds=2)
                if proc.returncode != 0:
                    missing.append(f"host:{redact_host_url(self.base_url)}")
            except Exception:
                missing.append(f"host:{redact_host_url(self.base_url)}")
        return CheckResult(ok=not missing, missing=missing)
