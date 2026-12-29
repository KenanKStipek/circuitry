//! What to say to somebody who waits for a model that says nothing (issue
//! #1183): how long it has been silent, what that can mean, and when the call
//! ends by itself. It is news, not an error. osi and the Studio both say it.

use chrono::{DateTime, Utc};

use crate::model::{CallLimit, NodeMeta, PromptLive};

/// So long a model may say nothing before anybody is told.
pub const NEWS_AFTER_S: f64 = 30.0;

/// Adapters whose model runs on the reader's computer unless they were given another address.
const ON_THIS_COMPUTER: [&str; 5] = ["llamacpp", "lmstudio", "ollama", "tgi", "vllm"];

const ROW_TEXT: &str = "nothing for ";

/// Whether *text*, what a running step is doing, says that its model is silent.
pub fn is_row_text(text: &str) -> bool {
    text.starts_with(ROW_TEXT)
}

/// What is known about the wait for a model, whatever the time is.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelWait {
    /// When the model gave its last sign, or was asked, if it has given none.
    pub since: DateTime<Utc>,
    /// The reply comes piece by piece, so that silence says something.
    pub is_streamed: bool,
    /// What there is to say after how long it has been: what the silence can
    /// mean, when the call ends, what would be faster. A sentence each.
    pub about: Vec<String>,
}

impl ModelWait {
    /// `None` for a step that asks no model now, or still waits for its turn.
    /// Whether the step still runs is the caller's to know: one that was
    /// killed can have left its `meta.live` behind.
    pub fn of(node: &NodeMeta) -> Option<Self> {
        let live = node.prompt_live.as_ref()?;
        let waits_for_its_turn = node.meta.get("waiting_for").is_some_and(|v| !v.is_null());
        if waits_for_its_turn {
            return None;
        }
        let has_begun = live.first_token_at.is_some() || live.tokens_sent.is_some();
        let since = match has_begun {
            true => live.updated_at.as_deref(),
            false => live.started_at.as_deref(),
        };
        let since = DateTime::parse_from_rfc3339(since?).ok()?.to_utc();
        let ends = live
            .limit
            .as_ref()
            .map(|limit| ends(live, limit, has_begun));
        let about = match live.streaming {
            true => [Some(meaning(live, has_begun)), ends, hint(live)]
                .into_iter()
                .flatten()
                .collect(),
            false => ends.into_iter().collect(),
        };
        Some(ModelWait {
            since,
            is_streamed: live.streaming,
            about,
        })
    }

    /// The seconds that it has lasted, once that is news. `None` too when the
    /// clock runs backwards.
    fn news_s(&self, now: &str) -> Option<f64> {
        let now = DateTime::parse_from_rfc3339(now).ok()?;
        let waited = now.signed_duration_since(self.since).num_milliseconds() as f64 / 1000.0;
        (waited >= NEWS_AFTER_S).then_some(waited)
    }

    /// `nothing for 2m 10s`, for the step's row.
    pub fn row_text(&self, now: &str) -> Option<String> {
        let silent_s = self.news_s(now).filter(|_| self.is_streamed)?;
        Some(format!("{ROW_TEXT}{}", silence_text(silent_s)))
    }

    /// Everything, for the step's own view. Empty while there is no news.
    pub fn sentences(&self, now: &str) -> Vec<String> {
        let Some(waited_s) = self.news_s(now) else {
            return Vec::new();
        };
        let silent = self.is_streamed.then(|| {
            let time = silence_text(waited_s);
            format!("Nothing has come from the model for {time}.")
        });
        silent.into_iter().chain(self.about.clone()).collect()
    }
}

/// `45s`, `2m 10s`, `1h 05m`: it counts on, so it is never rounded up.
pub fn silence_text(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds:02}s"),
        (hours, minutes, _) => format!("{hours}h {minutes:02}m"),
    }
}

/// The program that the adapter runs, as its own makers write it. `None` for one that asks a server.
fn program(live: &PromptLive) -> Option<&'static str> {
    match live.adapter.as_str() {
        "pi" => Some("pi"),
        "claude_code" => Some("Claude Code"),
        _ => None,
    }
}

fn meaning(live: &PromptLive, has_begun: bool) -> String {
    if let Some(program) = program(live) {
        return format!(
            "{program} prints nothing while a model thinks without showing it. \
             At a high thinking level that can take a quarter of an hour."
        );
    }
    // Ollama's own names for the models that it only passes on: `gpt-oss:120b-cloud`.
    let is_elsewhere = live.model.as_deref().is_some_and(|m| m.ends_with("cloud"));
    if !has_begun && !is_elsewhere && ON_THIS_COMPUTER.contains(&live.adapter.as_str()) {
        return "A model on this computer may still have to be loaded.".to_string();
    }
    "It may be thinking without showing it.".to_string()
}

