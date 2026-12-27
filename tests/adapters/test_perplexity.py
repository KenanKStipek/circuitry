"""The ``perplexity`` adapter on Perplexity's Agent API (#1064): the request,
the reply, the sources, and what happens to names and settings of the older
Sonar API. The shapes are those of Perplexity's reference; the content is
made up."""

from __future__ import annotations

import json
from pathlib import Path
from subprocess import CompletedProcess
from typing import Any

import pytest

from circuitry.adapters import build_adapter
from circuitry.adapters._retry import AdapterCallError
from circuitry.adapters.base import (
    ChatMessage,
    GenerateOptions,
    GenerateProgress,
    ImageInput,
)
from circuitry.adapters.conformance import validate_generate_result
from circuitry.adapters.perplexity import SONAR_MODELS
from circuitry.api import run_orchestration
from circuitry.cli.config import resolve_config

KEY = "circuitry-test-fake-perplexity-key"
SEARCH = [{"type": "web_search"}]


def _search(*results: dict[str, Any]) -> dict[str, Any]:
    return {"type": "search_results", "queries": ["q"], "results": list(results)}


def _message(text: str) -> dict[str, Any]:
    return {
        "type": "message",
        "id": "msg_1",
        "role": "assistant",
        "status": "completed",
        "content": [{"type": "output_text", "text": text, "annotations": []}],
    }


def _reply(*output: dict[str, Any], **fields: Any) -> dict[str, Any]:
    return {
        "id": "resp_1",
        "object": "response",
        "created_at": 1,
        "model": "perplexity/sonar",
        "status": "completed",
        "error": None,
        "incomplete_details": None,
        "output": list(output),
        "usage": {
            "input_tokens": 120,
            "output_tokens": 9,
            "total_tokens": 129,
            "input_tokens_details": {
                "cached_tokens": 100,
                "cache_read_input_tokens": 100,
                "cache_creation_input_tokens": 15,
            },
            "cost": {
                "currency": "USD",
                "input_cost": 0.001,
                "output_cost": 0.002,
                "total_cost": 0.0055,
            },
        },
        **fields,
    }


FIRST = {
    "id": 1,
    "url": "https://example.com/a?x=1&y=2",
    "title": "First",
    "snippet": "a long text",
    "date": "2026-05-01",
    "last_updated": "2026-05-02",
    "source": "web",
}
SECOND = {
    "id": 2,
    "url": "https://example.com/b",
    "title": "Second",
    "snippet": "a long text",
    "date": None,
}


