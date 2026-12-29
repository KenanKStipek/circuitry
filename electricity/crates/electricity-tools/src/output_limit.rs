//! `core/output_limit.py`: how much one tool step may bring back
//! (`max_output_mb`, issue #1093). Python hands the limit to what runs inside
//! the step through a context variable; here [`crate::ToolCall::output_limit`]
//! and [`crate::process::RunOpts::output_limit`] carry it.

use crate::{ErrorCause, PyExc, ToolError};
use electricity_value::{Dict, Value, pycompat::py_strip};

pub const MAX_OUTPUT_MB: &str = "max_output_mb";
const DEFAULT_MAX_OUTPUT_MB: i64 = 10;
const BYTES_PER_MB: f64 = 1024.0 * 1024.0;

/// The limit of one step, as it was written, and the setting that raises it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLimit {
    pub max_bytes: usize,
    text: String,
    raised_with: String,
}

/// What a program had printed when it was stopped at the limit, the stream
/// that went over cut there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printed {
    pub stdout: String,
    pub stderr: String,
    pub stdout_was_cut: bool,
    limit: String,
}

impl Printed {
    /// `(meta.stdout, meta.stderr)` of the failed step, with a sign where the
    /// one was cut.
    pub fn recorded(&self, scrub: impl Fn(&str) -> String) -> (String, String) {
        let mut stdout = scrub(&self.stdout);
        let mut stderr = scrub(&self.stderr);
        let cut = if self.stdout_was_cut {
            &mut stdout
        } else {
            &mut stderr
        };
        cut.push_str(&format!("\n[cut here: more than {} came]", self.limit));
        (stdout, stderr)
    }
}

impl OutputLimit {
    fn exceeded(&self, what: &str, ending: &str, printed: Option<Printed>) -> ToolError {
        ToolError {
            py_class: PyExc::RuntimeError,
            message: format!(
                "{what} more than {}, the limit for one step{ending}. Bring back less, or raise \
                 the limit with {}.",
                self.text, self.raised_with
            ),
            cause: ErrorCause::OutputLimit(printed),
        }
    }

    /// The error for a body or a file of more than the limit, whose size is
    /// *declared* where it was known before it was read.
    pub fn exceeded_by(&self, what: &str, declared: Option<u64>) -> ToolError {
        let what = match declared {
            Some(bytes) => format!("{what} has {bytes} bytes,"),
            None => format!("{what} has"),
        };
        self.exceeded(&what, "", None)
    }

    /// The error for *binary*, stopped with this much read of its two streams,
    /// or `None` while neither is over the limit.
    pub(crate) fn exceeded_by_program(
        &self,
        binary: &str,
        stdout: &[u8],
        stderr: &[u8],
    ) -> Option<ToolError> {
        let stdout_was_cut = stdout.len() > self.max_bytes;
        if !stdout_was_cut && stderr.len() <= self.max_bytes {
            return None;
        }
        let so_far =
            |bytes: &[u8]| crate::process::decode_so_far(&bytes[..bytes.len().min(self.max_bytes)]);
        let printed = Printed {
            stdout: so_far(stdout),
            stderr: so_far(stderr),
            stdout_was_cut,
            limit: self.text.clone(),
        };
        let what = format!(
            "the {} of {} has",
            if stdout_was_cut { "stdout" } else { "stderr" },
            Value::Str(binary.to_string()).py_repr()
        );
        Some(self.exceeded(&what, ", and it was stopped", Some(printed)))
    }
}

/// `_megabytes`: *value* as megabytes and as the text the errors use.
fn megabytes(value: &Value, place: &str) -> Result<(f64, String), ToolError> {
    let number = match value {
        Value::Str(text) => number_of_text(py_strip(text)),
        Value::Int(number) => Some((number.to_f64(), value.py_str())),
        Value::Float(number) if number.is_finite() => Some((*number, float_text(*number))),
        _ => None,
    };
    number.filter(|(mb, _)| *mb > 0.0).ok_or_else(|| ToolError {
        py_class: PyExc::ValueError,
        message: format!(
            "{place} must be a number of megabytes over 0, got {}.",
            value.py_repr()
        ),
        // Never tried again: it would be the same.
        cause: ErrorCause::OutputLimit(None),
    })
}

/// A number a template rendered: digits, with or without a fraction.
fn number_of_text(text: &str) -> Option<(f64, String)> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let mb: f64 = match text.split_once('.') {
        Some((whole, fraction)) if digits(whole) && digits(fraction) => text.parse().ok()?,
        None if digits(text) => {
            let whole = text.trim_start_matches('0');
            return Some((text.parse().ok()?, whole.to_string()));
        }
        _ => return None,
    };
    mb.is_finite().then(|| (mb, float_text(mb)))
}

fn float_text(mb: f64) -> String {
    if mb.fract() == 0.0 {
        format!("{mb:.0}")
    } else {
        Value::Float(mb).py_repr()
    }
}

fn setting<'a>(dict: Option<&'a Dict>, key: &str) -> Option<&'a Value> {
    dict?
        .get(&Value::Str(key.to_string()))
        .filter(|value| !value.is_none())
}

