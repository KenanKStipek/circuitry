//! `runtime.limits`: how long a whole run may work, how many tokens it may use
//! and what it may cost (`core/run_limits.py`, #1170). The config, the document
//! and the options of a run each may set all three, and the smallest counts.

use crate::util::get;
use electricity_value::difflib::get_close_match;
use electricity_value::{Dict, Value};
use std::fmt;
use std::sync::LazyLock;

const SETTING_PATH: &str = "runtime.limits";

/// `_DURATION`.
static DURATION: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\A(?:([0-9]+)h)?(?:([0-9]+)m)?(?:([0-9]+)s)?\z").expect("a fixed pattern")
});

/// Which of the three a limit is on. Its text is its key in `runtime.limits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    Time,
    Tokens,
    CostUsd,
}

const KINDS: [LimitKind; 3] = [LimitKind::Time, LimitKind::Tokens, LimitKind::CostUsd];

impl LimitKind {
    pub fn key(self) -> &'static str {
        match self {
            LimitKind::Time => "time",
            LimitKind::Tokens => "tokens",
            LimitKind::CostUsd => "cost_usd",
        }
    }

    fn option(self) -> &'static str {
        match self {
            LimitKind::Time => "--max-time",
            LimitKind::Tokens => "--max-tokens",
            LimitKind::CostUsd => "--max-cost",
        }
    }

    /// What *value* says, or what it must be.
    fn amount(self, value: &Value) -> Result<f64, &'static str> {
        let (amount, must) = match self {
            LimitKind::Time => (
                value.as_str().and_then(duration_seconds),
                "a duration with its unit, as 90s, 30m, 2h or 1h30m",
            ),
            LimitKind::Tokens => (
                match value {
                    Value::Int(_) => number(value),
                    _ => None,
                },
                "a whole number above 0",
            ),
            LimitKind::CostUsd => (number(value), "a number above 0"),
        };
        amount.filter(|amount| *amount > 0.0).ok_or(must)
    }
}

fn duration_seconds(text: &str) -> Option<f64> {
    let parts = DURATION.captures(text)?;
    let part = |index| {
        parts
            .get(index)
            .map_or(0.0, |digits| digits.as_str().parse::<f64>().unwrap_or(0.0))
    };
    Some(part(1) * 3600.0 + part(2) * 60.0 + part(3))
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Int(_) => value.py_str().parse().ok(),
        Value::Float(number) => Some(*number).filter(|number| number.is_finite()),
        _ => None,
    }
}

/// Who set a limit. Of equal ones the first counts, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitSource {
    Option,
    Document,
    Config,
}

impl LimitSource {
    /// As `effective_settings.sources` has it.
    fn label(self) -> &'static str {
        match self {
            LimitSource::Option => "cli",
            LimitSource::Document => "orchestration",
            LimitSource::Config => "config",
        }
    }

    fn name_of(self, key: &str) -> String {
        match self {
            LimitSource::Option => format!("--max-{key}").replace("cost_usd", "cost"),
            LimitSource::Document => format!("{SETTING_PATH}.{key} of the document"),
            LimitSource::Config => format!("{SETTING_PATH}.{key} of the config"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    pub kind: LimitKind,
    /// Seconds, tokens or dollars.
    pub amount: f64,
    /// As it was written.
    pub written: Value,
    pub source: LimitSource,
}

impl Limit {
    /// Where the value that counts was set, as the run's error says it.
    pub fn place(&self) -> String {
        match self.source {
            LimitSource::Option => self.kind.option().to_string(),
            LimitSource::Document => "the document".to_string(),
            LimitSource::Config => format!("{SETTING_PATH} of the config"),
        }
    }
}

/// The limits of a run, in the order of [`KINDS`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunLimits(Vec<Limit>);

impl RunLimits {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, kind: LimitKind) -> Option<&Limit> {
        self.0.iter().find(|limit| limit.kind == kind)
    }

    /// The limits that count, as `runtime.limits` has them.
    pub fn setting(&self) -> Value {
        let each = self.0.iter();
        Value::Dict(
            each.map(|limit| (Value::from(limit.kind.key()), limit.written.clone()))
                .collect(),
        )
    }

    pub fn sources(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.0.iter().map(|limit| {
            let key = format!("limits.{}", limit.kind.key());
            (key, limit.source.label().to_string())
        })
    }
}

/// `core/document_check.py::near_miss`, for these three keys.
fn meant(key: &str) -> Option<&'static str> {
    let normalized = key.trim().to_lowercase().replace('-', "_");
    let mut known: Vec<String> = KINDS.iter().map(|kind| kind.key().to_string()).collect();
    known.sort();
    let close = get_close_match(&normalized, &known, 0.8)?;
    KINDS
        .iter()
        .map(|kind| kind.key())
        .find(|key| *key == close)
}

