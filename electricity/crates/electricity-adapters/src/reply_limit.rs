//! How long a call to a model may take (issue #1164).
//!
//! A limit that somebody set (a prompt's `timeout_ms`,
//! `runtime.adapters.<name>.timeout_seconds`) is for the whole call.
//! Without one, a streamed reply goes on for as long as something comes, and
//! only silence ends it; a reply that isn't streamed gets a limit in all.
//!
//! `src/circuitry/reply_limit.py` has the same numbers and the same words.

use electricity_config::{SetTimeout, adapter_timeout_setting};
use electricity_tools::agent_cli::{AgentCliLimit, py_format_g};
use electricity_tools::http_client::TimeoutModel;
use electricity_tools::process::SilenceLimit;
use electricity_vm::adapter::CallLimit;
use std::time::Duration;

/// Before the first byte of a streamed reply: a model on this computer may
/// have to be loaded first, and some think without a word.
const FIRST_BYTE_SECONDS: f64 = 600.0;
/// Between two bytes of a streamed reply. A comment or a `ping` counts.
const SILENCE_SECONDS: f64 = 300.0;
/// A reply that isn't streamed, in all.
const WHOLE_REPLY_SECONDS: f64 = 600.0;
/// Between two lines of `pi` or `claude`, and for a whole reply of theirs that isn't streamed. They
/// print nothing while a model thinks without showing it, which can take a quarter of an hour, and
/// they look after the connection to its server themselves.
const AGENT_CLI_SECONDS: f64 = 1800.0;

/// For tests only: `<first byte>,<silence>,<whole reply>` in seconds.
const TEST_LIMITS_ENV: &str = "CIRCUITRY_TEST_REPLY_LIMITS";

/// The limits of one call to *adapter*.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyLimit {
    adapter: String,
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// What somebody set, for the whole call.
    Set(SetTimeout),
    /// This many seconds for the whole call, which nobody set.
    Whole(f64),
    /// Nobody set a limit, and the reply is streamed.
    Silence { first_byte: f64, between: f64 },
}

/// The limits of a call to *adapter*. *timeout* is what somebody set, `None`
/// when nobody did.
pub fn reply_limit(adapter: &str, timeout: Option<&SetTimeout>, streamed: bool) -> ReplyLimit {
    let limits = default_seconds(SILENCE_SECONDS, WHOLE_REPLY_SECONDS);
    limit_of(adapter, timeout, streamed, limits)
}

/// The same for an adapter that runs a coding agent's command.
pub fn agent_cli_reply_limit(
    adapter: &str,
    timeout: Option<&SetTimeout>,
    streamed: bool,
) -> ReplyLimit {
    let limits = default_seconds(AGENT_CLI_SECONDS, AGENT_CLI_SECONDS);
    limit_of(adapter, timeout, streamed, limits)
}

fn limit_of(
    adapter: &str,
    timeout: Option<&SetTimeout>,
    streamed: bool,
    (first_byte, between, whole): (f64, f64, f64),
) -> ReplyLimit {
    let kind = match timeout {
        Some(set) => Kind::Set(set.clone()),
        None if streamed => Kind::Silence {
            first_byte,
            between,
        },
        None => Kind::Whole(whole),
    };
    ReplyLimit {
        adapter: adapter.to_string(),
        kind,
    }
}

impl ReplyLimit {
    #[cfg(test)]
    pub(crate) fn silence(first_byte: f64, between: f64) -> Self {
        ReplyLimit {
            adapter: "test".to_string(),
            kind: Kind::Silence {
                first_byte,
                between,
            },
        }
    }

    /// The seconds that the whole call may take, if that is limited.
    pub fn whole(&self) -> Option<Duration> {
        match &self.kind {
            Kind::Set(set) => Some(Duration::from_secs(u64::from(set.seconds))),
            Kind::Whole(seconds) => Some(duration(*seconds)),
            Kind::Silence { .. } => None,
        }
    }

    /// The same for `meta.live.limit`.
    pub(crate) fn told(&self) -> CallLimit {
        match &self.kind {
            Kind::Set(set) => CallLimit::Whole {
                seconds: f64::from(set.seconds),
                set_by: set.setting.clone(),
            },
            Kind::Whole(seconds) => CallLimit::Whole {
                seconds: *seconds,
                set_by: None,
            },
            Kind::Silence {
                first_byte,
                between,
            } => CallLimit::Silence {
                first_byte: *first_byte,
                between: *between,
            },
        }
    }

