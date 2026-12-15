//! A streamed `prompt` attempt's own running `meta.live` figures
//! (`core/prompt.py::_LiveAttemptState`, ported) -- updated from
//! whichever point in the single-threaded executor actually drives a
//! streaming adapter's reader (there is no second OS thread here the
//! way Python's own adapter call has, so no lock is needed at all).

use std::time::Instant;

use electricity_value::{Dict, Value};

use crate::adapter::{DeltaKind, GenerateProgress};
use electricity_tools::secrets::SecretValues;

/// `core/prompt.py::_LIVE_TAIL_CHARS` -- `text_tail`/`thinking_tail` hold
/// this many trailing characters (Unicode scalar values -- `str::chars`
/// never splits a multi-byte character or a surrogate pair, since Rust's
/// `char` is already one Unicode scalar value).
const LIVE_TAIL_CHARS: usize = 400;

/// `core/prompt.py::_LIVE_TAIL_SCRUB_MARGIN` -- bounds the buffer (and so
/// the cost of scrubbing it) regardless of the reply's total length,
/// comfortably larger than any real credential.
const LIVE_TAIL_SCRUB_MARGIN: usize = 4096;
const LIVE_TAIL_BUFFER_CHARS: usize = LIVE_TAIL_CHARS + LIVE_TAIL_SCRUB_MARGIN;

/// The last `n` **characters** of `text` -- never a byte slice, which
/// could land inside a multi-byte UTF-8 sequence.
fn tail_chars(text: &str, n: usize) -> String {
    let count = text.chars().count();
    if count <= n {
        return text.to_string();
    }
    text.chars().skip(count - n).collect()
}

/// `core/prompt.py::_live_tail` -- scrubbed *before* the cut to
/// `LIVE_TAIL_CHARS`, so a secret straddling the cut point never leaves
/// a raw fragment in what's kept.
fn live_tail(buf: &str, secret_values: &SecretValues) -> String {
    let scrubbed = secret_values.scrub_str(buf);
    let cut = tail_chars(&scrubbed, LIVE_TAIL_CHARS);
    secret_values.scrub_live_tail(&cut)
}

fn key(name: &str) -> Value {
    Value::Str(name.to_string())
}

fn now_iso_string() -> String {
    use chrono::SecondsFormat;
    chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false)
}

/// `core/complexity.py::_estimate_tokens` -- ceiling division by 4
/// characters, `0` for an empty string. Kept as its own tiny copy
/// here rather than a shared dependency on the complexity crate: this
/// is the one figure `meta.live.tokens_sent_estimate` needs, and nothing
/// else in this module touches complexity scoring at all.
pub(crate) fn estimate_tokens(text: &str) -> i64 {
    let len = text.chars().count() as i64;
    if len == 0 { 0 } else { (len + 3) / 4 }
}

/// `core/prompt.py::_LiveAttemptState`.
pub(crate) struct LiveAttemptState {
    started_at: String,
    first_token_at: Option<String>,
    first_token_monotonic: Option<Instant>,
    tokens_sent: Option<i64>,
    tokens_received: Option<i64>,
    tokens_received_estimate: i64,
    chars_received: i64,
    /// `"thinking"`/`"writing"`, the kind of the latest delta -- only
    /// ever set from a delta whose adapter distinguishes the two.
    phase: Option<&'static str>,
    thinking_chars: i64,
    text_buf: String,
    thinking_buf: String,
    /// Whether a delta of that kind has arrived at all yet --
    /// `text_tail`/`thinking_tail` are absent (#856's own "a key is
    /// absent when there is nothing to supply") until then, never
    /// present as `""` while the model is still only thinking (or
    /// hasn't started).
    has_text: bool,
    has_thinking: bool,
}

impl LiveAttemptState {
    pub(crate) fn new() -> Self {
        LiveAttemptState {
            started_at: now_iso_string(),
            first_token_at: None,
            first_token_monotonic: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_received_estimate: 0,
            chars_received: 0,
            phase: None,
            thinking_chars: 0,
            text_buf: String::new(),
            thinking_buf: String::new(),
            has_text: false,
            has_thinking: false,
        }
    }