class Curl:
    """Stands in for both ways of running curl: records the call, and answers."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        self.stdout = json.dumps(_reply(_message("done")))
        self.returncode = 0
        self.stderr = ""
        self.calls: list[dict[str, Any]] = []
        monkeypatch.setenv("PERPLEXITY_API_KEY", KEY)
        monkeypatch.setattr("circuitry.adapters.perplexity.run_curl", self._run)
        monkeypatch.setattr("circuitry.adapters.perplexity.run_curl_streaming", self._run)

    def _run(self, *, on_line: Any = None, **call: Any) -> CompletedProcess[str]:
        self.calls.append(call)
        for line in self.stdout.splitlines() if on_line else ():
            on_line(line)
        return CompletedProcess(["curl"], self.returncode, self.stdout, self.stderr)

    @property
    def sent(self) -> dict[str, Any]:
        body: dict[str, Any] = json.loads(self.calls[-1]["data"])
        return body


@pytest.fixture
def curl(monkeypatch: pytest.MonkeyPatch) -> Curl:
    return Curl(monkeypatch)


def _generate(
    model: str = "sonar", options: GenerateOptions | None = None, **config: Any
) -> Any:
    adapter = build_adapter(
        adapter_name="perplexity",
        runtime={"adapters": {"perplexity": {"stream": False, **config}}},
    )
    return adapter.generate(model=model, prompt="hello", options=options)  # type: ignore[call-arg]


def _sse(*events: dict[str, Any]) -> str:
    return "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events)


# -- the request


def test_the_request_goes_to_the_agent_api_and_asks_for_a_search(curl: Curl) -> None:
    _generate()
    assert curl.calls[-1]["url"] == "https://api.perplexity.ai/v1/agent"
    assert curl.calls[-1]["headers"]["Authorization"] == f"Bearer {KEY}"
    assert curl.sent == {
        "model": "perplexity/sonar",
        "input": [{"type": "message", "role": "user", "content": "hello"}],
        "tools": SEARCH,
    }


def test_a_base_url_of_the_config_counts(curl: Curl) -> None:
    _generate(base_url="https://gateway.example/pplx/")
    assert curl.calls[-1]["url"] == "https://gateway.example/pplx/v1/agent"


def test_no_model_asks_for_sonar_by_the_name_the_agent_api_knows(curl: Curl) -> None:
    _generate(model="")
    assert curl.sent["model"] == "perplexity/sonar"
    assert curl.sent["tools"] == SEARCH


@pytest.mark.parametrize("name", sorted(SONAR_MODELS))
def test_a_model_name_of_the_sonar_api_is_never_sent(name: str, curl: Curl) -> None:
    """The Agent API answers them with a 400."""
    _generate(model=name)
    assert curl.sent.get("model") not in SONAR_MODELS
    assert ("model" in curl.sent) != ("effort" in curl.sent)


def test_an_effort_level_brings_its_own_search(curl: Curl) -> None:
    _generate(model="sonar-pro")
    assert curl.sent["effort"] == "fast"
    assert "tools" not in curl.sent
    _generate(
        model="sonar-deep-research",
        options=GenerateOptions(params={"effort": "high@2026-11-11.0"}),
    )
    assert curl.sent["effort"] == "high@2026-11-11.0"


def test_another_model_goes_as_it_is_and_searches_too(curl: Curl) -> None:
    _generate(model="openai/gpt-6-luna")
    assert curl.sent["model"] == "openai/gpt-6-luna"
    assert curl.sent["tools"] == SEARCH


def test_options_turns_and_images_take_the_agent_apis_names(curl: Curl) -> None:
    result = _generate(
        options=GenerateOptions(
            temperature=0.2,
            max_tokens=50,
            stop=("END",),
            params={"language_preference": "de", "tool_choice": "required"},
            messages=(ChatMessage("system", "be terse"), ChatMessage("user", "look")),
            images=(ImageInput(data=b"\x89PNG", media_type="image/png"),),
        )
    )
    assert curl.sent == {
        "model": "perplexity/sonar",
        "input": [
            {"type": "message", "role": "system", "content": "be terse"},
            {
                "type": "message",
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "look"},
                    {"type": "input_image", "image_url": "data:image/png;base64,iVBORw=="},
                ],
            },
        ],
        "tools": SEARCH,
        "temperature": 0.2,
        "max_output_tokens": 50,
        "language_preference": "de",
        "tool_choice": "required",
    }
    # The Agent API has no stop sequences.
    assert result.warnings == ("adapter 'perplexity' ignored: stop",)


@pytest.mark.parametrize("model", ["sonar", "sonar-pro"])
def test_the_sonar_apis_search_settings_move_into_the_tool(model: str, curl: Curl) -> None:
    params = {
        "search_domain_filter": ["example.com"],
        "search_recency_filter": "week",
        "num_search_results": 5,
        "top_p": 0.5,
    }
    _generate(model=model, options=GenerateOptions(params=params))
    assert curl.sent["tools"] == [
        {
            "type": "web_search",
            "filters": {
                "search_domain_filter": ["example.com"],
                "search_recency_filter": "week",
            },
            "max_results": 5,
        }
    ]
    assert curl.sent["top_p"] == 0.5
    assert not set(params) - {"top_p"} & set(curl.sent)


@pytest.mark.parametrize("model", ["sonar", "sonar-deep-research"])
def test_the_sonar_apis_reasoning_effort_takes_the_agent_apis_form(
    model: str, curl: Curl
) -> None:
    _generate(model=model, options=GenerateOptions(params={"reasoning_effort": "high"}))
    assert curl.sent["reasoning"] == {"effort": "high"}
    assert "reasoning_effort" not in curl.sent


def test_the_agent_apis_own_reasoning_setting_wins(curl: Curl) -> None:
    params = {"reasoning": {"effort": "low"}, "reasoning_effort": "high"}
    _generate(options=GenerateOptions(params=params))
    assert curl.sent["reasoning"] == {"effort": "low"}
    assert "reasoning_effort" not in curl.sent


@pytest.mark.parametrize("model", ["sonar", "sonar-pro"])
def test_the_sonar_apis_user_location_moves_onto_the_tool(model: str, curl: Curl) -> None:
    location = {"country": "FR", "city": "Lyon"}
    params = {"web_search_options": {"user_location": location}}
    _generate(model=model, options=GenerateOptions(params=params))
    assert curl.sent["tools"] == [{"type": "web_search", "user_location": location}]
    assert "web_search_options" not in curl.sent
    # The document's own params, which a retry reads again, stay as they were.
    assert params == {"web_search_options": {"user_location": location}}


def test_a_sonar_setting_without_a_counterpart_is_sent_and_not_dropped(curl: Curl) -> None:
    """The service's refusal names it; leaving it out would hide it."""
    params = {
        "disable_search": True,
        "web_search_options": {"search_context_size": "low", "user_location": {"country": "FR"}},
    }
    _generate(options=GenerateOptions(params=params))
    assert curl.sent["disable_search"] is True
    assert curl.sent["web_search_options"] == {"search_context_size": "low"}


