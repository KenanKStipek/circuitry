//! `adapters/replicate.py::ReplicateAdapter`, ported -- its own
//! predictions API (`Prefer: wait=N` for a synchronous-feeling call),
//! over [`crate::transport`].

use crate::config::{
    DefaultModel, cfg_value_or, default_model, resolve_required_api_key_env, rstrip_base_url,
};
use crate::curl_text::{classify_curl_outcome_with_error_code, curl_failure_message};
use crate::reply_limit::{ReplyLimit, reply_limit};
use crate::transport::{TransportFailure, run_curl};
use async_trait::async_trait;
use electricity_value::{Dict, Value};
use electricity_vm::adapter::{
    Adapter, AdapterError, CallContext, CallLimit, CheckResult, GenerateOptions, GenerateResult,
    PyExc, SetTimeout,
};
use electricity_vm::retry::RetryInfo;

fn truncate_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((byte_index, _)) => &text[..byte_index],
        None => text,
    }
}

fn transport_failure_error(failure: TransportFailure) -> AdapterError {
    match failure {
        TransportFailure::Validation(message) => AdapterError {
            message,
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::ValueError,
        },
        TransportFailure::InvalidUtf8(message) => AdapterError {
            message,
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::UnicodeDecodeError,
        },
    }
}

/// The pure half of [`Adapter::generate`] -- everything after
/// [`run_curl`] returns, replayed by `generate_adapter_corpus.py`'s
/// own scripted `(returncode, stdout, stderr)` triples
/// (`tests/adapter_corpus.rs`). `pub` for the same reason.
pub fn interpret_outcome(
    name: &str,
    outcome: &crate::transport::CurlOutcome,
    target_model: &str,
    url: &str,
    api_token: &str,
    wait: u32,
    options: &GenerateOptions,
) -> Result<GenerateResult, AdapterError> {
    if outcome.returncode != 0 {
        let message = curl_failure_message(
            "replicate",
            Some(target_model),
            url,
            outcome.returncode,
            &outcome.stdout,
            &outcome.stderr,
            "",
            &[api_token],
        );
        return Err(AdapterError {
            message,
            retry: classify_curl_outcome_with_error_code(outcome, &[api_token]),
            py_class: PyExc::AdapterCallError,
        });
    }

    let raw = electricity_json::loads(&outcome.stdout).map_err(|_| AdapterError {
        message: format!(
            "Replicate returned non-JSON response: {}",
            truncate_chars(&outcome.stdout, 200)
        ),
        retry: RetryInfo::not_retryable(),
        py_class: PyExc::RuntimeError,
    })?;
    let dict = raw.as_dict().ok_or_else(|| AdapterError {
        message: format!("'{}' object has no attribute 'get'", raw.type_name()),
        retry: RetryInfo::not_retryable(),
        py_class: PyExc::AttributeError,
    })?;

    // `raw.get("status")` -- any JSON value, not necessarily a string
    // (Python's tuple-membership check and `!r`/`{}` formatting both work
    // on any type; a non-string `status` must not collapse into `None`
    // the way matching only `Value::Str` would).
    let status_value = dict
        .get(&Value::Str("status".to_string()))
        .cloned()
        .unwrap_or(Value::None);
    let status_str = status_value.as_str();
    if !matches!(
        status_str,
        Some("succeeded") | Some("processing") | Some("starting")
    ) {
        let error_value = dict.get(&Value::Str("error".to_string()));
        // `err = raw.get("error") or status` then `f"{err}"` -- Python's
        // plain `str()`, not `repr()`.
        let shown = match error_value {
            Some(v) if crate::config::value_is_truthy(v) => v.py_str(),
            _ => status_value.py_str(),
        };
        return Err(AdapterError {
            message: format!("Replicate prediction failed: {shown}"),
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::RuntimeError,
        });
    }
    if status_str != Some("succeeded") {
        // `raw.get("id", "?")` -- the default only applies when the key is
        // absent; a present-but-non-string `id` (e.g. `null`) reprs as
        // that value, not `'?'`.
        let pred_id_value = dict
            .get(&Value::Str("id".to_string()))
            .cloned()
            .unwrap_or_else(|| Value::Str("?".to_string()));
        return Err(AdapterError {
            message: format!(
                "Replicate prediction {} did not complete within wait={wait}s \
                 (status={}). Re-issue with a longer timeout or poll \
                 /v1/predictions/{{id}}.",
                pred_id_value.py_repr(),
                status_value.py_repr(),
            ),
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::RuntimeError,
        });
    }

    let output = dict.get(&Value::Str("output".to_string()));
    let text = match output {
        Some(Value::List(items)) => items.iter().map(Value::py_str).collect::<String>(),
        Some(Value::None) | None => String::new(),
        Some(other) => other.py_str(),
    };

    Ok(GenerateResult {
        text: electricity_value::pycompat::py_strip(&text).to_string(),
        raw,
        tokens_sent: None,
        tokens_received: None,
        tokens_cached_in: None,
        tokens_cache_write: None,
        finish_reason: None,
        warnings: crate::ignored_options_warning(name, options, &[]),
        cost_usd: None,
        citations: None,
    })
}

