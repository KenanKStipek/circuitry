//! `adapters/perplexity.py::PerplexityAdapter`, ported -- Perplexity's
//! Agent API over [`crate::transport`]: a model that searches the web
//! and says where an answer comes from.

use crate::config::{cfg_value_or, default_model, resolve_api_key_env, stream_flag};
use crate::curl_text::{classify_curl_outcome, curl_error_code, curl_failure_message};
use crate::openai_compat::{
    OpenAiCompatibleConfig, chat_messages, check_dependencies, request_headers,
    transport_failure_error,
};
use crate::reply_limit::{ReplyLimit, reply_limit};
use crate::temperature::without_refused_temperature;
use crate::transport::{CurlOutcome, run_curl, run_curl_streaming};
use crate::with_warnings;
use async_trait::async_trait;
use electricity_json::WriteMode;
use electricity_value::pycompat::{py_int, py_strip, split_json_lines};
use electricity_value::{Dict, Value};
use electricity_vm::adapter::{
    Adapter, AdapterError, CallContext, CallLimit, CheckResult, DeltaKind, GenerateOptions,
    GenerateProgress, GenerateResult, PyExc, SetTimeout,
};
use electricity_vm::retry::{RetryInfo, status_is_retryable};

/// `perplexity.py::SONAR_MODELS`: the field and the value that the Agent
/// API has in place of a model of the older Sonar API.
const SONAR_MODELS: [(&str, &str, &str); 4] = [
    ("sonar", "model", "perplexity/sonar"),
    ("sonar-pro", "effort", "fast"),
    ("sonar-reasoning-pro", "effort", "low"),
    ("sonar-deep-research", "effort", "high"),
];

/// `perplexity.py::_SEARCH_FILTERS`.
const SEARCH_FILTERS: [&str; 6] = [
    "search_domain_filter",
    "search_recency_filter",
    "search_after_date_filter",
    "search_before_date_filter",
    "last_updated_after_filter",
    "last_updated_before_filter",
];

fn key(name: &str) -> Value {
    Value::Str(name.to_string())
}

fn get<'a>(dict: &'a Dict, name: &str) -> Option<&'a Value> {
    dict.get(&key(name))
}

fn get_str<'a>(dict: &'a Dict, name: &str) -> Option<&'a str> {
    get(dict, name).and_then(Value::as_str)
}

fn get_dict<'a>(dict: &'a Dict, name: &str) -> Option<&'a Dict> {
    get(dict, name).and_then(Value::as_dict)
}

/// The value when it is an int, and no bool.
fn get_int(dict: &Dict, name: &str) -> Option<i64> {
    get(dict, name)
        .filter(|value| matches!(value, Value::Int(_)))
        .and_then(|value| py_int(value).ok())
}

/// The value when it is neither missing nor null.
fn get_not_null<'a>(dict: &'a Dict, name: &str) -> Option<&'a Value> {
    get(dict, name).filter(|value| !matches!(value, Value::None))
}

/// The objects of the list under *name*; none when it is no list.
fn dicts<'a>(dict: &'a Dict, name: &str) -> impl Iterator<Item = &'a Dict> {
    get(dict, name)
        .and_then(Value::as_list)
        .unwrap_or(&[])
        .iter()
        .filter_map(Value::as_dict)
}

/// *text* as a JSON object; `None` when it is none.
fn read_object(text: &str) -> Option<Dict> {
    electricity_json::loads(text)
        .ok()?
        .as_dict_mut()
        .map(std::mem::take)
}

fn is_type(item: &Dict, kind: &str) -> bool {
    get_str(item, "type") == Some(kind)
}

fn dict<const N: usize>(entries: [(&str, Value); N]) -> Dict {
    let mut dict = Dict::new();
    for (name, value) in entries {
        dict.insert(key(name), value);
    }
    dict
}

/// `perplexity.py::_input_item`.
fn input_item(turn: &Value) -> Value {
    let field = |value: &Value, name: &str| {
        value
            .as_dict()
            .and_then(|d| get(d, name))
            .cloned()
            .unwrap_or(Value::None)
    };
    let content = match &field(turn, "content") {
        Value::List(parts) => Value::List(
            parts
                .iter()
                .map(|part| {
                    Value::Dict(if field(part, "type").as_str() == Some("text") {
                        dict([("type", key("input_text")), ("text", field(part, "text"))])
                    } else {
                        dict([
                            ("type", key("input_image")),
                            ("image_url", field(&field(part, "image_url"), "url")),
                        ])
                    })
                })
                .collect(),
        ),
        text => text.clone(),
    };
    Value::Dict(dict([
        ("type", key("message")),
        ("role", field(turn, "role")),
        ("content", content),
    ]))
}