def test_tools_of_the_document_are_sent_as_written(curl: Curl) -> None:
    tools = [{"type": "web_search", "search_type": "fast"}, {"type": "fetch_url"}]
    _generate(options=GenerateOptions(params={"tools": tools}))
    assert curl.sent["tools"] == tools


# -- the reply


def test_the_reply_gives_text_sources_usage_and_cost(curl: Curl) -> None:
    # One item per search, and one numbering for all of them.
    curl.stdout = json.dumps(
        _reply(_search(SECOND), _search(FIRST), _message(" It is so[1], says one[2]. "))
    )
    result = _generate()
    assert validate_generate_result(result, adapter_name="perplexity") == []
    assert result.text == "It is so[1], says one[2]."
    assert result.citations == (
        {
            "id": 1,
            "title": "First",
            "url": "https://example.com/a?x=1&y=2",
            "date": "2026-05-01",
            "last_updated": "2026-05-02",
        },
        {"id": 2, "title": "Second", "url": "https://example.com/b"},
    )
    assert (result.tokens_sent, result.tokens_received) == (120, 9)
    assert (result.tokens_cached_in, result.tokens_cache_write) == (100, 15)
    assert result.cost_usd == 0.0055
    assert result.finish_reason == "completed"


@pytest.mark.parametrize("output", [(), (_search(),), ({**_search(), "results": None},)])
def test_an_answer_without_a_search_has_no_sources(output: Any, curl: Curl) -> None:
    curl.stdout = json.dumps(_reply(*output, _message("4")))
    assert _generate().citations == ()


def test_a_cost_in_another_currency_is_left_out(curl: Curl) -> None:
    curl.stdout = json.dumps(
        _reply(_message("x"), usage={"cost": {"currency": "EUR", "total_cost": 1}})
    )
    result = _generate()
    assert result.cost_usd is None
    assert result.tokens_sent is None


def test_a_reply_cut_off_at_the_limit_says_so(curl: Curl) -> None:
    curl.stdout = json.dumps(
        _reply(
            _message("half"),
            status="incomplete",
            incomplete_details={"reason": "max_output_tokens"},
        )
    )
    result = _generate()
    assert (result.text, result.finish_reason) == ("half", "max_output_tokens")