/// The limits of a run, or the first thing that is wrong with them. *options*
/// are `--max-time` and the others by their key; *document* and *config* are the
/// two `runtime:` blocks.
pub fn resolve_run_limits(
    options: &Dict,
    document: Option<&Value>,
    config: Option<&Value>,
) -> (RunLimits, Vec<String>) {
    let options = Value::Dict(options.clone());
    let block = |runtime: Option<&Value>| {
        runtime
            .and_then(Value::as_dict)
            .and_then(|runtime| get(runtime, "limits"))
            .cloned()
    };
    let places = [
        (LimitSource::Option, Some(options)),
        (LimitSource::Document, block(document)),
        (LimitSource::Config, block(config)),
    ];
    let mut found: Vec<Limit> = Vec::new();
    let mut errors = Vec::new();
    for (source, block) in places {
        let block = match block {
            None | Some(Value::None) => continue,
            Some(block) => block,
        };
        let Some(block) = block.as_dict() else {
            let whose = match source {
                LimitSource::Document => "the document",
                _ => "the config",
            };
            errors.push(format!(
                "{SETTING_PATH} of {whose} must be an object, got {}.",
                block.py_repr()
            ));
            continue;
        };
        for (key, value) in block {
            let key = key.py_str();
            let Some(kind) = KINDS.into_iter().find(|kind| kind.key() == key) else {
                let hint = meant(&key)
                    .map(|key| format!(" Did you mean '{key}'?"))
                    .unwrap_or_default();
                errors.push(format!(
                    "{} isn't a limit; the limits are {}.{hint}",
                    source.name_of(&key),
                    KINDS.map(LimitKind::key).join(", ")
                ));
                continue;
            };
            if matches!(value, Value::None) {
                continue;
            }
            match kind.amount(value) {
                Ok(amount) => found.push(Limit {
                    kind,
                    amount,
                    written: value.clone(),
                    source,
                }),
                Err(must) => errors.push(format!(
                    "{} must be {must}, got {}.",
                    source.name_of(&key),
                    value.py_repr()
                )),
            }
        }
    }
    // `min_by` keeps the first of equal ones.
    let smallest = KINDS.into_iter().filter_map(|kind| {
        let of_kind = found.iter().filter(|limit| limit.kind == kind);
        of_kind
            .min_by(|a, b| a.amount.total_cmp(&b.amount))
            .cloned()
    });
    (RunLimits(smallest.collect()), errors)
}

/// `f"{number:,}"` for a whole number.
pub fn with_thousands(digits: &str) -> String {
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `_dollars`: cents, and as many more digits as it takes to say something.
pub struct Dollars(pub f64);

impl fmt::Display for Dollars {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = |digits: usize| format!("{:.digits$}", self.0);
        let short = text(4);
        let says_something = short.chars().any(|c| c.is_ascii_digit() && c != '0');
        let text = if says_something { short } else { text(10) };
        let (whole, rest) = text.split_once('.').unwrap_or((&text, ""));
        let rest = rest.trim_end_matches('0');
        write!(f, "${}.{rest:0<2}", with_thousands(whole))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dollars_say_something_of_every_amount() {
        for (amount, text) in [
            (2.0, "$2.00"),
            (2.07, "$2.07"),
            (0.125, "$0.125"),
            (1234.5, "$1,234.50"),
            (0.00002, "$0.00002"),
            (0.0, "$0.00"),
        ] {
            assert_eq!(Dollars(amount).to_string(), text);
        }
    }

    #[test]
    fn thousands_are_set_apart() {
        for (digits, text) in [("7", "7"), ("999", "999"), ("203512", "203,512")] {
            assert_eq!(with_thousands(digits), text);
        }
    }
}
