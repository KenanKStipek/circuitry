//! What a person is told before a document runs: what it needs besides a model, what it takes, and
//! why it can't run. What they said, and the inputs of the last time, are kept for each document.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use electricity_compiler::load_document;
use electricity_compiler::use_children::iter_use_children;
use electricity_config::{
    ENV, FS_READ, FS_WRITE, NETWORK, PYTHON_EVAL, SHELL, redacted_env_pairs, required_capabilities,
};
use electricity_value::{Dict, Value};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::document::Input;
use crate::engine::write_private;
use crate::places::Places;

/// In the order in which they matter to whoever is asked.
const NEEDS: [(&str, &str); 6] = [
    (SHELL, "runs programs on this computer"),
    (PYTHON_EVAL, "runs Python code"),
    (FS_WRITE, "writes or deletes files"),
    (FS_READ, "reads files"),
    (NETWORK, "reaches other computers"),
    (ENV, "reads the environment, where keys are"),
];

/// Something that a document needs besides a model.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Need {
    /// The word that `cof trust` has for it, `fs-write`.
    pub word: String,
    /// `writes or deletes files`
    pub about: String,
    /// Which steps need it: `tests · shell`.
    pub by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct BeforeRun {
    pub needs: Vec<Need>,
    /// Nobody has said yes to these needs yet.
    pub asks: bool,
    /// Why electricity can't run it.
    pub unsupported: Vec<String>,
    pub inputs: Vec<Input>,
    /// What the inputs were the last time, but for keys and passwords.
    pub last: BTreeMap<String, String>,
}

/// What is known of a document from the runs before.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    /// What it needed when somebody said yes: `shell:git`.
    allowed: BTreeSet<String>,
    inputs: BTreeMap<String, String>,
}

type AllKnown = BTreeMap<PathBuf, Known>;

/// What the document needs, and each need as it is remembered.
#[derive(Debug, Default)]
pub struct Needed {
    by: BTreeMap<String, Vec<String>>,
    keys: BTreeSet<String>,
}

fn file(places: &Places) -> PathBuf {
    places.studio_state.join("documents.json")
}

