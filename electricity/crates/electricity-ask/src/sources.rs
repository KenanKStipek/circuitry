//! Where the answer to an `ask` step comes from (`ask/sources.py`): the file of
//! `--answers`, or the defaults with `--no-ask`. Reading the file is for whoever
//! starts the run.

use crate::{Form, Places, Problem, check_answer, default_answer};
use electricity_value::{Dict, Value};
use std::cell::RefCell;
use std::collections::HashMap;

pub const NOBODY_ANSWERS: &str = "nobody can answer this question: give the answer with \
                                  --answers, or take its default with --no-ask";

/// In the path of a step that isn't known before the run: any pass of a loop.
pub const ANY_PASS: &str = "iter_*";

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Given(Value),
    Default,
}

impl Answer {
    /// `meta.question.from`.
    pub fn source(&self) -> &'static str {
        match self {
            Answer::Given(_) => "answers",
            Answer::Default => "default",
        }
    }
}

/// The answers that a run has, by the paths of its steps.
#[derive(Debug, Default)]
pub struct Answers {
    given: Vec<(String, Value)>,
    pub no_ask: bool,
    asked: RefCell<HashMap<String, usize>>,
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
        }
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
    /// several, that with the most pass numbers. What cleans up after a stop
    /// (*stopped*) asks nobody.
    pub fn take(&self, path: &str, stopped: bool) -> Result<Option<Answer>, String> {
        let parts: Vec<&str> = path.split('.').collect();
        let Some((key, given)) = self.entry(&parts) else {
            return Ok((self.no_ask || stopped).then_some(Answer::Default));
        };
        let Value::List(list) = given else {
            return Ok(Some(Answer::Given(given.clone())));
        };
        let mut asked = self.asked.borrow_mut();
        let index = asked.entry(key.clone()).or_default();
        let answer = list.get(*index).cloned().ok_or_else(|| {
            let count = list.len();
            format!("--answers has no answer left for {key}: {count} in the list")
        })?;
        *index += 1;
        Ok(Some(Answer::Given(answer)))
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
        Some(Answer::Given(given)) => (
            check_answer(&form.data, given, places),
            "the answer in --answers can't be taken",
        ),
    };
    value.map_err(|problems: Vec<Problem>| {
        let sentences: Vec<String> = problems.iter().map(|it| it.sentence("")).collect();
        format!("{what}: {}", sentences.join("; "))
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