/// `perplexity.py::_request_body`. `pub` so `tests/adapter_corpus.rs`
/// can replay request-building cases.
pub fn build_request_body(
    model: &str,
    prompt: &str,
    options: &GenerateOptions,
    stream: bool,
) -> Dict {
    let (field, value) = SONAR_MODELS
        .iter()
        .find(|(name, _, _)| *name == model)
        .map_or(("model", model), |(_, field, value)| (*field, *value));
    let input = chat_messages(prompt, options)
        .iter()
        .map(input_item)
        .collect();
    let mut body = dict([(field, key(value)), ("input", Value::List(input))]);
    let mut params = options.params.as_dict().cloned().unwrap_or_default();
    if get(&params, "tools").is_none() {
        let mut tool = dict([("type", key("web_search"))]);
        let mut filters = Dict::new();
        for name in SEARCH_FILTERS {
            if let Some(filter) = params.shift_remove(&key(name)) {
                filters.insert(key(name), filter);
            }
        }
        if !filters.is_empty() {
            tool.insert(key("filters"), Value::Dict(filters));
        }
        if let Some(count) = params.shift_remove(&key("num_search_results")) {
            tool.insert(key("max_results"), count);
        }
        let mut others = get_dict(&params, "web_search_options")
            .cloned()
            .unwrap_or_default();
        if let Some(location) = others.shift_remove(&key("user_location")) {
            tool.insert(key("user_location"), location);
            if others.is_empty() {
                params.shift_remove(&key("web_search_options"));
            } else {
                params.insert(key("web_search_options"), Value::Dict(others));
            }
        }
        if field == "model" || tool.len() > 1 {
            body.insert(key("tools"), Value::List(vec![Value::Dict(tool)]));
        }
    }
    if let Some(temperature) = options.temperature {
        body.insert(key("temperature"), Value::Float(temperature));
    }
    if let Some(max_tokens) = options.max_tokens {
        body.insert(key("max_output_tokens"), Value::from(max_tokens));
    }
    if let Some(effort) = params.shift_remove(&key("reasoning_effort")) {
        body.insert(key("reasoning"), Value::Dict(dict([("effort", effort)])));
    }
    for (name, value) in params {
        body.insert(Value::Str(name.py_str()), value);
    }
    if stream {
        body.insert(key("stream"), Value::Bool(true));
    }
    body
}

/// `perplexity.py::_citations`.
fn citations(raw: &Dict) -> Vec<Value> {
    let mut found: Vec<(i64, Value)> = Vec::new();
    for search in dicts(raw, "output").filter(|item| is_type(item, "search_results")) {
        for result in dicts(search, "results") {
            if get_str(result, "url").is_none_or(str::is_empty) {
                continue;
            }
            let number = get_int(result, "id");
            let mut citation = Dict::new();
            if let Some(number) = number {
                citation.insert(key("id"), Value::from(number));
            }
            for name in ["title", "url", "date", "last_updated"] {
                if let Some(text) = get_str(result, name).filter(|text| !text.is_empty()) {
                    citation.insert(key(name), key(text));
                }
            }
            found.push((number.unwrap_or(i64::MAX), Value::Dict(citation)));
        }
    }
    found.sort_by_key(|(number, _)| *number);
    found.into_iter().map(|(_, citation)| citation).collect()
}