/// `adapters/replicate.py::_OWNER_AND_NAME`: `owner/name`, a part of the
/// address asked, which mustn't lead elsewhere.
fn is_owner_and_name(model: &str) -> bool {
    let word = |part: &str| {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte);
        !matches!(part, "" | "." | "..") && part.bytes().all(plain)
    };
    model
        .split_once('/')
        .is_some_and(|(owner, name)| word(owner) && word(name))
}

pub struct ReplicateAdapter {
    /// `replicate`, or an alias's own name (#656).
    pub name: String,
    /// Raw -- see `openai.rs::OpenAiAdapter::base_url`'s own doc
    /// comment.
    pub base_url: Value,
    pub default_model: DefaultModel,
    pub api_key_env: String,
}

impl ReplicateAdapter {
    fn reply_limit(&self, timeout: Option<&SetTimeout>) -> ReplyLimit {
        reply_limit(&self.name, timeout, false)
    }
}

#[async_trait(?Send)]
impl Adapter for ReplicateAdapter {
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
        let api_token = std::env::var(&self.api_key_env).unwrap_or_default();
        if api_token.is_empty() {
            return Err(AdapterError {
                message: format!("replicate: {} not set.", self.api_key_env),
                retry: RetryInfo::not_retryable(),
                py_class: PyExc::RuntimeError,
            });
        }
        let target_model = electricity_value::pycompat::py_strip(self.default_model.or(model));
        if !is_owner_and_name(target_model) {
            return Err(AdapterError {
                message: format!(
                    "replicate: model must be 'owner/name' (got {}).",
                    Value::Str(target_model.to_string()).py_repr()
                ),
                retry: RetryInfo::not_retryable(),
                py_class: PyExc::ValueError,
            });
        }

        let wait = call
            .timeout
            .as_ref()
            .map_or(60, |timeout| timeout.seconds.clamp(1, 60));
        let url = format!(
            "{}/models/{target_model}/predictions",
            rstrip_base_url(&self.base_url)?
        );
        let mut input = Dict::new();
        input.insert(
            Value::Str("prompt".to_string()),
            Value::Str(prompt.to_string()),
        );
        let mut payload = Dict::new();
        payload.insert(Value::Str("input".to_string()), Value::Dict(input));
        let body =
            // `json.dumps(payload)` raises Python's own `TypeError` for a
            // value it can't serialize, uncaught -- never `RuntimeError`.
            electricity_json::dumps(&Value::Dict(payload), electricity_json::WriteMode::COMPACT)
                .map_err(|e| AdapterError {
                    message: e.to_string(),
                    retry: RetryInfo::not_retryable(),
                    py_class: PyExc::TypeError,
                })?;

        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Authorization".to_string(), format!("Bearer {api_token}")),
            ("Prefer".to_string(), format!("wait={wait}")),
        ];
        let limit = self.reply_limit(call.timeout.as_ref());
        let outcome = run_curl(&url, &headers, Some(&body), &limit)
            .await
            .map_err(transport_failure_error)?;
        let result = interpret_outcome(
            &self.name,
            &outcome,
            target_model,
            &url,
            &api_token,
            wait,
            options,
        );
        self.default_model
            .explain(result, &self.name, model, &outcome.stdout)
    }

    fn call_limit(&self, timeout: Option<&SetTimeout>) -> Option<CallLimit> {
        Some(self.reply_limit(timeout).told())
    }

    fn key_variable(&self) -> Option<&str> {
        Some(&self.api_key_env)
    }

    async fn check(&self) -> CheckResult {
        let mut missing = Vec::new();
        if std::env::var(&self.api_key_env)
            .unwrap_or_default()
            .is_empty()
        {
            missing.push(format!("env:{}", self.api_key_env));
        }
        CheckResult {
            ok: missing.is_empty(),
            missing,
            message: None,
        }
    }
}

