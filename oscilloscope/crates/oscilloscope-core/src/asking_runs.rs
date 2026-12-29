//! The runs that wait for an answer on this computer, whoever started them, as the folder that all
//! runs share has them. Every text here can come from anywhere, a model included.

use std::path::{Path, PathBuf};

use electricity_ask::folder::{WaitingQuestion, WaitingRun};
use electricity_ask::one_line;
use electricity_value::{Dict, Value};

use crate::names;

/// A run with a question open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskingRun {
    pub run_id: String,
    /// Clean, as `--label` gave it.
    pub label: Option<String>,
    pub document: Option<PathBuf>,
    /// Where the run works: a path in an answer starts there.
    pub works_in: PathBuf,
    pub engine: Option<String>,
    pub pid: Option<i64>,
    pub started_at: Option<String>,
    /// What it writes, if it was told to.
    pub live_state: Option<PathBuf>,
    pub events: Option<PathBuf>,
    /// The oldest first. Never empty.
    pub questions: Vec<OpenQuestion>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenQuestion {
    /// `<run id>/1`
    pub id: String,
    /// The path of the step that asks.
    pub step: String,
    /// The file name of the document that asks.
    pub document: String,
    /// The title of the form, which is its question if it has only one.
    pub title: String,
    /// The first field's.
    pub question: String,
    /// The labels of the first field's.
    pub options: Vec<String>,
    /// How many the form has.
    pub fields: usize,
    pub asked_at: Option<String>,
    /// A model wrote it.
    pub by_model: bool,
    /// Only a newer version of Circuitry can show and answer it.
    pub is_of_a_newer_version: bool,
}

pub fn text(dict: &Dict, key: &str) -> Option<String> {
    let text = dict.get(&Value::from(key))?.as_str()?;
    Some(text.to_string())
}

fn line(dict: &Dict, key: &str) -> Option<String> {
    text(dict, key).map(|text| one_line(&text))
}

impl AskingRun {
    pub fn of(run: &WaitingRun) -> Self {
        let data = &run.data;
        let named = run.folder.file_name().unwrap_or_default();
        let named = || named.to_string_lossy().into_owned();
        let works_in = text(data, "cwd").map(PathBuf::from).unwrap_or_default();
        let arguments = data.get(&Value::from("arguments"));
        let arguments = arguments.and_then(Value::as_dict);
        let written = |name: &str| Some(works_in.join(text(arguments?, name)?));
        let pid = data.get(&Value::from("pid")).and_then(Value::as_int);
        let questions = run.questions.iter();
        AskingRun {
            run_id: text(data, "run_id").unwrap_or_else(named),
            label: text(data, "label").and_then(|label| names::clean_label(&label)),
            document: text(data, "document").map(|document| works_in.join(document)),
            engine: line(data, "engine"),
            pid: pid.and_then(|pid| pid.to_string().parse().ok()),
            started_at: text(data, "started_at"),
            live_state: written("live_state"),
            events: written("events"),
            questions: questions
                .map(|question| OpenQuestion::of(run, question))
                .collect(),
            works_in,
        }
    }

    /// What the run is called everywhere.
    pub fn name(&self) -> String {
        names::display_name(self.label.as_deref(), Some(&self.run_id)).unwrap_or_default()
    }
}

impl OpenQuestion {
    fn of(run: &WaitingRun, question: &WaitingQuestion) -> Self {
        let data = &question.data;
        let document = text(data, "document").or_else(|| text(&run.data, "document"));
        let document = document.unwrap_or_default();
        let form = data.get(&Value::from("form")).and_then(Value::as_dict);
        let fields = form.and_then(|form| form.get(&Value::from("fields")));
        let fields = fields.and_then(Value::as_list).unwrap_or_default();
        let first = fields.first().and_then(Value::as_dict);
        let options = first.and_then(|first| first.get(&Value::from("options")));
        let options = options.and_then(Value::as_list).unwrap_or_default().iter();
        let labels = options.filter_map(|option| line(option.as_dict()?, "label"));
        OpenQuestion {
            id: text(data, "id").unwrap_or_default(),
            step: text(data, "path").unwrap_or_default(),
            document: Path::new(&document)
                .file_name()
                .map_or(document.clone(), |name| one_line(&name.to_string_lossy())),
            title: form
                .and_then(|form| line(form, "title"))
                .unwrap_or_default(),
            question: first
                .and_then(|first| line(first, "question"))
                .unwrap_or_default(),
            options: labels.collect(),
            fields: fields.len(),
            asked_at: line(data, "asked_at"),
            by_model: data.get(&Value::from("by_model")).and_then(Value::as_bool) == Some(true),
            is_of_a_newer_version: question.is_of_a_newer_version(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_ask::folder::{QuestionsOfRun, look_at_runs_in};

    fn dict(json: &str) -> Dict {
        let value = electricity_json::loads(json).unwrap();
        value.as_dict().unwrap().clone()
    }

    #[test]
    fn a_run_that_asks_is_told_from_its_folder() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("questions");
        let about = r#"{"document": "flows/ship.yml", "label": "Delivery  windows", "cwd": "work",
            "engine": "cof", "started_at": "2026-12-28T10:00:00+00:00",
            "arguments": {"events": "out/events.jsonl", "live_state": null}}"#;
        let mut run = QuestionsOfRun::new("run-1", dict(about)).within(place.clone());
        let question = r#"{"path": "prime.ship.open_pr", "by_model": true, "document": "a/part.yml",
            "asked_at": "2026-12-28T10:01:00+00:00", "form": {"title": "Ship\u001b[2J\nit?",
            "fields": [{"question": "How?", "options": [{"label": "Open It"}, {"label": "Stop"}]},
                       {"question": "Who?"}]}}"#;
        let _open = run.ask(dict(question)).unwrap();
        let found = look_at_runs_in(&place).unwrap();
        let asking = AskingRun::of(&found[0]);
        assert_eq!(asking.name(), "Delivery windows");
        let work = Path::new("work");
        assert_eq!(asking.document, Some(work.join("flows/ship.yml")));
        assert_eq!(asking.events, Some(work.join("out/events.jsonl")));
        assert_eq!(asking.live_state, None);
        let asked = OpenQuestion {
            id: "run-1/1".to_string(),
            step: "prime.ship.open_pr".to_string(),
            document: "part.yml".to_string(),
            title: "Ship[2J it?".to_string(),
            question: "How?".to_string(),
            options: vec!["Open It".to_string(), "Stop".to_string()],
            fields: 2,
            asked_at: Some("2026-12-28T10:01:00+00:00".to_string()),
            by_model: true,
            is_of_a_newer_version: false,
        };
        assert_eq!(asking.questions, [asked]);
    }
}