/// `perplexity.py::_result`.
fn result(raw: Dict) -> GenerateResult {
    let mut text = String::new();
    for message in dicts(&raw, "output").filter(|item| is_type(item, "message")) {
        for part in dicts(message, "content").filter(|part| is_type(part, "output_text")) {
            text.push_str(get_str(part, "text").unwrap_or(""));
        }
    }
    let status = get_str(&raw, "status").unwrap_or("");
    let finish_reason = Some(status)
        .filter(|status| *status == "incomplete")
        .and_then(|_| get_dict(&raw, "incomplete_details"))
        .and_then(|details| get_str(details, "reason"))
        .filter(|reason| !reason.is_empty())
        .unwrap_or(status)
        .to_string();

    let empty = Dict::new();
    let usage = get_dict(&raw, "usage").unwrap_or(&empty);
    let details = get_dict(usage, "input_tokens_details").unwrap_or(&empty);
    let cost_usd = get_dict(usage, "cost")
        .filter(|cost| get_str(cost, "currency") == Some("USD"))
        .and_then(|cost| match get(cost, "total_cost") {
            Some(Value::Float(cost)) => Some(*cost),
            Some(Value::Int(_)) => get_int(cost, "total_cost").map(|cost| cost as f64),
            _ => None,
        });
    GenerateResult {
        text: py_strip(&text).to_string(),
        // Counts the cache's tokens too, unlike Anthropic's `input_tokens`.
        tokens_sent: get_int(usage, "input_tokens"),
        tokens_received: get_int(usage, "output_tokens"),
        tokens_cached_in: get_int(details, "cache_read_input_tokens")
            .or_else(|| get_int(details, "cached_tokens")),
        tokens_cache_write: get_int(details, "cache_creation_input_tokens"),
        finish_reason: Some(finish_reason),
        warnings: Vec::new(),
        cost_usd,
        citations: Some(citations(&raw)),
        raw: Value::Dict(raw),
    }
}

/// `perplexity.py::_error_of`.
fn error_of(raw: &Dict) -> Option<Value> {
    if let Some(error) = get_not_null(raw, "error") {
        return Some(error.clone());
    }
    if matches!(get_str(raw, "status"), Some("completed" | "incomplete")) {
        return None;
    }
    let status = get(raw, "status").unwrap_or(&Value::None).py_repr();
    Some(Value::Dict(dict([(
        "message",
        Value::Str(format!("the reply holds no answer (status: {status})")),
    )])))
}

/// `perplexity.py::_error_retry_info`.
fn error_retry_info(error: &Value) -> RetryInfo {
    let status = error.as_dict().and_then(|error| {
        get_int(error, "code")
            .and_then(|code| u16::try_from(code).ok())
            .or_else(|| {
                ["code", "type"]
                    .iter()
                    .find_map(|name| match get_str(error, name)? {
                        "invalid_request" => Some(400),
                        "request_rate_limit_exceeded"
                        | "token_rate_limit_exceeded"
                        | "overloaded" => Some(429),
                        _ => None,
                    })
            })
    });
    RetryInfo {
        retryable: status.is_some_and(status_is_retryable),
        status,
        retry_after: None,
        error_code: None,
    }
}

enum StreamEvent<'a> {
    Event(Dict),
    /// An event whose data is no JSON object.
    Unreadable(&'a str),
}

/// `perplexity.py::_stream_event`; `None` for a line without an event.
fn stream_event(line: &str) -> Option<StreamEvent<'_>> {
    let data = py_strip(py_strip(line).strip_prefix("data:")?);
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    Some(match read_object(data) {
        Some(event) => StreamEvent::Event(event),
        None => StreamEvent::Unreadable(data),
    })
}

/// `perplexity.py::_StreamProgress.on_line`.
fn stream_on_line_progress(line: &str, on_progress: Option<&dyn Fn(GenerateProgress)>) {
    let Some(on_progress) = on_progress else {
        return;
    };
    let Some(StreamEvent::Event(event)) = stream_event(line) else {
        return;
    };
    if !is_type(&event, "response.output_text.delta") {
        return;
    }
    if let Some(delta) = get_str(&event, "delta").filter(|delta| !delta.is_empty()) {
        on_progress(GenerateProgress {
            delta_chars: delta.chars().count(),
            delta_count: 1,
            tokens_sent: None,
            tokens_received: None,
            delta_text: delta.to_string(),
            kind: Some(DeltaKind::Text),
        });
    }
}

/// `perplexity.py::AgentStream`.
#[derive(Default)]
struct AgentStream {
    /// Whether there was any event at all, or the server answered with one
    /// JSON body.
    saw_event: bool,
    response: Option<Dict>,
    error: Option<Value>,
    skipped: usize,
    first_skipped: String,
}