    fn tokens_per_second(&self) -> Option<f64> {
        let first = self.first_token_monotonic?;
        if self.tokens_received_estimate < 2 {
            return None;
        }
        let elapsed = first.elapsed().as_secs_f64();
        if elapsed < 0.5 {
            return None;
        }
        Some(self.tokens_received_estimate as f64 / elapsed)
    }

    pub(crate) fn tokens_received_estimate(&self) -> i64 {
        self.tokens_received_estimate
    }

    pub(crate) fn chars_received(&self) -> i64 {
        self.chars_received
    }

    pub(crate) fn tokens_sent(&self) -> Option<i64> {
        self.tokens_sent
    }

    pub(crate) fn apply(&mut self, progress: &GenerateProgress) {
        if progress.delta_chars > 0 {
            self.chars_received += progress.delta_chars as i64;
            self.tokens_received_estimate += i64::from(progress.delta_count);
            if self.first_token_at.is_none() {
                self.first_token_at = Some(now_iso_string());
                self.first_token_monotonic = Some(Instant::now());
            }
            if progress.kind == Some(DeltaKind::Thinking) {
                self.thinking_chars += progress.delta_chars as i64;
                self.thinking_buf.push_str(&progress.delta_text);
                self.thinking_buf = tail_chars(&self.thinking_buf, LIVE_TAIL_BUFFER_CHARS);
                self.has_thinking = true;
                self.phase = Some("thinking");
            } else {
                self.text_buf.push_str(&progress.delta_text);
                self.text_buf = tail_chars(&self.text_buf, LIVE_TAIL_BUFFER_CHARS);
                self.has_text = true;
                self.phase = Some("writing");
            }
        }
        if let Some(sent) = progress.tokens_sent {
            self.tokens_sent = Some(sent);
        }
        if let Some(received) = progress.tokens_received {
            self.tokens_received = Some(received);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn snapshot(
        &self,
        attempt: u32,
        adapter: &str,
        model: &str,
        streaming: bool,
        tokens_sent_estimate: i64,
        distinguishes_phases: bool,
        secret_values: &SecretValues,
    ) -> Value {
        let mut dict = Dict::new();
        dict.insert(key("v"), Value::from(1i64));
        dict.insert(key("attempt"), Value::from(i64::from(attempt)));
        dict.insert(key("adapter"), Value::Str(adapter.to_string()));
        dict.insert(key("model"), Value::Str(model.to_string()));
        dict.insert(key("started_at"), Value::Str(self.started_at.clone()));
        dict.insert(key("updated_at"), Value::Str(now_iso_string()));
        dict.insert(key("streaming"), Value::Bool(streaming));
        dict.insert(
            key("first_token_at"),
            self.first_token_at
                .clone()
                .map(Value::Str)
                .unwrap_or(Value::None),
        );
        dict.insert(
            key("tokens_sent"),
            self.tokens_sent.map(Value::from).unwrap_or(Value::None),
        );
        dict.insert(
            key("tokens_sent_estimate"),
            Value::from(tokens_sent_estimate),
        );
        dict.insert(
            key("tokens_received"),
            self.tokens_received.map(Value::from).unwrap_or(Value::None),
        );
        dict.insert(
            key("tokens_received_estimate"),
            Value::from(self.tokens_received_estimate),
        );
        dict.insert(key("chars_received"), Value::from(self.chars_received));
        dict.insert(
            key("tokens_per_second"),
            self.tokens_per_second()
                .map(Value::Float)
                .unwrap_or(Value::None),
        );
        if distinguishes_phases {
            dict.insert(
                key("phase"),
                self.phase
                    .map(|p| Value::Str(p.to_string()))
                    .unwrap_or(Value::None),
            );
            dict.insert(key("thinking_chars"), Value::from(self.thinking_chars));
        }
        if streaming && self.has_text {
            dict.insert(
                key("text_tail"),
                Value::Str(live_tail(&self.text_buf, secret_values)),
            );
        }
        if distinguishes_phases && self.has_thinking {
            dict.insert(
                key("thinking_tail"),
                Value::Str(live_tail(&self.thinking_buf, secret_values)),
            );
        }
        Value::Dict(dict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_key_order_matches_core_prompt_py_live_attempt_state() {
        let mut state = LiveAttemptState::new();
        // `text_tail` is absent until there's content (#856) -- apply one
        // delta so this key-order check still covers it.
        state.apply(&GenerateProgress {
            delta_chars: 5,
            delta_count: 1,
            delta_text: "hello".to_string(),
            ..Default::default()
        });
        let secrets = SecretValues::new();
        let snapshot = state.snapshot(0, "ollama", "llama3", true, 4, false, &secrets);
        // Round-tripped through `electricity_json` rather than read
        // straight off the in-memory `Dict` -- this is what `--live-state`
        // and the store's own writer actually see, and `electricity_json`'s
        // reader is the one this crate's own contract (`CLAUDE.md`'s
        // workspace rule against `serde_json`'s `preserve_order`) commits
        // to keeping insertion-ordered.
        let encoded =
            electricity_json::dumps(&snapshot, electricity_json::WriteMode::COMPACT).unwrap();
        let parsed = electricity_json::loads(&encoded).unwrap();
        let Value::Dict(ref dict) = parsed else {
            panic!("snapshot is always a dict");
        };
        let keys: Vec<String> = dict
            .keys()
            .map(|k| match k {
                Value::Str(s) => s.clone(),
                other => panic!("unexpected key {other:?}"),
            })
            .collect();
        assert_eq!(
            keys,
            vec![
                "v",
                "attempt",
                "adapter",
                "model",
                "started_at",
                "updated_at",
                "streaming",
                "first_token_at",
                "tokens_sent",
                "tokens_sent_estimate",
                "tokens_received",
                "tokens_received_estimate",
                "chars_received",
                "tokens_per_second",
                "text_tail",
            ]
        );
    }

    #[test]
    fn a_zero_char_progress_call_sets_tokens_sent_only_and_is_not_a_delta() {
        let mut state = LiveAttemptState::new();
        state.apply(&GenerateProgress {
            delta_chars: 0,
            delta_count: 0,
            tokens_sent: Some(12),
            ..Default::default()
        });
        assert_eq!(state.tokens_sent(), Some(12));
        assert_eq!(state.chars_received(), 0);
        assert_eq!(state.tokens_received_estimate(), 0);
        assert!(state.first_token_at.is_none());
    }

    #[test]
    fn tokens_per_second_is_none_before_two_deltas() {
        let mut state = LiveAttemptState::new();
        state.apply(&GenerateProgress {
            delta_chars: 4,
            delta_count: 1,
            ..Default::default()
        });
        assert_eq!(state.tokens_per_second(), None);
    }

    #[test]
    fn tokens_per_second_is_none_before_500ms_even_with_two_deltas() {
        let mut state = LiveAttemptState::new();
        state.apply(&GenerateProgress {
            delta_chars: 4,
            delta_count: 2,
            ..Default::default()
        });
        assert_eq!(state.tokens_per_second(), None);
    }

    #[test]
    fn phase_and_thinking_fields_absent_when_the_adapter_cannot_tell() {
        let mut state = LiveAttemptState::new();
        state.apply(&GenerateProgress {
            delta_chars: 5,
            delta_count: 1,
            delta_text: "hello".to_string(),
            ..Default::default()
        });
        let secrets = SecretValues::new();
        let snapshot = state.snapshot(0, "ollama", "m", true, 10, false, &secrets);
        let Value::Dict(dict) = &snapshot else {
            panic!("snapshot is always a dict");
        };
        assert!(!dict.contains_key(&key("phase")));
        assert!(!dict.contains_key(&key("thinking_chars")));
        assert!(!dict.contains_key(&key("thinking_tail")));
        assert_eq!(
            dict.get(&key("text_tail")),
            Some(&Value::Str("hello".to_string()))
        );
    }

    #[test]
    fn phase_follows_the_kind_of_the_latest_delta() {
        let mut state = LiveAttemptState::new();
        state.apply(&GenerateProgress {
            delta_chars: 3,
            delta_count: 1,
            delta_text: "hmm".to_string(),
            kind: Some(DeltaKind::Thinking),
            ..Default::default()
        });
        let secrets = SecretValues::new();
        let snapshot = state.snapshot(0, "pi", "m", true, 10, true, &secrets);
        let Value::Dict(dict) = &snapshot else {
            panic!("snapshot is always a dict");
        };
        assert_eq!(
            dict.get(&key("phase")),
            Some(&Value::Str("thinking".to_string()))
        );
        assert_eq!(dict.get(&key("thinking_chars")), Some(&Value::from(3i64)));
        assert_eq!(
            dict.get(&key("thinking_tail")),
            Some(&Value::Str("hmm".to_string()))
        );
        // #856: absent, never "", while the model is still only thinking.
        assert!(!dict.contains_key(&key("text_tail")));

        state.apply(&GenerateProgress {
            delta_chars: 5,
            delta_count: 1,
            delta_text: "hello".to_string(),
            kind: Some(DeltaKind::Text),
            ..Default::default()
        });
        let snapshot2 = state.snapshot(0, "pi", "m", true, 10, true, &secrets);
        let Value::Dict(dict2) = &snapshot2 else {
            panic!("snapshot is always a dict");
        };
        assert_eq!(
            dict2.get(&key("phase")),
            Some(&Value::Str("writing".to_string()))
        );
        assert_eq!(
            dict2.get(&key("text_tail")),
            Some(&Value::Str("hello".to_string()))
        );
    }

    #[test]
    fn text_tail_is_scrubbed_even_when_the_window_starts_inside_a_secret() {
        let mut secrets = SecretValues::new();
        let secret = "sEcReT-VALUE-9f21cab7".to_string();
        secrets.seed("key", &secret);

        let mut state = LiveAttemptState::new();
        let filler = "x".repeat(LIVE_TAIL_CHARS - 10);
        state.apply(&GenerateProgress {
            delta_chars: filler.chars().count(),
            delta_count: 1,
            delta_text: filler,
            ..Default::default()
        });
        state.apply(&GenerateProgress {
            delta_chars: secret.chars().count(),
            delta_count: 1,
            delta_text: secret.clone(),
            ..Default::default()
        });
        state.apply(&GenerateProgress {
            delta_chars: 20,
            delta_count: 1,
            delta_text: "y".repeat(20),
            ..Default::default()
        });
        let snapshot = state.snapshot(0, "ollama", "m", true, 10, false, &secrets);
        let Value::Dict(dict) = &snapshot else {
            panic!("snapshot is always a dict");
        };
        let Some(Value::Str(tail)) = dict.get(&key("text_tail")) else {
            panic!("text_tail is always a string");
        };
        assert!(!tail.contains(&secret));
    }

    #[test]
    fn estimate_tokens_ceiling_divides_by_four_chars() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
    }

    #[test]
    fn estimate_tokens_agrees_with_splits_own_independent_copy() {
        // `core/complexity.py::_estimate_tokens` and `core/split.py::
        // estimate_tokens` are two independent copies of the same ceiling
        // division, by design (this module's own doc comment) -- so are
        // this module's and `crate::split`'s; this pins the two against
        // drifting apart from each other.
        for text in ["", "a", "abcd", "abcde", "\u{65e5}\u{672c}\u{8a9e}\u{8a9e}"] {
            assert_eq!(estimate_tokens(text), crate::split::estimate_tokens(text));
        }
    }
}