# -- errors


def test_an_http_error_is_classified_and_keeps_the_key_out(curl: Curl) -> None:
    curl.returncode = 22
    curl.stderr = "curl: (22) The requested URL returned error: 429"
    curl.stdout = json.dumps(
        {
            "error": {
                "message": f"Request rate limit exceeded for {KEY}.",
                "type": "request_rate_limit_exceeded",
                "code": 429,
            }
        }
    )
    with pytest.raises(AdapterCallError, match="Request rate limit exceeded") as caught:
        _generate()
    assert KEY not in str(caught.value)
    assert (caught.value.retry_info.retryable, caught.value.retry_info.status) == (True, 429)
    assert caught.value.error_code == "request_rate_limit_exceeded"


@pytest.mark.parametrize(
    ("error", "status", "retryable"),
    [
        ({"code": "invalid_request", "message": "invalid request"}, 400, False),
        ({"code": 429, "type": "overloaded", "message": "try later"}, 429, True),
        ({"type": "token_rate_limit_exceeded", "message": "try later"}, 429, True),
        ({"code": "something_new", "message": "no idea"}, None, False),
    ],
)
@pytest.mark.parametrize("stream", [False, True])
def test_an_error_inside_a_reply_fails_the_call(
    stream: bool, error: dict[str, Any], status: int | None, retryable: bool, curl: Curl
) -> None:
    curl.stdout = (
        _sse({"type": "response.failed", "sequence_number": 3, "error": error})
        if stream
        else json.dumps(_reply(status="failed", error=error))
    )
    with pytest.raises(AdapterCallError, match=error["message"]) as caught:
        _generate(stream=stream)
    assert caught.value.retry_info.status == status
    assert caught.value.retry_info.retryable is retryable


def test_a_reply_that_is_not_finished_holds_no_answer(curl: Curl) -> None:
    curl.stdout = json.dumps(_reply(status="queued"))
    with pytest.raises(AdapterCallError, match=r"no answer \(status: 'queued'\)"):
        _generate(options=GenerateOptions(params={"background": True}))


@pytest.mark.parametrize("stdout", ["<html>", "[]", ""])
def test_a_reply_that_is_no_json_object(stdout: str, curl: Curl) -> None:
    curl.stdout = stdout
    with pytest.raises(RuntimeError, match="Perplexity returned no JSON object"):
        _generate()