/// `adapters/factory.py::_build_replicate`.
pub fn build_replicate(name: &str, cfg: &Value) -> Result<Box<dyn Adapter>, AdapterError> {
    Ok(Box::new(ReplicateAdapter {
        name: name.to_string(),
        base_url: cfg_value_or(cfg, "base_url", "https://api.replicate.com/v1"),
        default_model: default_model(cfg, "replicate"),
        api_key_env: resolve_required_api_key_env(cfg, "REPLICATE_API_TOKEN", name)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    /// `REPLICATE_API_TOKEN` is process environment, shared by every
    /// test in this module (`watsonx.rs`'s own `env_guard`, same
    /// reason).
    fn env_guard() -> &'static Mutex<()> {
        static GUARD: OnceLock<Mutex<()>> = OnceLock::new();
        GUARD.get_or_init(|| Mutex::new(()))
    }

    #[test]
    fn a_model_is_an_owner_and_a_name() {
        for model in ["meta/meta-llama-3-70b-instruct", "a/b.c_d:e", "a/..b"] {
            assert!(is_owner_and_name(model), "{model}");
        }
        for model in [
            "just-a-name",
            "../deployments/me/private",
            "../predictions",
            "me/..",
            "./x",
            "me/x?y",
            "me/x#",
            "me/x/y",
            "me/%2e%2e",
            "me/",
            "/x",
            "me/a b",
            "",
        ] {
            assert!(!is_owner_and_name(model), "{model}");
        }
    }

    #[test]
    fn build_replicate_defaults_base_url_and_model() {
        let adapter = build_replicate("replicate", &Value::None).unwrap();
        assert_eq!(adapter.name(), "replicate");
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // single-threaded tokio test runtime; see env_guard's own doc comment
    async fn generate_fails_like_python_for_a_non_string_base_url_after_earlier_checks() {
        // Python's own `self.base_url.rstrip("/")`
        // runs inside `generate()`, after the API-token check and the
        // `owner/name` model-format check, not at build time.
        let _guard = env_guard().lock().unwrap();
        let mut cfg = Dict::new();
        cfg.insert(Value::Str("base_url".to_string()), Value::from(5i64));
        let adapter = build_replicate("replicate", &Value::Dict(cfg)).unwrap();
        unsafe {
            std::env::set_var("REPLICATE_API_TOKEN", "r8-test");
        }
        let path = electricity_bytecode::EffectPath::root();
        let token = electricity_value::CancellationToken::new();
        let call = CallContext {
            path: &path,
            timeout: Some(5.into()),
            token: &token,
            on_progress: None,
        };
        let err = adapter
            .generate(
                "meta/meta-llama-3-70b-instruct",
                "hi",
                &GenerateOptions::default(),
                &call,
            )
            .await
            .unwrap_err();
        unsafe {
            std::env::remove_var("REPLICATE_API_TOKEN");
        }
        assert_eq!(err.message, "'int' object has no attribute 'rstrip'");
        assert_eq!(err.py_class, PyExc::AttributeError);
    }
}
