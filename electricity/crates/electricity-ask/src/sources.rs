//! Where the answer to an `ask` step comes from (`ask/sources.py`): the file of
//! `--answers`, the defaults with `--no-ask`, or a line of stdin. Reading the file
//! is for whoever starts the run.

use crate::{Form, Lines, Places, Problem, check_answer, default_answer, joined};
use electricity_value::{CancellationToken, Dict, Value};
use std::cell::RefCell;
use std::collections::HashMap;

pub const NOBODY_ANSWERS: &str = "nobody can answer this question: give the answer with \
                                  --answers or as a line on stdin, or take its default with --no-ask";

const LINE_REFUSED: &str = "the line on stdin can't be taken";

/// In the path of a step that isn't known before the run: any pass of a loop.
pub const ANY_PASS: &str = "iter_*";

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Given(Value),
    /// The text of a line on stdin.
    Line(String),
    Default,
}

impl Answer {
    /// `meta.question.from`.
    pub fn source(&self) -> &'static str {
        match self {
            Answer::Given(_) => "answers",
            Answer::Line(_) => "stdin",
            Answer::Default => "default",
        }
    }
}

/// The answers that a run has, by the paths of its steps. A question that has
/// none, and isn't to take its default, takes the next of its lines.
#[derive(Debug, Default)]
pub struct Answers {
    given: Vec<(String, Value)>,
    pub no_ask: bool,
    asked: RefCell<HashMap<String, usize>>,
    lines: Option<Lines>,
}

impl Answers {
    /// Keys of *given* that are no texts are left out.
    pub fn new(given: &Dict, no_ask: bool) -> Self {
        let given = given
            .iter()
            .filter_map(|(key, value)| Some((key.as_str()?.to_string(), value.clone())));
        Answers {
            given: given.collect(),
            no_ask,
            asked: RefCell::default(),
            lines: None,
        }
    }

    pub fn or_from(self, lines: Option<Lines>) -> Self {
        Answers { lines, ..self }
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.given.iter().map(|(key, _)| key.as_str())
    }

    fn entry(&self, path: &[&str]) -> Option<&(String, Value)> {
        let mut found: Option<&(String, Value)> = None;
        for entry in &self.given {
            let dots = |key: &str| key.matches('.').count();
            if parts_after(&entry.0, path).is_some_and(|left| left.is_empty())
                && found.is_none_or(|(key, _)| dots(&entry.0) > dots(key))
            {
                found = Some(entry);
            }
        }
        found
    }

    /// If there is an answer for the step at *path*.
    pub fn has(&self, path: &[&str]) -> bool {
        self.entry(path).is_some()
    }

    /// The next answer for the step at *path*, or None if there is none: of
    /// several, that with the most pass numbers. It may wait for a line.
    ///
    /// *stop* is there for a step in a `finally:`. What cleans up after a stop
    /// asks nobody.
    ///
    /// # Errors
    ///
    /// Why there is no answer, although there should be one.
    pub async fn take(
        &self,
        path: &str,
        stop: Option<&CancellationToken>,
    ) -> Result<Option<Answer>, String> {
        let parts: Vec<&str> = path.split('.').collect();
        if let Some((key, given)) = self.entry(&parts) {
            return self.next_of(key, given).map(Some);
        }
        if self.no_ask || stop.is_some_and(CancellationToken::is_set) {
            return Ok(Some(Answer::Default));
        }
        let Some(lines) = &self.lines else {
            return Ok(None);
        };
        let stopped = async {
            match stop {
                Some(stop) => stop.cancelled().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            line = lines.next() => match line {
                Ok(line) => Ok(line.map(Answer::Line)),
                Err(why) => Err(format!("{LINE_REFUSED}: {why}")),
            },
            () = stopped => Ok(Some(Answer::Default)),
        }
    }

    /// The answer that *key* has *given*, which is the next one of a list.
    fn next_of(&self, key: &str, given: &Value) -> Result<Answer, String> {
        let Value::List(list) = given else {
            return Ok(Answer::Given(given.clone()));
        };
        let mut asked = self.asked.borrow_mut();
        let index = asked.entry(key.to_string()).or_default();
        let answer = list.get(*index).cloned().ok_or_else(|| {
            let count = list.len();
            format!("--answers has no answer left for {key}: {count} in the list")
        })?;
        *index += 1;
        Ok(Answer::Given(answer))
    }
}

/// What *answer* makes the value of the step.
pub fn value_of(
    form: &Form,
    answer: Option<&Answer>,
    places: Option<&dyn Places>,
) -> Result<Value, String> {
    let (value, what) = match answer {
        None => return Err(NOBODY_ANSWERS.to_string()),
        Some(Answer::Default) => (
            default_answer(&form.data, places),
            "nobody is asked, and the defaults are no answer",
        ),
        Some(Answer::Line(line)) => (
            check_answer(&form.data, &value_in(line, form)?, places),
            LINE_REFUSED,
        ),
        Some(Answer::Given(given)) => (
            check_answer(&form.data, given, places),
            "the answer in --answers can't be taken",
        ),
    };
    value.map_err(|problems: Vec<Problem>| {
        let sentences = problems.iter().map(|it| it.sentence(""));
        format!("{what}: {}", joined(sentences.collect()))
    })
}

/// What a line says: itself for one question, and JSON for the fields of a form.
fn value_in(line: &str, form: &Form) -> Result<Value, String> {
    let of_form = |key: &str| form.data.as_dict()?.get(&Value::from(key));
    if of_form("single").and_then(Value::as_bool) == Some(true) {
        return Ok(Value::from(line));
    }
    electricity_json::loads(line).map_err(|_| {
        let fields = of_form("fields").and_then(Value::as_list).unwrap_or(&[]);
        let name = |field: &Value| {
            let name = field.as_dict()?.get(&Value::from("name"))?;
            Some(name.as_str()?.to_string())
        };
        let names: Vec<String> = fields.iter().filter_map(name).collect();
        format!(
            "{LINE_REFUSED}: it must be a JSON object with a value for each field ({})",
            names.join(", ")
        )
    })
}

/// `core/loop.py::PASS_KEY`.
fn is_pass(part: &str) -> bool {
    part.strip_prefix("iter_").is_some_and(|number| {
        number == "0"
            || (!number.starts_with('0')
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// What *key* names below the step at *path*, or None if it isn't below it. *key*
/// needn't have the pass numbers of *path*, where [`ANY_PASS`] is each of them.
pub fn parts_after<'a>(key: &'a str, path: &[&str]) -> Option<Vec<&'a str>> {
    let mut left = key.split('.').peekable();
    for part in path {
        let fits = |own: &&str| own == part || (*part == ANY_PASS && is_pass(own));
        if left.next_if(fits).is_none() && *part != ANY_PASS && !is_pass(part) {
            return None;
        }
    }
    Some(left.collect())
}
