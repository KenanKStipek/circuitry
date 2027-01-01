//! Where the answer to an `ask` step comes from (`ask/sources.py`): the file of
//! `--answers`, the defaults with `--no-ask`, a line of stdin, or a person. Reading
//! the file is for whoever starts the run.

use crate::waiting::{People, Question, Waited, say};
use crate::{Form, Lines, Places, Problem, check_answer, default_answer, joined};
use electricity_value::{CancellationToken, Dict, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

pub const NOBODY_ANSWERS: &str = "nobody can answer this question: give the answer with \
                                  --answers or as a line on stdin, or take its default with --no-ask";

const LINE_REFUSED: &str = "the line on stdin can't be taken";
/// How long a question waits for its line before it says so.
const SILENCE: Duration = Duration::from_secs(1);

/// In the path of a step that isn't known before the run: any pass of a loop.
pub const ANY_PASS: &str = "iter_*";

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Given(Value),
    /// The text of a line on stdin.
    Line(String),
    Default,
    /// Of a person, or of the countdown.
    Waited(Waited),
}

impl Answer {
    /// `meta.question.from`.
    pub fn source(&self) -> &str {
        match self {
            Answer::Given(_) => "answers",
            Answer::Line(_) => "stdin",
            Answer::Default => "default",
            Answer::Waited(waited) => &waited.source,
        }
    }
}