fn ends(live: &PromptLive, limit: &CallLimit, has_begun: bool) -> String {
    match limit {
        CallLimit::Whole { seconds, set_by } => {
            let by = set_by.as_ref().map(|name| format!(" ({name})"));
            let time = limit_text(*seconds);
            let by = by.unwrap_or_default();
            format!("The call ends by itself {time} after its start{by}.")
        }
        CallLimit::Silence {
            first_byte,
            between,
        } => {
            // A server can have answered without a word of the model's, which
            // the state doesn't tell: from then on the second limit counts.
            // A coding agent's command, whose second one is the longer, always
            // prints a line first.
            let time = match !has_begun && between < first_byte {
                true => span_text(*between, *first_byte),
                false => limit_text(*between),
            };
            // Not the model's sign: a server's `ping` counts for the limit too,
            // so the model can have been silent for longer than that.
            let whose = program(live).unwrap_or(match between > first_byte {
                // A coding agent's under a name that somebody gave it.
                true => "its program",
                false => "the server",
            });
            format!("The call ends by itself after {time} without any sign of life from {whose}.")
        }
    }
}

fn hint(live: &PromptLive) -> Option<String> {
    (live.adapter == "pi").then(|| {
        "A lower thinking level answers sooner: `runtime.adapters.pi.thinking`, \
         or a level behind the model's name, such as `:low`."
            .to_string()
    })
}

/// `30 minutes`, `60 seconds`, as the engines' errors say it.
fn limit_text(seconds: f64) -> String {
    match whole_minutes(seconds) {
        Some(minutes) => format!("{minutes} minutes"),
        None if seconds == 1.0 => "1 second".to_string(),
        None => format!("{seconds} seconds"),
    }
}

/// `5 to 10 minutes`
fn span_text(from: f64, to: f64) -> String {
    match whole_minutes(from).zip(whole_minutes(to)) {
        Some((from, _)) => format!("{from} to {}", limit_text(to)),
        None => format!("{} to {}", limit_text(from), limit_text(to)),
    }
}