/// `resolve_output_limit`: the limit of a step of tool *provider*. The
/// *params* of a *limited* document may lower what the config says, never
/// raise it.
pub fn resolve_output_limit(
    params: &Value,
    provider: &str,
    runtime_config: &Value,
    limited: bool,
) -> Result<OutputLimit, ToolError> {
    let plugins = setting(runtime_config.as_dict(), "plugins").and_then(Value::as_dict);
    let of_tool = setting(plugins, provider).and_then(Value::as_dict);
    let configured = if let Some(value) = setting(of_tool, MAX_OUTPUT_MB) {
        megabytes(
            value,
            &format!("runtime.plugins.{provider}.{MAX_OUTPUT_MB}"),
        )?
    } else if let Some(value) = setting(plugins, MAX_OUTPUT_MB) {
        megabytes(value, &format!("runtime.plugins.{MAX_OUTPUT_MB}"))?
    } else {
        (
            DEFAULT_MAX_OUTPUT_MB as f64,
            DEFAULT_MAX_OUTPUT_MB.to_string(),
        )
    };
    let own = match setting(params.as_dict(), MAX_OUTPUT_MB) {
        Some(value) => megabytes(value, &format!("params.{MAX_OUTPUT_MB}"))?,
        None => configured.clone(),
    };
    let ((mb, text), raised_with) = if limited && own.0 >= configured.0 {
        (
            configured,
            format!("runtime.plugins.{provider}.{MAX_OUTPUT_MB} in the config"),
        )
    } else {
        (own, format!("params.{MAX_OUTPUT_MB}"))
    };
    Ok(OutputLimit {
        // A cast of a number too large for it gives the largest there is.
        max_bytes: ((mb * BYTES_PER_MB) as usize).max(1),
        text: format!("{text} MB"),
        raised_with,
    })
}

/// `read_file_limited`: the bytes of the file at *path*, *shown* in the error.
pub(crate) fn read_file_limited(
    path: &std::path::Path,
    shown: &str,
    limit: Option<&OutputLimit>,
) -> std::io::Result<Result<Vec<u8>, ToolError>> {
    use std::io::Read;
    let Some(limit) = limit else {
        return std::fs::read(path).map(Ok);
    };
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    if size > limit.max_bytes as u64 {
        return Ok(Err(limit.exceeded_by(shown, Some(size))));
    }
    let mut bytes = Vec::new();
    file.take((limit.max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit.max_bytes {
        return Ok(Err(limit.exceeded_by(shown, None)));
    }
    Ok(Ok(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(pairs: Vec<(&str, Value)>) -> Value {
        Value::Dict(Dict::from_iter(
            pairs.into_iter().map(|(k, v)| (Value::from(k), v)),
        ))
    }

    fn config(plugins: Vec<(&str, Value)>) -> Value {
        dict(vec![("plugins", dict(plugins))])
    }

    fn step(mb: Value) -> Value {
        dict(vec![(MAX_OUTPUT_MB, mb)])
    }

    /// `tests/core/test_output_limit.py::test_where_a_steps_limit_comes_from`.
    #[test]
    fn where_a_steps_limit_comes_from() {
        let own = "params.max_output_mb";
        let three = || (MAX_OUTPUT_MB, Value::from(3i64));
        let half = || step(Value::Float(0.5));
        let in_config = "runtime.plugins.git.max_output_mb in the config";
        for (params, plugins, limited, text, raised_with) in [
            (dict(vec![]), vec![], false, "10 MB", own),
            (dict(vec![]), vec![three()], false, "3 MB", own),
            (
                dict(vec![]),
                vec![three(), ("git", half())],
                false,
                "0.5 MB",
                own,
            ),
            (
                dict(vec![]),
                vec![three(), ("gh", half())],
                false,
                "3 MB",
                own,
            ),
            (step(Value::from(40i64)), vec![three()], false, "40 MB", own),
            (step(Value::from(" 2.0 ")), vec![], false, "2 MB", own),
            (step(Value::None), vec![], false, "10 MB", own),
            (step(Value::from(40i64)), vec![], true, "10 MB", in_config),
            (step(Value::from(1i64)), vec![], true, "1 MB", own),
        ] {
            let limit = resolve_output_limit(&params, "git", &config(plugins), limited).unwrap();
            assert_eq!(
                (limit.text.as_str(), limit.raised_with.as_str()),
                (text, raised_with)
            );
        }
    }

    #[test]
    fn a_limit_that_is_no_number_over_0_is_refused() {
        for value in [
            Value::from(0i64),
            Value::from(-1i64),
            Value::Bool(true),
            Value::from(""),
            Value::from("ten"),
            Value::from("1e3"),
            Value::List(vec![]),
            Value::Float(f64::NAN),
            Value::Float(f64::INFINITY),
        ] {
            let shown = value.py_repr();
            let error = resolve_output_limit(&step(value), "git", &Value::None, false).unwrap_err();
            assert_eq!(
                error.message,
                format!("params.max_output_mb must be a number of megabytes over 0, got {shown}.")
            );
        }
    }

    #[test]
    fn a_very_large_limit_does_not_overflow() {
        let limit =
            resolve_output_limit(&step(Value::Float(1e308)), "git", &Value::None, false).unwrap();
        assert_eq!(limit.max_bytes, usize::MAX);
    }

    #[test]
    fn what_came_before_the_cut_ends_with_a_whole_character() {
        let limit = resolve_output_limit(
            &step(Value::Float(5.0 / BYTES_PER_MB)),
            "git",
            &Value::None,
            false,
        )
        .unwrap();
        let error = limit
            .exceeded_by_program("p", "ééé".as_bytes(), b"e")
            .unwrap();
        let ErrorCause::OutputLimit(Some(printed)) = error.cause else {
            panic!("no output kept");
        };
        assert_eq!(
            (printed.stdout.as_str(), printed.stderr.as_str()),
            ("éé", "e")
        );
        assert!(limit.exceeded_by_program("p", b"12345", b"12345").is_none());
    }
}