    pub(crate) fn timeout_model(&self) -> TimeoutModel {
        match &self.kind {
            Kind::Silence {
                first_byte,
                between,
            } => TimeoutModel::Silence {
                first_byte: duration(*first_byte),
                between: duration(*between),
            },
            _ => TimeoutModel::Total(self.whole().unwrap_or(Duration::MAX)),
        }
    }

    pub(crate) fn agent_cli_limit(&self) -> AgentCliLimit {
        match &self.kind {
            Kind::Set(set) => AgentCliLimit::Whole(f64::from(set.seconds)),
            Kind::Whole(seconds) => AgentCliLimit::Whole(*seconds),
            Kind::Silence {
                first_byte,
                between,
            } => AgentCliLimit::Silence(SilenceLimit {
                first_byte: duration(*first_byte),
                between: duration(*between),
            }),
        }
    }

    /// What the error says when this limit has ended the call;
    /// *before_first_byte* tells the two kinds of silence apart.
    pub fn words(&self, before_first_byte: bool) -> String {
        match &self.kind {
            Kind::Set(set) => {
                let seconds = in_seconds(f64::from(set.seconds));
                match &set.setting {
                    Some(setting) => format!(
                        "the call took longer than the {seconds} of {setting}. \
                         Raise it to wait longer."
                    ),
                    None => format!("the call took longer than its limit of {seconds}."),
                }
            }
            Kind::Whole(seconds) => format!(
                "the reply wasn't complete after {}, the limit for one that isn't streamed. {}",
                in_words(*seconds),
                self.set_another()
            ),
            Kind::Silence { first_byte, .. } if before_first_byte => format!(
                "nothing came for {}. {}",
                in_words(*first_byte),
                self.set_another()
            ),
            Kind::Silence { between, .. } => format!(
                "nothing more came for {}. {}",
                in_words(*between),
                self.set_another()
            ),
        }
    }

    fn set_another(&self) -> String {
        format!(
            "To wait longer, set {}: it limits the whole call instead.",
            adapter_timeout_setting(&self.adapter)
        )
    }
}

fn duration(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}

fn in_seconds(seconds: f64) -> String {
    let plural = if seconds == 1.0 { "" } else { "s" };
    format!("{} second{plural}", py_format_g(seconds))
}

fn in_words(seconds: f64) -> String {
    if seconds >= 120.0 && seconds % 60.0 == 0.0 {
        return format!("{} minutes", seconds / 60.0);
    }
    in_seconds(seconds)
}

/// Before the first byte, between two, and for a whole reply.
fn default_seconds(between: f64, whole: f64) -> (f64, f64, f64) {
    std::env::var(TEST_LIMITS_ENV)
        .ok()
        .and_then(|raw| {
            let mut parts = raw.split(',').map(|part| part.parse().ok());
            Some((parts.next()??, parts.next()??, parts.next()??))
        })
        .unwrap_or((FIRST_BYTE_SECONDS, between, whole))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_that_nobody_set() {
        assert!(matches!(
            reply_limit("x", None, true).timeout_model(),
            TimeoutModel::Silence { first_byte, between }
                if first_byte.as_secs() == 600 && between.as_secs() == 300
        ));
        let whole = reply_limit("x", None, false);
        assert_eq!(whole.whole(), Some(Duration::from_secs(600)));
        assert_eq!(
            whole.words(false),
            "the reply wasn't complete after 10 minutes, the limit for one that isn't streamed. \
             To wait longer, set `runtime.adapters.x.timeout_seconds`: it limits the whole call \
             instead."
        );
    }

    #[test]
    fn a_coding_agent_may_think_for_half_an_hour_without_a_line() {
        let limit = agent_cli_reply_limit("pi", None, true);
        assert!(matches!(
            limit.timeout_model(),
            TimeoutModel::Silence { first_byte, between }
                if first_byte.as_secs() == 600 && between.as_secs() == 1800
        ));
        assert!(
            limit
                .words(false)
                .starts_with("nothing more came for 30 minutes. ")
        );
        let whole = agent_cli_reply_limit("pi", None, false);
        assert_eq!(whole.whole(), Some(Duration::from_secs(1800)));
        let set = agent_cli_reply_limit("pi", Some(&90.into()), true);
        assert_eq!(set.whole(), Some(Duration::from_secs(90)));
    }

    #[test]
    fn a_set_limit_is_for_the_whole_call_also_of_a_stream() {
        let limit = reply_limit("x", Some(&90.into()), true);
        assert_eq!(limit.whole(), Some(Duration::from_secs(90)));
        assert_eq!(
            limit.words(false),
            "the call took longer than its limit of 90 seconds."
        );
    }
}