def test_a_missing_key_names_the_variable(
    curl: Curl, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("PERPLEXITY_API_KEY")
    with pytest.raises(RuntimeError, match="PERPLEXITY_API_KEY"):
        _generate()
    assert curl.calls == []


# -- streaming

DELTAS = (
    {"type": "response.created", "response": {"status": "in_progress"}},
    {"type": "response.output_text.delta", "delta": "It is "},
    {"type": "response.output_text.delta", "delta": "so[1]."},
    {"type": "response.output_text.done", "text": "It is so[1]."},
)


@pytest.mark.parametrize("complete", [True, False])
def test_a_streamed_reply_is_the_same_as_one_in_a_piece(complete: bool, curl: Curl) -> None:
    """Also when the last event leaves out what earlier ones said: the reference
    calls its ``response`` "full or partial"."""
    whole = _reply(_search(FIRST), _message("It is so[1]."))
    curl.stdout = json.dumps(whole)
    expected = _generate()
    last = whole if complete else {**whole, "output": []}
    curl.stdout = _sse(
        {"type": "response.reasoning.search_results", "results": [FIRST]},
        *DELTAS,
        {"type": "response.completed", "response": last},
    )
    seen: list[GenerateProgress] = []
    result = _generate(stream=True, options=GenerateOptions(on_progress=seen.append))
    assert curl.sent["stream"] is True
    assert [(p.delta_text, p.kind) for p in seen] == [("It is ", "text"), ("so[1].", "text")]
    for field in ("text", "citations", "tokens_sent", "tokens_received", "cost_usd"):
        assert getattr(result, field) == getattr(expected, field)
    assert result.finish_reason == expected.finish_reason
    assert result.warnings == ()


def test_a_stream_that_stops_at_the_limit(curl: Curl) -> None:
    last = _reply(
        _message("half"),
        status="incomplete",
        incomplete_details={"reason": "max_output_tokens"},
    )
    curl.stdout = _sse({"type": "response.incomplete", "response": last})
    assert _generate(stream=True).finish_reason == "max_output_tokens"


def test_a_stream_that_breaks_off_is_retried(curl: Curl) -> None:
    curl.stdout = _sse(*DELTAS)
    with pytest.raises(AdapterCallError, match="transfer closed") as caught:
        _generate(stream=True)
    assert caught.value.retry_info.retryable is True


def test_an_event_that_cannot_be_read_is_reported(curl: Curl) -> None:
    curl.stdout = "data: {broken\n: keepalive\n" + _sse(
        {"type": "response.completed", "response": _reply(_message("x"))}
    )
    result = _generate(stream=True)
    assert result.text == "x"
    assert len(result.warnings) == 1
    assert "skipped 1 stream line(s)" in result.warnings[0]


def test_one_json_body_answers_a_streamed_request_too(curl: Curl) -> None:
    assert _generate(stream=True).text == "done"


# -- a run


def test_a_later_step_reads_a_source(tmp_path: Path, curl: Curl) -> None:
    curl.stdout = json.dumps(_reply(_search(FIRST), _message("It is so[1].")))
    document = tmp_path / "document.yml"
    document.write_text(
        "adapter: perplexity\n"
        "effects:\n"
        "  - {type: prompt, name: ask, model: sonar-pro, template: hi}\n"
        "  - type: prompt\n"
        "    name: check\n"
        '    template: "Read {{prime.ask.meta.citations.0.url}}"\n',
        encoding="utf-8",
    )
    config = tmp_path / "config.json"
    config.write_text(
        json.dumps({"runtime": {"adapters": {"perplexity": {"stream": False}}}}),
        encoding="utf-8",
    )
    outcome = run_orchestration(
        orchestration_path=document, config=resolve_config(explicit_path=config)
    )
    meta = outcome.state["prime"]["ask"]["meta"]
    assert meta["model"] == "sonar-pro"
    assert meta["cost_usd"] == 0.0055
    assert [c["title"] for c in meta["citations"]] == ["First"]
    assert curl.sent["input"][0]["content"] == "Read https://example.com/a?x=1&y=2"


def test_an_adapter_that_speaks_openais_form_still_reaches_the_old_address(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """What the reference tells somebody who needs the Sonar API, or a gateway
    in front of it."""
    sent: dict[str, Any] = {}

    def run_curl(**call: Any) -> CompletedProcess[str]:
        sent.update(call)
        body = {"choices": [{"message": {"content": "old"}, "finish_reason": "stop"}]}
        return CompletedProcess(["curl"], 0, json.dumps(body), "")

    monkeypatch.setenv("PERPLEXITY_API_KEY", KEY)
    monkeypatch.setattr("circuitry.adapters._openai_compat.run_curl", run_curl)
    alias = {
        "adapter": "openrouter",
        "base_url": "https://api.perplexity.ai",
        "api_key_env": "PERPLEXITY_API_KEY",
        "default_model": "sonar",
        "stream": False,
    }
    adapter = build_adapter(
        adapter_name="sonar-api", runtime={"adapters": {"sonar-api": alias}}
    )
    assert adapter.generate(model="", prompt="hi").text == "old"
    assert sent["url"] == "https://api.perplexity.ai/chat/completions"
    assert sent["headers"]["Authorization"] == f"Bearer {KEY}"
    assert json.loads(sent["data"])["model"] == "sonar"