/// `perplexity.py::parse_agent_stream`.
fn parse_agent_stream(stdout: &str) -> AgentStream {
    let mut stream = AgentStream::default();
    let mut text = String::new();
    let mut searches: Vec<Value> = Vec::new();
    for line in split_json_lines(stdout) {
        let event = match stream_event(&line) {
            None => continue,
            Some(StreamEvent::Unreadable(data)) => {
                stream.saw_event = true;
                stream.skipped += 1;
                if stream.first_skipped.is_empty() {
                    stream.first_skipped = data.to_string();
                }
                continue;
            }
            Some(StreamEvent::Event(event)) => event,
        };
        stream.saw_event = true;
        let kind = get_str(&event, "type").unwrap_or("");
        let event_error = get_not_null(&event, "error");
        if matches!(kind, "response.failed" | "response.cancelled") || event_error.is_some() {
            if !stream
                .error
                .as_ref()
                .is_some_and(crate::config::value_is_truthy)
            {
                stream.error = Some(
                    event_error
                        .filter(|error| crate::config::value_is_truthy(error))
                        .cloned()
                        .unwrap_or_else(|| Value::Dict(Dict::new())),
                );
            }
            continue;
        }
        match kind {
            "response.output_text.delta" => {
                text.push_str(get_str(&event, "delta").unwrap_or(""));
            }
            "response.reasoning.search_results" => {
                let results = get(&event, "results").cloned().unwrap_or(Value::None);
                searches.push(Value::Dict(dict([
                    ("type", key("search_results")),
                    ("results", results),
                ])));
            }
            "response.completed" | "response.incomplete" => {
                let status = kind.trim_start_matches("response.");
                let mut response = dict([("status", key(status))]);
                if let Some(last) = get_dict(&event, "response") {
                    response.extend(last.clone());
                }
                stream.response = Some(response);
            }
            _ => {}
        }
    }
    if let Some(response) = &mut stream.response {
        let mut output: Vec<Value> = dicts(response, "output")
            .cloned()
            .map(Value::Dict)
            .collect();
        let has = |output: &[Value], kind: &str| {
            output
                .iter()
                .filter_map(Value::as_dict)
                .any(|item| is_type(item, kind))
        };
        if !has(&output, "search_results") {
            output.splice(0..0, searches);
        }
        if !has(&output, "message") {
            let part = dict([("type", key("output_text")), ("text", Value::Str(text))]);
            output.push(Value::Dict(dict([
                ("type", key("message")),
                ("content", Value::List(vec![Value::Dict(part)])),
            ])));
        }
        response.insert(key("output"), Value::List(output));
    }
    stream
}

fn failure(
    returncode: i32,
    stdout: &str,
    stderr: &str,
    model: &str,
    url: &str,
    api_key: &str,
    mut retry: RetryInfo,
) -> AdapterError {
    retry.error_code = curl_error_code(stdout, &[api_key]);
    AdapterError {
        message: curl_failure_message(
            "perplexity",
            Some(model),
            url,
            returncode,
            stdout,
            stderr,
            "",
            &[api_key],
        ),
        retry,
        py_class: PyExc::AdapterCallError,
    }
}

/// Everything [`Adapter::generate`] does after curl's own answer. `pub`
/// so `tests/adapter_corpus.rs` can replay `generate_adapter_corpus.py`'s
/// scripted outcomes. *name* is the adapter's own, for a warning.
pub fn interpret_outcome(
    name: &str,
    outcome: &CurlOutcome,
    model: &str,
    url: &str,
    api_key: &str,
    streaming: bool,
) -> Result<GenerateResult, AdapterError> {
    if outcome.returncode != 0 {
        // A stream that broke off leaves a part of the answer in stdout;
        // only a complete HTTP error (22) has a body worth reporting.
        let stdout = if outcome.returncode == 22 || !streaming {
            outcome.stdout.as_str()
        } else {
            ""
        };
        return Err(failure(
            outcome.returncode,
            stdout,
            &outcome.stderr,
            model,
            url,
            api_key,
            classify_curl_outcome(outcome),
        ));
    }

    let stream = if streaming {
        parse_agent_stream(&outcome.stdout)
    } else {
        AgentStream::default()
    };
    let (raw, error) = if stream.saw_event {
        if stream.response.is_none() && stream.error.is_none() {
            return Err(failure(
                18,
                "",
                "curl: (18) transfer closed with outstanding read data remaining",
                model,
                url,
                api_key,
                RetryInfo::retryable(),
            ));
        }
        (stream.response.unwrap_or_default(), stream.error)
    } else {
        match read_object(&outcome.stdout) {
            Some(raw) => (raw, None),
            None => {
                let start: String = outcome.stdout.chars().take(200).collect();
                return Err(AdapterError {
                    message: format!("Perplexity returned no JSON object: {start}"),
                    retry: RetryInfo::not_retryable(),
                    py_class: PyExc::RuntimeError,
                });
            }
        }
    };
    if let Some(error) = error.or_else(|| error_of(&raw)) {
        let retry = error_retry_info(&error);
        let body = Value::Dict(dict([("error", error)]));
        let body = electricity_json::dumps(&body, WriteMode::COMPACT).unwrap_or_default();
        return Err(failure(22, &body, "", model, url, api_key, retry));
    }
    let warning = crate::skipped_stream_lines_warning(
        name,
        stream.skipped,
        &stream.first_skipped,
        &[api_key],
    );
    let warnings = Some(warning).filter(|warning| !warning.is_empty());
    Ok(with_warnings(result(raw), warnings.into_iter().collect()))
}

