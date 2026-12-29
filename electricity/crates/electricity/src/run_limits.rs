//! Whether a run has reached one of its limits (`core/run_limits.py::LimitWatch`,
//! #1170). It stops through its token then, as after a signal.

use electricity_ask::PausedTime;
use electricity_config::run_limits::{Dollars, LimitKind, RunLimits, with_thousands};
use electricity_value::RunLimit;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// What a run has used so far, from its totals.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Spent {
    pub steps: u64,
    pub tokens: i64,
    pub cost_usd: f64,
}

#[derive(Debug)]
pub(crate) struct LimitWatch {
    limits: RunLimits,
    /// Where `wall_time_s` begins.
    started: Instant,
    paused: Arc<PausedTime>,
    spent: Mutex<Spent>,
    /// The first limit that was reached, and what the run says then.
    reached: OnceLock<(LimitKind, String)>,
}

impl LimitWatch {
    pub(crate) fn new(limits: RunLimits, started: Instant, paused: Arc<PausedTime>) -> Self {
        LimitWatch {
            limits,
            started,
            paused,
            spent: Mutex::default(),
            reached: OnceLock::new(),
        }
    }

    /// How long the run has worked. What doesn't count is taken off here.
    fn worked(&self) -> Duration {
        let paused = self.paused.so_far();
        self.started.elapsed().saturating_sub(paused)
    }

    pub(crate) fn reached(&self) -> Option<LimitKind> {
        self.reached.get().map(|(kind, _)| *kind)
    }

    /// Called once a step is in the totals. True if it has taken the run to a
    /// limit: what waits has to be woken then.
    pub(crate) fn after_step(&self, spent: Spent) -> bool {
        *self.spent.lock().unwrap_or_else(PoisonError::into_inner) = spent;
        let is_over = |kind, used: f64| {
            let limit = self.limits.get(kind);
            limit.is_some_and(|limit| used >= limit.amount)
        };
        let kind = if is_over(LimitKind::Tokens, spent.tokens as f64) {
            LimitKind::Tokens
        } else if is_over(LimitKind::CostUsd, spent.cost_usd) {
            LimitKind::CostUsd
        } else {
            return false;
        };
        self.reach(kind);
        true
    }

    fn reach(&self, kind: LimitKind) {
        self.reached.get_or_init(|| (kind, self.error_of(kind)));
    }

    fn error_of(&self, kind: LimitKind) -> String {
        let limit = self.limits.get(kind).expect("the limit that was reached");
        let spent = *self.spent.lock().unwrap_or_else(PoisonError::into_inner);
        let place = limit.place();
        let what = match kind {
            LimitKind::Time => format!("{} of time ({place})", limit.written.py_str()),
            LimitKind::Tokens => format!(
                "{} tokens ({place}); it had used {}",
                with_thousands(&limit.written.py_str()),
                with_thousands(&spent.tokens.to_string())
            ),
            LimitKind::CostUsd => format!(
                "{} of cost ({place}); it had cost {}",
                Dollars(limit.amount),
                Dollars(spent.cost_usd)
            ),
        };
        let steps = match spent.steps {
            0 => "No step".to_string(),
            1 => "1 step".to_string(),
            steps => format!("{} steps", with_thousands(&steps.to_string())),
        };
        format!(
            "The run reached its limit: {what}. {steps} had run. \
             Go on with --resume and a higher limit."
        )
    }
}

impl RunLimit for LimitWatch {
    fn error(&self) -> Option<String> {
        if self.reached.get().is_none() && self.remaining() == Some(Duration::ZERO) {
            self.reach(LimitKind::Time);
        }
        self.reached.get().map(|(_, error)| error.clone())
    }

    fn remaining(&self) -> Option<Duration> {
        let limit = self.limits.get(LimitKind::Time)?;
        let allowed = Duration::try_from_secs_f64(limit.amount).unwrap_or(Duration::MAX);
        Some(allowed.saturating_sub(self.worked()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_config::run_limits::resolve_run_limits;
    use electricity_value::{Dict, Value};

    fn watch(limits: &[(&str, Value)], worked: Duration) -> LimitWatch {
        let options: Dict = limits
            .iter()
            .map(|(key, value)| (Value::from(*key), value.clone()))
            .collect();
        let (limits, errors) = resolve_run_limits(&options, None, None);
        assert_eq!(errors, Vec::<String>::new());
        let started = Instant::now()
            .checked_sub(worked)
            .expect("the computer has run this long");
        LimitWatch::new(limits, started, Arc::default())
    }

    #[test]
    fn the_time_is_over_once_the_run_has_worked_that_long() {
        let early = watch(&[("time", Value::from("30m"))], Duration::from_secs(5));
        assert_eq!((early.error(), early.reached()), (None, None));
        assert!(early.remaining().unwrap() <= Duration::from_secs(1795));

        let late = watch(&[("time", Value::from("2s"))], Duration::from_secs(2));
        late.after_step(Spent {
            steps: 1,
            ..Spent::default()
        });
        assert_eq!(
            late.error().as_deref(),
            Some(
                "The run reached its limit: 2s of time (--max-time). 1 step had run. \
                 Go on with --resume and a higher limit."
            )
        );
        assert_eq!(late.reached(), Some(LimitKind::Time));
    }

    #[test]
    fn the_first_limit_that_is_reached_stays() {
        let watch = watch(
            &[
                ("tokens", Value::from(200_000_i64)),
                ("cost_usd", Value::from(1_i64)),
            ],
            Duration::ZERO,
        );
        let mut spent = Spent {
            steps: 1200,
            tokens: 199_999,
            cost_usd: 0.5,
        };
        assert!(!watch.after_step(spent));
        spent.tokens = 203_512;
        spent.cost_usd = 9.0;
        assert!(watch.after_step(spent));
        spent.steps += 1;
        assert!(watch.after_step(spent));
        assert_eq!(watch.reached(), Some(LimitKind::Tokens));
        assert_eq!(
            watch.error().as_deref(),
            Some(
                "The run reached its limit: 200,000 tokens (--max-tokens); it had used 203,512. \
                 1,200 steps had run. Go on with --resume and a higher limit."
            )
        );
        assert_eq!(watch.remaining(), None);
    }
}