fn whole_minutes(seconds: f64) -> Option<f64> {
    (seconds >= 120.0 && seconds % 60.0 == 0.0).then_some(seconds / 60.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const START: &str = "2026-01-01T00:00:00.000000+00:00";
    const SIGN: &str = "2026-01-01T00:01:00.000000+00:00";

    fn at(seconds: u32) -> String {
        let (minutes, seconds) = (seconds / 60, seconds % 60);
        format!("2026-01-01T00:{minutes:02}:{seconds:02}.900000+00:00")
    }

    /// The `meta` of a prompt that *adapter* was asked at [`START`], with *more* in its `live`.
    fn meta(adapter: &str, more: Value) -> Value {
        let mut live = json!({
            "v": 1, "attempt": 0, "adapter": adapter, "model": "m", "started_at": START,
            "updated_at": START, "streaming": true, "first_token_at": null,
            "limit": {"first_byte_s": 600, "silence_s": 300}
        });
        for (key, value) in more.as_object().unwrap() {
            live[key] = value.clone();
        }
        json!({"created_at": START, "completed_at": null, "live": live})
    }

    fn wait(meta: &Value) -> Option<ModelWait> {
        let state = json!({"prime": {"ask": {"value": null, "meta": meta}}});
        let flat = crate::model::flatten_state(&state);
        ModelWait::of(&flat["prime.ask"])
    }

    fn sentences(meta: &Value, seconds: u32) -> Vec<String> {
        wait(meta).unwrap().sentences(&at(seconds))
    }

    #[test]
    fn silence_is_news_after_half_a_minute_and_counts_on() {
        let wait = wait(&meta("openai", json!({}))).unwrap();
        assert_eq!(wait.row_text(&at(29)), None);
        assert!(wait.sentences(&at(29)).is_empty());
        assert_eq!(wait.row_text(&at(30)).unwrap(), "nothing for 30s");
        assert_eq!(wait.row_text(&at(130)).unwrap(), "nothing for 2m 10s");
        assert_eq!(
            wait.sentences(&at(130)),
            [
                "Nothing has come from the model for 2m 10s.",
                "It may be thinking without showing it.",
                "The call ends by itself after 5 to 10 minutes without any sign of life from the server.",
            ]
        );
        assert_eq!(silence_text(3_905.0), "1h 05m");
    }

    #[test]
    fn it_counts_from_the_last_sign_and_the_next_one_ends_it() {
        let begun = json!({"first_token_at": SIGN, "updated_at": SIGN});
        let wait = wait(&meta("ollama", begun)).unwrap();
        assert_eq!(wait.row_text(&at(89)), None);
        assert_eq!(wait.row_text(&at(95)).unwrap(), "nothing for 35s");
        assert_eq!(
            wait.about,
            [
                "It may be thinking without showing it.",
                "The call ends by itself after 5 minutes without any sign of life from the server.",
            ]
        );
        // Anthropic's own count of the prompt comes before any word does.
        let counted = json!({"tokens_sent": 12, "updated_at": SIGN});
        let wait = self::wait(&meta("anthropic", counted)).unwrap();
        assert_eq!(wait.row_text(&at(95)).unwrap(), "nothing for 35s");
    }

    #[test]
    fn a_clock_that_runs_backwards_says_nothing() {
        let begun = json!({"first_token_at": SIGN, "updated_at": SIGN});
        let wait = wait(&meta("ollama", begun)).unwrap();
        assert_eq!(wait.row_text(&at(0)), None);
        assert!(wait.sentences(&at(0)).is_empty());
        assert!(wait.sentences("not a time").is_empty());
    }

    #[test]
    fn a_step_that_waits_for_its_turn_is_not_silent() {
        let mut queued = meta("ollama", json!({}));
        queued["waiting_for"] = json!("group 'gpu'");
        assert_eq!(wait(&queued), None);
        queued["waiting_for"] = Value::Null;
        assert!(wait(&queued).is_some());
        assert_eq!(wait(&json!({"created_at": START})), None);
    }

    #[test]
    fn of_a_reply_in_one_piece_only_the_end_is_said() {
        let limit = json!({"whole_s": 600});
        let whole = meta("ollama", json!({"streaming": false, "limit": limit}));
        assert!(sentences(&whole, 29).is_empty());
        assert_eq!(
            sentences(&whole, 31),
            ["The call ends by itself 10 minutes after its start."]
        );
        assert_eq!(wait(&whole).unwrap().row_text(&at(31)), None);
        let unknown = meta("theirs", json!({"streaming": false, "limit": null}));
        assert!(sentences(&unknown, 31).is_empty());
    }

    #[test]
    fn what_silence_can_mean_depends_on_who_was_asked() {
        let second = |adapter, more| sentences(&meta(adapter, more), 40)[1].clone();
        let loaded = "A model on this computer may still have to be loaded.";
        let thinks = "It may be thinking without showing it.";
        assert_eq!(second("lmstudio", json!({})), loaded);
        assert_eq!(second("ollama", json!({"model": "gpt-oss:120b"})), loaded);
        assert_eq!(
            second("ollama", json!({"model": "gpt-oss:120b-cloud"})),
            thinks
        );
        assert_eq!(second("scripted", json!({"limit": null})), thinks);
        assert_eq!(
            second("claude_code", json!({})),
            "Claude Code prints nothing while a model thinks without showing it. At a high \
             thinking level that can take a quarter of an hour."
        );
    }

    #[test]
    fn pi_has_levels_and_a_long_limit() {
        let limit = json!({"first_byte_s": 600, "silence_s": 1800});
        assert_eq!(
            sentences(&meta("pi", json!({"limit": limit})), 130),
            [
                "Nothing has come from the model for 2m 10s.",
                "pi prints nothing while a model thinks without showing it. At a high thinking \
                 level that can take a quarter of an hour.",
                "The call ends by itself after 30 minutes without any sign of life from pi.",
                "A lower thinking level answers sooner: `runtime.adapters.pi.thinking`, or a \
                 level behind the model's name, such as `:low`.",
            ]
        );
    }

    /// A server that sends a `ping` while its model thinks keeps the call alive.
    #[test]
    fn a_silence_longer_than_the_limit_says_whose_sign_the_limit_waits_for() {
        let before_a_word = meta("anthropic", json!({}));
        assert_eq!(
            sentences(&before_a_word, 720),
            [
                "Nothing has come from the model for 12m 00s.",
                "It may be thinking without showing it.",
                "The call ends by itself after 5 to 10 minutes without any sign of life from the \
                 server.",
            ]
        );
        let begun = json!({"first_token_at": SIGN, "updated_at": SIGN});
        let said = sentences(&meta("anthropic", begun), 60 + 480);
        assert_eq!(said[0], "Nothing has come from the model for 8m 00s.");
        assert_eq!(
            said[2],
            "The call ends by itself after 5 minutes without any sign of life from the server."
        );
        let limit = json!({"first_byte_s": 600, "silence_s": 1800});
        let whose = |adapter| {
            let said = sentences(&meta(adapter, json!({"limit": limit})), 2_400);
            assert_eq!(said[0], "Nothing has come from the model for 40m 00s.");
            let start = "The call ends by itself after 30 minutes without any sign of life from ";
            said[2].strip_prefix(start).unwrap().to_string()
        };
        assert_eq!(whose("pi"), "pi.");
        assert_eq!(whose("claude_code"), "Claude Code.");
        assert_eq!(whose("my_pi"), "its program.");
    }

    #[test]
    fn a_limit_that_somebody_set_has_its_name() {
        let ends = |limit| {
            wait(&meta("openai", json!({"limit": limit})))
                .unwrap()
                .about[1..]
                .to_vec()
        };
        assert_eq!(
            ends(json!({"whole_s": 60, "set_by": "the prompt's `timeout_ms`"})),
            ["The call ends by itself 60 seconds after its start (the prompt's `timeout_ms`)."]
        );
        for unknown in [
            json!(null),
            json!(7),
            json!({"whole_s": "7"}),
            json!({"silence_s": 7}),
        ] {
            assert!(ends(unknown).is_empty());
        }
    }
}