fn all_known(places: &Places) -> AllKnown {
    let text = std::fs::read(file(places)).ok();
    text.and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

fn change_known(
    places: &Places,
    document: &Path,
    change: impl FnOnce(&mut Known),
) -> Result<(), String> {
    let mut all = all_known(places);
    change(all.entry(document.to_path_buf()).or_default());
    // Of a document that is gone nothing needs to be known.
    all.retain(|path, _| path.exists());
    let written = write_private(&file(places), &all);
    written.map_err(|error| format!("Can't note the answer: {error}"))
}

/// The inputs of the last time.
pub fn last_inputs(places: &Places, document: &Path) -> BTreeMap<String, String> {
    let known = all_known(places).remove(document);
    known.map(|known| known.inputs).unwrap_or_default()
}

pub fn keep_inputs(
    places: &Places,
    document: &Path,
    inputs: &[(String, String)],
) -> Result<(), String> {
    let is_secret = |name: &str, value: &str| {
        let pair = format!("{name}={value}");
        redacted_env_pairs(std::slice::from_ref(&pair)) != [pair]
    };
    let kept = inputs.iter();
    let kept = kept.filter(|(name, value)| !is_secret(name, value));
    let kept: BTreeMap<String, String> = kept.cloned().collect();
    if kept == last_inputs(places, document) {
        return Ok(());
    }
    change_known(places, document, |known| known.inputs = kept)
}

impl Needed {
    /// Reads the document at *path* and the ones that it uses, and runs nothing.
    pub fn of(path: &Path) -> Result<Self, String> {
        let document = load_document(path).map_err(|error| error.to_string())?;
        let mut needed = Needed::default();
        needed.read(&document, "");
        for child in iter_use_children(&document, Some(path), None, None, true) {
            let name = child.path.as_deref().and_then(Path::file_name);
            let name = name.map(|name| name.to_string_lossy().into_owned());
            needed.read(&child.document, &name.unwrap_or(child.label));
        }
        Ok(needed)
    }

    /// Whether somebody has said yes to all of it.
    pub fn is_allowed(&self, places: &Places, document: &Path) -> bool {
        let known = all_known(places).remove(document).unwrap_or_default();
        self.keys.is_subset(&known.allowed)
    }

    pub fn allow(&self, places: &Places, document: &Path) -> Result<(), String> {
        let keys = self.keys.clone();
        change_known(places, document, |known| known.allowed = keys)
    }

    pub fn needs(&self) -> Vec<Need> {
        let needs = NEEDS.iter();
        let needs = needs.filter_map(|(word, about)| {
            Some(Need {
                word: (*word).to_string(),
                about: (*about).to_string(),
                by: self.by.get(*word)?.clone(),
            })
        });
        needs.collect()
    }

    fn add(&mut self, word: &str, step: &str, with: &str, file: &str) {
        self.keys.insert(format!("{word}:{with}"));
        let place = if file.is_empty() { "" } else { " in " };
        let words = [step, with].into_iter().filter(|word| !word.is_empty());
        let words = words.collect::<Vec<_>>().join(" · ") + place + file;
        let by = self.by.entry(word.to_string()).or_default();
        if !by.contains(&words) {
            by.push(words);
        }
    }

    fn read(&mut self, document: &Value, file: &str) {
        let all = required_capabilities(document);
        let mut of_steps = BTreeSet::new();
        for step in document.as_dict().map(steps_in).unwrap_or_default() {
            let text = |name: &str| step.get(&Value::from(name)).and_then(Value::as_str);
            let kind = text("type").unwrap_or_default();
            let with = text("provider").unwrap_or(kind);
            for word in needs_of(step) {
                self.add(&word, text("name").unwrap_or_default(), with, file);
                of_steps.insert(word);
            }
        }
        // The document's own model can need the network.
        for word in all.difference(&of_steps) {
            self.add(word, "the document", "", file);
        }
    }
}

/// The steps in a document or in another step, at any depth: whatever has a `type` in a list.
fn steps_in(holder: &Dict) -> Vec<&Dict> {
    let mut found = Vec::new();
    for (_, value) in holder.iter() {
        let items = value.as_list().unwrap_or(&[]).iter();
        for step in items.filter_map(Value::as_dict) {
            if step.get(&Value::from("type")).is_some() {
                found.push(step);
                found.extend(steps_in(step));
            }
        }
    }
    found
}

/// What the step itself needs, without the steps in it.
fn needs_of(step: &Dict) -> BTreeSet<String> {
    let mut own = Dict::new();
    for (name, value) in step.iter() {
        let holds_steps = value.as_list().is_some_and(|items| {
            let mut items = items.iter().filter_map(Value::as_dict);
            items.any(|item| item.get(&Value::from("type")).is_some())
        });
        if !holds_steps {
            own.insert(name.clone(), value.clone());
        }
    }
    let mut document = Dict::new();
    let steps = Value::List(vec![Value::Dict(own)]);
    document.insert(Value::from("effects"), steps);
    required_capabilities(&Value::Dict(document))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = "\
effects:
  - type: if
    name: check
    if: {expr: 'true'}
    then:
      - {type: tool, name: tests, provider: shell, params: {command: ls}}
      - {type: tool, name: page, provider: http, params: {url: 'https://example.com'}}
  - {type: prompt, name: say, template: Hello}
  - {type: use, name: child, path: child.yml}
";
    const CHILD: &str = "\
effects:
  - {type: tool, name: keep, provider: fs, params: {operation: write, path: a.txt, content: a}}
";

    fn words(needed: &Needed) -> Vec<(String, Vec<String>)> {
        let needs = needed.needs().into_iter();
        needs.map(|need| (need.word, need.by)).collect()
    }

    #[test]
    fn a_document_tells_what_it_needs_and_which_step_needs_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.yml");
        std::fs::write(&path, DOCUMENT).unwrap();
        std::fs::write(folder.path().join("child.yml"), CHILD).unwrap();
        let needed = Needed::of(&path).unwrap();
        let is = |word: &str, by: &str| (word.to_string(), vec![by.to_string()]);
        let all = words(&needed);
        assert!(all.contains(&is("shell", "tests · shell")), "{all:?}");
        assert!(all.contains(&is("network", "page · http")), "{all:?}");
        let child = is("fs-write", "keep · fs in child.yml");
        assert!(all.contains(&child), "{all:?}");
        assert_eq!(all[0].0, "shell");
        std::fs::write(&path, "effects: [{type: prompt, name: a, template: b}]").unwrap();
        assert_eq!(Needed::of(&path).unwrap().needs(), []);
    }

    #[test]
    fn a_yes_holds_until_the_document_needs_something_else() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        let write = |provider: &str, name: &str| {
            let step = format!("{{type: tool, name: {name}, provider: {provider}, params: {{}}}}");
            std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
            Needed::of(&path).unwrap()
        };
        let shell = write("shell", "one");
        assert!(!shell.is_allowed(&places, &path));
        shell.allow(&places, &path).unwrap();
        keep_inputs(&places, &path, &[("topic".into(), "bees".into())]).unwrap();
        assert!(shell.is_allowed(&places, &path));
        // Another name is no other need, and another tool is.
        assert!(write("shell", "two").is_allowed(&places, &path));
        assert!(!write("git", "two").is_allowed(&places, &path));
        assert_eq!(last_inputs(&places, &path)["topic"], "bees");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(file(&places)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o077, 0);
        }
    }

    #[test]
    fn keys_are_not_kept_with_the_inputs() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        std::fs::write(&path, "effects: []").unwrap();
        let inputs = [("topic", "bees"), ("api_key", "abcdef0123456789")];
        let inputs = inputs.map(|(name, value)| (name.to_string(), value.to_string()));
        keep_inputs(&places, &path, &inputs).unwrap();
        let kept: Vec<String> = last_inputs(&places, &path).into_keys().collect();
        assert_eq!(kept, ["topic"]);
    }
}
