//! A streamed `prompt` attempt's own running `meta.live` figures
//! (`core/prompt.py::_LiveAttemptState`, ported) -- updated from
//! whichever point in the single-threaded executor actually drives a
//! streaming adapter's reader (there is no second OS thread here the
//! way Python's own adapter call has, so no lock is needed at all).

use std::time::{Duration, Instant};

use electricity_value::{Dict, Value};

use crate::adapter::{CallLimit, DeltaKind, GenerateProgress};

/// `core/prompt.py::_LIVE_TAIL_CHARS` -- `text_tail`/`thinking_tail` hold
/// this many trailing characters (Unicode scalar values -- `str::chars`
/// never splits a multi-byte character or a surrogate pair, since Rust's
/// `char` is already one Unicode scalar value). Live-only: gone with the
/// rest of `meta.live` once the attempt ends, never written to
/// `--events`, `--out` or a log -- otherwise the reply exactly as it
/// arrives, the same as the final value is.
const LIVE_TAIL_CHARS: usize = 400;

/// The last `n` **characters** of `text` -- never a byte slice, which
/// could land inside a multi-byte UTF-8 sequence.
fn tail_chars(text: &str, n: usize) -> String {
    let count = text.chars().count();
    if count <= n {
        return text.to_string();
    }
    text.chars().skip(count - n).collect()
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
    /// What ends this attempt's call when it takes too long, if the adapter says.
    limit: Option<CallLimit>,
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
    /// When the current unbroken run of `phase` began -- same clock and
    /// format as `first_token_at`; the two are equal in the first phase.
    phase_started_at: Option<String>,
    phase_started_monotonic: Option<Instant>,
    /// Time spent in thinking phases that have *ended* -- each from its
    /// first thinking delta to the first delta of the other kind, kept
    /// unrounded so a run with many think/write switches doesn't drift
    /// from the sum of the published `phase_started_at` differences.
    /// Converted to whole milliseconds only in `snapshot`. `Duration::ZERO`
    /// while the first thinking phase is still running.
    thinking_duration: Duration,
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
    pub(crate) fn new(limit: Option<CallLimit>) -> Self {
        LiveAttemptState {
            limit,
            started_at: now_iso_string(),
            first_token_at: None,
            first_token_monotonic: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_received_estimate: 0,
            chars_received: 0,
            phase: None,
            phase_started_at: None,
            phase_started_monotonic: None,
            thinking_duration: Duration::ZERO,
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
        self.apply_at(progress, Instant::now(), now_iso_string());
    }

    /// `apply`'s own body, taking the current instant/timestamp as
    /// parameters so a test can control the clock precisely -- the same
    /// reason `tools/clock.rs::ClockPlugin::execute` takes *now* as a
    /// parameter.
    fn apply_at(&mut self, progress: &GenerateProgress, now_monotonic: Instant, now_iso: String) {
        if progress.delta_chars > 0 {
            self.chars_received += progress.delta_chars as i64;
            self.tokens_received_estimate += i64::from(progress.delta_count);
            if self.first_token_at.is_none() {
                self.first_token_at = Some(now_iso.clone());
                self.first_token_monotonic = Some(now_monotonic);
            }
            let kind = if progress.kind == Some(DeltaKind::Thinking) {
                "thinking"
            } else {
                "writing"
            };
            if self.phase != Some(kind) {
                if let (Some("thinking"), Some(started)) =
                    (self.phase, self.phase_started_monotonic)
                {
                    self.thinking_duration += now_monotonic - started;
                }
                self.phase_started_at = Some(now_iso);
                self.phase_started_monotonic = Some(now_monotonic);
                self.phase = Some(kind);
            }
            if progress.kind == Some(DeltaKind::Thinking) {
                self.thinking_chars += progress.delta_chars as i64;
                self.thinking_buf.push_str(&progress.delta_text);
                self.thinking_buf = tail_chars(&self.thinking_buf, LIVE_TAIL_CHARS);
                self.has_thinking = true;
            } else {
                self.text_buf.push_str(&progress.delta_text);
                self.text_buf = tail_chars(&self.text_buf, LIVE_TAIL_CHARS);
                self.has_text = true;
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
    ) -> Value {
        let mut dict = Dict::new();
        dict.insert(key("v"), Value::from(1i64));
        dict.insert(key("attempt"), Value::from(i64::from(attempt)));
        dict.insert(key("adapter"), Value::Str(adapter.to_string()));
        dict.insert(key("model"), Value::Str(model.to_string()));
        dict.insert(key("started_at"), Value::Str(self.started_at.clone()));
        dict.insert(key("updated_at"), Value::Str(now_iso_string()));
        dict.insert(key("streaming"), Value::Bool(streaming));
        if let Some(limit) = &self.limit {
            dict.insert(key("limit"), limit.as_live());
        }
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
        // Each absent until there is something to say (#856, #882): `phase`/
        // `phase_started_at` until the first delta of either kind,
        // `thinking_chars`/`thinking_ms`/`thinking_tail` until the first
        // thinking delta, `text_tail` until the first text delta. None of
        // these ever appears with `stream: false`.
        if streaming && distinguishes_phases {
            if let Some(phase) = self.phase {
                dict.insert(key("phase"), Value::Str(phase.to_string()));
                dict.insert(
                    key("phase_started_at"),
                    self.phase_started_at
                        .clone()
                        .map(Value::Str)
                        .unwrap_or(Value::None),
                );
            }
        }
        if streaming && distinguishes_phases && self.has_thinking {
            dict.insert(key("thinking_chars"), Value::from(self.thinking_chars));
            dict.insert(
                key("thinking_ms"),
                Value::from(self.thinking_duration.as_millis() as i64),
            );
        }
        if streaming && self.has_text {
            dict.insert(key("text_tail"), Value::Str(self.text_buf.clone()));
        }
        if streaming && distinguishes_phases && self.has_thinking {
            dict.insert(key("thinking_tail"), Value::Str(self.thinking_buf.clone()));
        }
        Value::Dict(dict)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn snapshot_key_order_matches_core_prompt_py_live_attempt_state() {
        let mut state = LiveAttemptState::new(None);
        // `text_tail` is absent until there's content (#856) -- apply one
        // delta so this key-order check still covers it.
        state.apply(&GenerateProgress {
            delta_chars: 5,
            delta_count: 1,
            delta_text: "hello".to_string(),
            ..Default::default()
        });
        let snapshot = state.snapshot(0, "ollama", "llama3", true, 4, false);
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
        let mut state = LiveAttemptState::new(None);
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
        let mut state = LiveAttemptState::new(None);
        state.apply(&GenerateProgress {
            delta_chars: 4,
            delta_count: 1,
            ..Default::default()
        });
        assert_eq!(state.tokens_per_second(), None);
    }

    #[test]
    fn tokens_per_second_is_none_before_500ms_even_with_two_deltas() {
        let mut state = LiveAttemptState::new(None);
        state.apply(&GenerateProgress {
            delta_chars: 4,
            delta_count: 2,
            ..Default::default()
        });
        assert_eq!(state.tokens_per_second(), None);
    }

    #[test]
    fn phase_and_thinking_fields_absent_when_the_adapter_cannot_tell() {
        let mut state = LiveAttemptState::new(None);
        state.apply(&GenerateProgress {
            delta_chars: 5,
            delta_count: 1,
            delta_text: "hello".to_string(),
            ..Default::default()
        });
        let snapshot = state.snapshot(0, "ollama", "m", true, 10, false);
        let Value::Dict(dict) = &snapshot else {
            panic!("snapshot is always a dict");
        };
        assert!(!dict.contains_key(&key("phase")));
        assert!(!dict.contains_key(&key("phase_started_at")));
        assert!(!dict.contains_key(&key("thinking_chars")));
        assert!(!dict.contains_key(&key("thinking_ms")));
        assert!(!dict.contains_key(&key("thinking_tail")));
        assert_eq!(
            dict.get(&key("text_tail")),
            Some(&Value::Str("hello".to_string()))
        );
    }

    #[test]
    fn phase_and_tail_fields_absent_until_there_is_content() {
        let mut state = LiveAttemptState::new(None);
        let snapshot = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snapshot else {
            panic!("snapshot is always a dict");
        };
        assert!(!dict.contains_key(&key("phase")));
        assert!(!dict.contains_key(&key("phase_started_at")));
        assert!(!dict.contains_key(&key("thinking_chars")));
        assert!(!dict.contains_key(&key("thinking_ms")));
        assert!(!dict.contains_key(&key("text_tail")));
        assert!(!dict.contains_key(&key("thinking_tail")));

        state.apply(&GenerateProgress {
            delta_chars: 3,
            delta_count: 1,
            delta_text: "hmm".to_string(),
            kind: Some(DeltaKind::Thinking),
            ..Default::default()
        });
        let snapshot = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snapshot else {
            panic!("snapshot is always a dict");
        };
        assert_eq!(
            dict.get(&key("phase")),
            Some(&Value::Str("thinking".to_string()))
        );
        assert_eq!(
            dict.get(&key("phase_started_at")),
            dict.get(&key("first_token_at"))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(0i64)));
        assert_eq!(
            dict.get(&key("thinking_tail")),
            Some(&Value::Str("hmm".to_string()))
        );
        assert!(!dict.contains_key(&key("text_tail")));
    }

    #[test]
    fn phase_follows_the_kind_of_the_latest_delta() {
        let mut state = LiveAttemptState::new(None);
        state.apply(&GenerateProgress {
            delta_chars: 3,
            delta_count: 1,
            delta_text: "hmm".to_string(),
            kind: Some(DeltaKind::Thinking),
            ..Default::default()
        });
        let snapshot = state.snapshot(0, "pi", "m", true, 10, true);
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
        let snapshot2 = state.snapshot(0, "pi", "m", true, 10, true);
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
    fn phase_started_at_and_thinking_ms_through_six_deltas() {
        // thinking, thinking, text, text, thinking, text, one second
        // apart -- `phase_started_at` moves at the 3rd, 5th and 6th
        // delta (the kind changes there); `thinking_ms` is 0 while the
        // first thinking stretch is still open, then that stretch's
        // length once it ends, then both stretches' lengths once the
        // second one ends too.
        let mut state = LiveAttemptState::new(None);
        let base = Instant::now();

        let delta = |kind: DeltaKind, text: &str| GenerateProgress {
            delta_chars: text.chars().count(),
            delta_count: 1,
            delta_text: text.to_string(),
            kind: Some(kind),
            ..Default::default()
        };

        state.apply_at(&delta(DeltaKind::Thinking, "a"), base, "t=0".to_string());
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=0".to_string()))
        );
        assert_eq!(
            dict.get(&key("phase_started_at")),
            dict.get(&key("first_token_at"))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(0i64)));

        state.apply_at(
            &delta(DeltaKind::Thinking, "b"),
            base + Duration::from_secs(1),
            "t=1".to_string(),
        );
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=0".to_string()))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(0i64)));

        state.apply_at(
            &delta(DeltaKind::Text, "c"),
            base + Duration::from_secs(2),
            "t=2".to_string(),
        );
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=2".to_string()))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(2000i64)));

        state.apply_at(
            &delta(DeltaKind::Text, "d"),
            base + Duration::from_secs(3),
            "t=3".to_string(),
        );
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=2".to_string()))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(2000i64)));

        state.apply_at(
            &delta(DeltaKind::Thinking, "e"),
            base + Duration::from_secs(4),
            "t=4".to_string(),
        );
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=4".to_string()))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(2000i64)));

        state.apply_at(
            &delta(DeltaKind::Text, "f"),
            base + Duration::from_secs(5),
            "t=5".to_string(),
        );
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=5".to_string()))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(3000i64)));
    }

    #[test]
    fn text_only_phase_started_at_equals_first_token_at_with_no_thinking_ms() {
        let mut state = LiveAttemptState::new(None);
        let now = Instant::now();
        state.apply_at(
            &GenerateProgress {
                delta_chars: 5,
                delta_count: 1,
                delta_text: "hello".to_string(),
                kind: Some(DeltaKind::Text),
                ..Default::default()
            },
            now,
            "t=7".to_string(),
        );
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase")),
            Some(&Value::Str("writing".to_string()))
        );
        assert_eq!(
            dict.get(&key("phase_started_at")),
            dict.get(&key("first_token_at"))
        );
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=7".to_string()))
        );
        assert!(!dict.contains_key(&key("thinking_chars")));
        assert!(!dict.contains_key(&key("thinking_ms")));
    }

    #[test]
    fn thinking_ms_does_not_lose_sub_millisecond_stretches_to_separate_rounding() {
        // Three thinking stretches of 0.4ms each, 1.2ms in total: flooring
        // each stretch on its own before adding it in would floor every
        // one of them to 0 and lose the lot. Kept unrounded until
        // `snapshot` floors the running total instead, so all 1.2ms
        // survive as 1ms.
        let mut state = LiveAttemptState::new(None);
        let base = Instant::now();
        let kinds = [
            DeltaKind::Thinking,
            DeltaKind::Text,
            DeltaKind::Thinking,
            DeltaKind::Text,
            DeltaKind::Thinking,
            DeltaKind::Text,
        ];
        for (i, kind) in kinds.into_iter().enumerate() {
            state.apply_at(
                &GenerateProgress {
                    delta_chars: 1,
                    delta_count: 1,
                    delta_text: "x".to_string(),
                    kind: Some(kind),
                    ..Default::default()
                },
                base + Duration::from_micros(400 * i as u64),
                format!("t={i}"),
            );
        }
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(1i64)));
    }

    #[test]
    fn thinking_only_has_no_ended_stretch_yet() {
        let mut state = LiveAttemptState::new(None);
        let now = Instant::now();
        state.apply_at(
            &GenerateProgress {
                delta_chars: 3,
                delta_count: 1,
                delta_text: "hmm".to_string(),
                kind: Some(DeltaKind::Thinking),
                ..Default::default()
            },
            now,
            "t=9".to_string(),
        );
        let snap = state.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase")),
            Some(&Value::Str("thinking".to_string()))
        );
        assert_eq!(
            dict.get(&key("phase_started_at")),
            dict.get(&key("first_token_at"))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(0i64)));
    }

    #[test]
    fn a_retry_attempt_starts_the_phase_clock_over() {
        // Pins that a fresh `LiveAttemptState` starts with neither key
        // set, regardless of what an earlier attempt's state held -- not
        // that a retry actually constructs a fresh one, which is
        // `exec/prompt.rs`'s own retry loop's doing, not this struct's.
        let mut first = LiveAttemptState::new(None);
        let base = Instant::now();
        first.apply_at(
            &GenerateProgress {
                delta_chars: 3,
                delta_count: 1,
                delta_text: "hmm".to_string(),
                kind: Some(DeltaKind::Thinking),
                ..Default::default()
            },
            base + Duration::from_secs(5),
            "t=5".to_string(),
        );
        first.apply_at(
            &GenerateProgress {
                delta_chars: 3,
                delta_count: 1,
                delta_text: "bye".to_string(),
                kind: Some(DeltaKind::Text),
                ..Default::default()
            },
            base + Duration::from_secs(10),
            "t=10".to_string(),
        );

        let mut second = LiveAttemptState::new(None);
        second.apply_at(
            &GenerateProgress {
                delta_chars: 3,
                delta_count: 1,
                delta_text: "new".to_string(),
                kind: Some(DeltaKind::Thinking),
                ..Default::default()
            },
            base + Duration::from_secs(100),
            "t=100".to_string(),
        );
        let snap = second.snapshot(0, "pi", "m", true, 10, true);
        let Value::Dict(dict) = &snap else {
            panic!("dict")
        };
        assert_eq!(
            dict.get(&key("phase_started_at")),
            dict.get(&key("first_token_at"))
        );
        assert_eq!(
            dict.get(&key("phase_started_at")),
            Some(&Value::Str("t=100".to_string()))
        );
        assert_eq!(dict.get(&key("thinking_ms")), Some(&Value::from(0i64)));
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