/// The answers that a run has, by the paths of its steps. A question that has
/// none, and isn't to take its default, takes the next of its lines, and after the
/// last one people are asked.
#[derive(Debug, Default)]
pub struct Answers {
    given: Vec<(String, Value)>,
    pub no_ask: bool,
    asked: RefCell<HashMap<String, usize>>,
    lines: Option<Lines>,
    people: Option<People>,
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
            people: None,
        }
    }

    pub fn or_from(self, lines: Option<Lines>) -> Self {
        Answers { lines, ..self }
    }

    pub fn or_of(self, people: Option<People>) -> Self {
        Answers { people, ..self }
    }

    /// The run goes on with *state*, whose steps are below *root*. What of a list those have
    /// had that aren't done again isn't given again, whether they could take it or not. A
    /// failure from before *since* is done again.
    pub fn go_on_from(&self, state: &Value, root: &str, since: &str) {
        let mut paths = Vec::new();
        if let Some(node) = state.as_dict().and_then(|it| it.get(&Value::from(root))) {
            answered_from_the_file(node, &mut vec![root], since, &mut paths);
        }
        let mut asked = self.asked.borrow_mut();
        for path in paths {
            if let Some((key, _)) = self.entry(&path) {
                *asked.entry(key.clone()).or_default() += 1;
            }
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

    /// [`People::step_begins`].
    pub fn step_begins(&self, path: &str, goes_on: bool, asked: Option<&str>, began_again: &str) {
        if let Some(people) = &self.people {
            people.step_begins(path, goes_on, asked, began_again);
        }
    }

    /// The next answer for the step at *path*, which asks *question*, or None if
    /// there is none: of several, that with the most pass numbers. It may wait for
    /// a line, or for a person.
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
        question: &Question<'_>,
        stop: Option<&CancellationToken>,
    ) -> Result<Option<Answer>, String> {
        let answer = self.next(path, question, stop).await?;
        let is_from_elsewhere = !matches!(answer, None | Some(Answer::Waited(_)));
        if let (Some(people), true) = (&self.people, is_from_elsewhere) {
            people.needs_no_person(path);
        }
        Ok(answer)
    }

    async fn next(
        &self,
        path: &str,
        question: &Question<'_>,
        stop: Option<&CancellationToken>,
    ) -> Result<Option<Answer>, String> {
        if let Some(people) = &self.people {
            if people.has_answer(path, question) {
                if let Some(waited) = people.wait(path, question, stop).await? {
                    return Ok(Some(Answer::Waited(waited)));
                }
            }
        }
        let parts: Vec<&str> = path.split('.').collect();
        if let Some((key, given)) = self.entry(&parts) {
            return self.next_of(key, given).map(Some);
        }
        if self.no_ask || stop.is_some_and(CancellationToken::is_set) {
            return Ok(Some(Answer::Default));
        }
        if let Some(lines) = &self.lines {
            let stopped = async {
                match stop {
                    Some(stop) => stop.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            let mut stopped = std::pin::pin!(stopped);
            let mut line = std::pin::pin!(lines.next());
            let mut silence = std::pin::pin!(tokio::time::sleep(SILENCE));
            let mut is_silent = false;
            loop {
                tokio::select! {
                    biased;
                    line = &mut line => match line {
                        Ok(Some(line)) => return Ok(Some(Answer::Line(line))),
                        Ok(None) => break,
                        Err(why) => return Err(format!("{LINE_REFUSED}: {why}")),
                    },
                    () = &mut stopped => return Ok(Some(Answer::Default)),
                    () = &mut silence, if !is_silent => {
                        is_silent = true;
                        say(&waits_for_a_line(path, &question.form.data));
                    }
                }
            }
        }
        let Some(people) = &self.people else {
            return Ok(None);
        };
        let waited = people.wait(path, question, stop).await?;
        Ok(Some(waited.map_or(Answer::Default, Answer::Waited)))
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

/// Whether a run that goes on leaves the step with this *meta* as it is
/// (`core/resume.py::is_over`).
fn has_ended(meta: &Dict, since: &str) -> bool {
    let text = |key: &str| {
        let value = meta.get(&Value::from(key)).and_then(Value::as_str);
        value.unwrap_or_default()
    };
    let was_stopped = ["refused", "cut_off"].map(|mark| meta.contains_key(&Value::from(mark)));
    let ended = text("completed_at");
    !ended.is_empty() && (text("error").is_empty() || ended >= since && was_stopped == [false; 2])
}

/// The paths of the steps in *node* that have ended with an answer of `--answers`.
fn answered_from_the_file<'a>(
    node: &'a Value,
    path: &mut Vec<&'a str>,
    since: &str,
    found: &mut Vec<Vec<&'a str>>,
) {
    let Some(node) = node.as_dict() else {
        return;
    };
    let empty = Dict::new();
    let meta = node.get(&Value::from("meta")).and_then(Value::as_dict);
    let meta = meta.unwrap_or(&empty);
    let question = meta.get(&Value::from("question")).and_then(Value::as_dict);
    let source = question.and_then(|it| it.get(&Value::from("from")));
    if source.and_then(Value::as_str) == Some("answers") && has_ended(meta, since) {
        found.push(path.clone());
    }
    let is_tree = matches!(
        meta.get(&Value::from("finished_passes")),
        Some(Value::List(_))
    );
    let is_loop = node.contains_key(&Value::from("iter_1"));
    if is_loop && !meta.contains_key(&Value::from("completed_passes")) && !is_tree {
        // Its passes run at the same time (`flow: tree`), and an older version left it, so
        // it begins again.
        return;
    }
    let begun: Vec<String> = match meta.get(&Value::from("item_digests")) {
        Some(Value::List(digests)) => (0..)
            .zip(digests)
            .filter(|(_, digest)| digest.as_str().is_some())
            .map(|(number, _): (usize, _)| format!("iter_{number}"))
            .collect(),
        _ => Vec::new(),
    };
    // The last pass of a loop is there a second time.
    let has_passes = is_tree || node.contains_key(&Value::from("iter_0"));
    let is_step = |name: &&str| match *name {
        "value" | "meta" => false,
        "last" => !has_passes,
        name => !is_tree || begun.iter().any(|pass| pass == name),
    };
    for (name, below) in node {
        if let Some(name) = name.as_str().filter(is_step) {
            path.push(name);
            answered_from_the_file(below, path, since, found);
            path.pop();
        }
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
        Some(Answer::Waited(waited)) => (
            check_answer(&form.data, &waited.given, places),
            "the answer can't be taken",
        ),
    };
    value.map_err(|problems: Vec<Problem>| {
        let sentences = problems.iter().map(|it| it.sentence(""));
        format!("{what}: {}", joined(sentences.collect()))
    })
}

/// What a line says: itself for one question, and JSON for the fields of a form.
fn waits_for_a_line(path: &str, form: &Value) -> String {
    let form = form.as_dict();
    let of_form = |key: &str| form.and_then(|form| form.get(&Value::from(key)));
    let title = of_form("title").and_then(Value::as_str).unwrap_or_default();
    let line = match of_form("single").and_then(Value::as_bool) {
        Some(true) => "one line",
        _ => "one line of JSON",
    };
    format!(
        "{path} waits for an answer on stdin: {title}\n\
         Give it there as {line}, or start the run with --answers.\n"
    )
}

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