/// `adapters/perplexity.py::PerplexityAdapter`.
pub struct PerplexityAdapter {
    /// `perplexity`, or an alias's own name.
    name: String,
    cfg: OpenAiCompatibleConfig,
}

impl PerplexityAdapter {
    fn reply_limit(&self, timeout: Option<&SetTimeout>) -> ReplyLimit {
        reply_limit(&self.name, timeout, self.cfg.streams)
    }
}

#[async_trait(?Send)]
impl Adapter for PerplexityAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    async fn generate(
        &self,
        model: &str,
        prompt: &str,
        options: &GenerateOptions,
        call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        let asked_for = model;
        let model = self.cfg.default_model.or(asked_for);
        let (options, mut warnings) = without_refused_temperature(&self.name, model, options);
        warnings.extend(crate::ignored_options_warning(
            &self.name,
            &options,
            &["temperature", "max_tokens", "params", "messages", "images"],
        ));
        let api_key = self.cfg.api_key()?;
        let url = format!(
            "{}/v1/agent",
            crate::config::rstrip_base_url(&self.cfg.base_url)?
        );
        let body = build_request_body(model, prompt, &options, self.cfg.streams);
        let body =
            electricity_json::dumps(&Value::Dict(body), WriteMode::COMPACT).map_err(|e| {
                AdapterError {
                    message: e.to_string(),
                    retry: RetryInfo::not_retryable(),
                    py_class: PyExc::TypeError,
                }
            })?;
        let headers = request_headers(&api_key, &[]);
        let limit = self.reply_limit(call.timeout.as_ref());
        let outcome = if self.cfg.streams {
            let on_progress = call.on_progress;
            let mut on_line = |line: &str| stream_on_line_progress(line, on_progress);
            run_curl_streaming(&url, &headers, Some(&body), &limit, &mut on_line).await
        } else {
            run_curl(&url, &headers, Some(&body), &limit).await
        }
        .map_err(transport_failure_error)?;
        let result = interpret_outcome(
            &self.name,
            &outcome,
            model,
            &url,
            &api_key,
            self.cfg.streams,
        );
        self.cfg
            .default_model
            .explain(result, &self.name, asked_for, &outcome.stdout)
            .map(|result| with_warnings(result, warnings))
    }

    fn call_limit(&self, timeout: Option<&SetTimeout>) -> Option<CallLimit> {
        Some(self.reply_limit(timeout).told())
    }

    fn key_variable(&self) -> Option<&str> {
        self.cfg.key_variable()
    }

    async fn check(&self) -> CheckResult {
        check_dependencies(&self.cfg)
    }

    fn streams(&self) -> bool {
        self.cfg.streams
    }

    fn distinguishes_thinking(&self) -> bool {
        true
    }

    fn accepts_images(&self) -> bool {
        true
    }
}

/// `adapters/factory.py::_build_perplexity`.
pub fn build_perplexity(name: &str, cfg: &Value) -> Result<Box<dyn Adapter>, AdapterError> {
    let mut config = OpenAiCompatibleConfig::new(
        cfg_value_or(cfg, "base_url", "https://api.perplexity.ai"),
        resolve_api_key_env(cfg, "PERPLEXITY_API_KEY", name)?,
        default_model(cfg, "perplexity"),
    );
    config.streams = stream_flag(cfg, name)?;
    Ok(Box::new(PerplexityAdapter {
        name: name.to_string(),
        cfg: config,
    }))
}
