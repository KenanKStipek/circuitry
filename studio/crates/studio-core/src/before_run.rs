//! What a person is told before a document runs: what it needs besides a model, what it takes, and
//! why it can't run. What they said, and the inputs of the last time, are kept for each document.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use electricity_compiler::library::{consent_runtime, entries_used, is_cached, library_root};
use electricity_compiler::library_sources::Registry;
use electricity_compiler::use_children::{reached_by, unfetched_refs};
use electricity_compiler::{file_cache, load_document};
use electricity_config::{
    ENV, FS_READ, FS_WRITE, NETWORK, PYTHON_EVAL, SHELL, capabilities_of, redacted_env_pairs,
    required_capabilities, resolve_config_for_run,
};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::document::Input;
use crate::engine::write_private;
use crate::library_consent::{LibraryDocument, file_name, run_place};
use crate::places::Places;
use crate::run_reader::Computer;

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
    /// Which steps need it: `tests · shell`, or `plan · reflector · shell` where a model may use it.
    /// A step of a library document has its name in front: `utilities/fetch · page · http`.
    pub by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct BeforeRun {
    pub needs: Vec<Need>,
    /// The library documents among what needs something, by the names that the document has for
    /// them. A yes to one is recorded as `cof trust` does it. One that has it isn't here.
    pub library: Vec<String>,
    /// The other documents that it uses and that aren't found before it runs, as they are written.
    /// What they need isn't known.
    pub not_found: Vec<String>,
    /// The ones in a repository that was never fetched, with the command that fetches it.
    pub not_fetched: Vec<String>,
    /// No engine starts before that.
    pub must_fetch: bool,
    /// What nobody has said yes to yet, for `RunOptions::allow`. Empty when there is nothing to ask.
    pub asks: Vec<String>,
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
    /// What it needed when somebody said yes: `shell:git`, `use:lib/child.yml`.
    allowed: BTreeSet<String>,
    inputs: BTreeMap<String, String>,
}

type AllKnown = BTreeMap<PathBuf, Known>;

/// What the document needs, and each need as it is remembered.
#[derive(Debug, Default)]
pub struct Needed {
    by: BTreeMap<String, Vec<String>>,
    not_found: BTreeSet<String>,
    /// The sentences of electricity, by the name of the document.
    not_fetched: BTreeMap<String, String>,
    must_fetch: bool,
    /// Of the person's own documents.
    keys: BTreeSet<String>,
    library: Vec<LibraryDocument>,
}

/// What one step of a document needs.
struct Use {
    word: String,
    step: String,
    /// `shell`, or `reflector · shell` for a tool that a model may use there.
    with: String,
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

/// What a question is about: `shell`, the document that isn't found, or a library document with what
/// it needs.
pub fn word_of(key: &str) -> &str {
    match key.split_once(':') {
        Some(("use", name)) => name,
        Some(("library", rest)) => rest.split_once(':').map_or(rest, |(_, words)| words),
        Some((word, _)) => word,
        None => key,
    }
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
    /// Reads the document at *path* and the ones that a run in *started_in* finds, and runs nothing.
    pub fn of(path: &Path, started_in: &Path, computer: &Computer) -> Result<Self, String> {
        let place = run_place(computer, started_in);
        let (home, variables) = (place.home.clone(), place.variables.clone());
        let _place = place.enter();
        // What is asked about and what a yes is recorded for are the same bytes.
        let _files = file_cache::enter();
        let document = load_document(path).map_err(|error| error.to_string())?;
        let config = resolve_config_for_run(None, started_in, home.as_deref(), &variables);
        let runtime = config.map_err(|error| error.0)?.config.runtime;
        let runtime = runtime.as_ref();
        Registry::from_runtime(runtime)?;
        let mut needed = Needed::default();
        let unfetched = |runtime| {
            let came_in = is_cached(path, runtime).then(|| library_root(path, runtime));
            unfetched_refs(&document, Some(path), came_in.as_deref(), runtime)
        };
        needed.not_fetched.extend(unfetched(runtime)?);
        needed.must_fetch = !needed.not_fetched.is_empty();
        if is_cached(path, runtime) {
            let name = file_name(path);
            let asked = LibraryDocument::asked_about(&name, path, &document, runtime, true)?;
            asked
                .into_iter()
                .for_each(|asked| needed.add_library(asked));
            return Ok(needed);
        }
        // The document can name libraries of its own, and there the engine starts all the same.
        let runtime = consent_runtime(&document, runtime);
        let runtime = runtime.as_ref();
        needed.not_fetched.extend(unfetched(runtime)?);
        needed.read(&document, "");
        let reached = reached_by(&document, path, runtime);
        let mut names = BTreeMap::new();
        for child in reached.children {
            if child.is_entry {
                names.insert(child.named, child.name);
                continue;
            }
            let file = child.path.as_deref().map(file_name);
            needed.read(&child.document, &file.unwrap_or(child.label));
        }
        for (file, entry) in entries_used(path, &document, runtime) {
            let name = names.remove(&Some(file.clone()));
            let name = name.unwrap_or_else(|| file_name(&file));
            let asked = LibraryDocument::asked_about(&name, &file, &entry, runtime, false)?;
            asked
                .into_iter()
                .for_each(|asked| needed.add_library(asked));
        }
        let unknown = reached.not_found.iter();
        needed
            .keys
            .extend(unknown.map(|name| format!("use:{name}")));
        needed.not_found = reached.not_found;
        Ok(needed)
    }

    fn own_asks(&self, places: &Places, document: &Path) -> Vec<String> {
        let known = all_known(places).remove(document).unwrap_or_default();
        self.keys.difference(&known.allowed).cloned().collect()
    }

    /// What nobody has said yes to yet.
    pub fn asks(&self, places: &Places, document: &Path) -> Vec<String> {
        let library = self.library.iter().map(LibraryDocument::key);
        let own = self.own_asks(places, document).into_iter();
        own.chain(library).collect()
    }

    pub fn allow(&self, places: &Places, document: &Path) -> Result<(), String> {
        let mut library = self.library.iter();
        library.try_for_each(|document| document.allow(&places.home))?;
        if self.own_asks(places, document).is_empty() {
            return Ok(());
        }
        let keys = self.keys.clone();
        change_known(places, document, |known| known.allowed = keys)
    }

    /// The library documents that are asked about.
    pub fn library(&self) -> Vec<String> {
        let library = self.library.iter();
        library.map(|it| it.name().to_string()).collect()
    }

    /// Why no engine starts it, if none does.
    pub fn must_fetch(&self) -> bool {
        self.must_fetch
    }

    pub fn not_fetched(&self) -> Vec<String> {
        self.not_fetched.values().cloned().collect()
    }

    pub fn not_found(&self) -> Vec<String> {
        let names = self.not_found.iter();
        let names = names.filter(|name| !self.not_fetched.contains_key(*name));
        names.cloned().collect()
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

    fn add(&mut self, word: &str, by: String) {
        let all = self.by.entry(word.to_string()).or_default();
        if !all.contains(&by) {
            all.push(by);
        }
    }

    fn read(&mut self, document: &Value, file: &str) {
        for it in uses_in(document) {
            self.keys.insert(format!("{}:{}", it.word, it.with));
            self.add(&it.word, it.words(file));
        }
    }

    fn add_library(&mut self, library: LibraryDocument) {
        let mut unsaid = library.needs().clone();
        for (file, document) in &library.documents {
            for it in uses_in(document) {
                unsaid.remove(&it.word);
                let by = format!("{} · {}", library.name(), it.words(file));
                self.add(&it.word, by);
            }
        }
        // It names a file by a path that leads out of its own folder, or nowhere yet.
        for word in unsaid {
            self.add(
                &word,
                format!("{} · a file that didn't come with it", library.name()),
            );
        }
        self.library.push(library);
    }
}

impl Use {
    /// `tests · shell in child.yml`
    fn words(&self, file: &str) -> String {
        let place = if file.is_empty() { "" } else { " in " };
        let words = [&*self.step, &*self.with].into_iter();
        let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
        words.join(" · ") + place + file
    }
}

/// What each step of the document needs, without what the documents need that it uses.
fn uses_in(document: &Value) -> Vec<Use> {
    let mut uses = Vec::new();
    let mut add = |word: &str, step: &str, with: &str| {
        uses.push(Use {
            word: word.to_string(),
            step: step.to_string(),
            with: with.to_string(),
        });
    };
    let mut of_steps = BTreeSet::new();
    for step in document.as_dict().map(steps_in).unwrap_or_default() {
        let text = |name: &str| step.get(&Value::from(name)).and_then(Value::as_str);
        let kind = py_strip(text("type").unwrap_or_default()).to_lowercase();
        let with = text("provider").unwrap_or(&kind);
        let name = text("name").unwrap_or_default();
        let needs = needs_of(step);
        let mut of_tools = BTreeSet::new();
        // Each tool that a model may use there is a need of its own. Other steps ignore the key.
        let allows = matches!(kind.as_str(), "reflector" | "use");
        let tools = step.get(&Value::from("allow_tools")).filter(|_| allows);
        let tools = tools.and_then(Value::as_list).unwrap_or(&[]).iter();
        for tool in tools.filter_map(Value::as_str) {
            for word in capabilities_of(tool).intersection(&needs) {
                add(word, name, &format!("{kind} · {tool}"));
                of_tools.insert(word.clone());
            }
        }
        for word in needs.difference(&of_tools) {
            add(word, name, with);
        }
        of_steps.extend(needs);
    }
    // The document's own model can need the network.
    for word in required_capabilities(document).difference(&of_steps) {
        add(word, "the document", "");
    }
    uses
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

    /// A computer whose person has no settings.
    fn on(home: &Path) -> Computer {
        Computer {
            places: Places::new(home, |_| None),
            environment: Default::default(),
        }
    }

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
        let needed = Needed::of(&path, folder.path(), &on(folder.path())).unwrap();
        let is = |word: &str, by: &str| (word.to_string(), vec![by.to_string()]);
        let all = words(&needed);
        assert!(all.contains(&is("shell", "tests · shell")), "{all:?}");
        assert!(all.contains(&is("network", "page · http")), "{all:?}");
        let child = is("fs-write", "keep · fs in child.yml");
        assert!(all.contains(&child), "{all:?}");
        assert_eq!(all[0].0, "shell");
        std::fs::write(&path, "effects: [{type: prompt, name: a, template: b}]").unwrap();
        let needed = Needed::of(&path, folder.path(), &on(folder.path())).unwrap();
        assert_eq!(needed.needs(), []);
        assert!(needed.keys.is_empty());
    }

    #[test]
    fn a_used_document_is_the_one_that_the_run_finds() {
        let folder = tempfile::tempdir().unwrap();
        let at = |path: &str| folder.path().join(path);
        std::fs::create_dir_all(at("flows/lib")).unwrap();
        std::fs::create_dir_all(at("lib")).unwrap();
        let uses = "effects: [{type: use, name: child, path: lib/child.yml}]";
        std::fs::write(at("flows/a.yml"), uses).unwrap();
        let shell = "effects: [{type: tool, name: ls, provider: shell, params: {command: ls}}]";
        std::fs::write(at("lib/child.yml"), shell).unwrap();
        let of = |started_in: &Path| {
            Needed::of(&at("flows/a.yml"), started_in, &on(folder.path())).unwrap()
        };
        let shell = [("shell".to_string(), vec!["ls · shell in child.yml".into()])];
        assert_eq!(words(&of(folder.path())), shell);
        // The one beside the document is another one, and only the second choice.
        std::fs::write(at("flows/lib/child.yml"), CHILD).unwrap();
        assert_eq!(words(&of(folder.path())), shell);
        assert_eq!(words(&of(&at("flows")))[0].0, "fs-write");
    }

    #[test]
    fn a_used_document_that_is_not_found_is_asked_about() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        let uses = "effects:
  - {type: use, name: one, path: gone.yml}
  - {type: use, name: two, path: '{{input.which}}'}
";
        std::fs::write(&path, uses).unwrap();
        let needed = Needed::of(&path, home.path(), &on(home.path())).unwrap();
        assert_eq!(needed.not_found(), ["gone.yml", "{{input.which}}"]);
        assert_eq!(needed.asks(&places, &path).len(), 2);
        needed.allow(&places, &path).unwrap();
        assert!(needed.asks(&places, &path).is_empty());
        // Once it is there, what it needs is known, and nobody has said yes to that.
        std::fs::write(home.path().join("gone.yml"), CHILD).unwrap();
        let needed = Needed::of(&path, home.path(), &on(home.path())).unwrap();
        assert_eq!(needed.asks(&places, &path), ["fs-write:fs"]);
    }

    #[test]
    fn another_tool_for_a_model_is_another_need() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        for kind in ["reflector", "use"] {
            let write = |tools: &str| {
                let step = format!("{{type: {kind}, name: next, allow_tools: [{tools}]}}");
                std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
                Needed::of(&path, home.path(), &on(home.path())).unwrap()
            };
            let one = write("ripgrep");
            let by = |tool: &str| format!("next · {kind} · {tool}");
            assert_eq!(words(&one)[0], ("shell".to_string(), vec![by("ripgrep")]));
            one.allow(&places, &path).unwrap();
            assert!(one.asks(&places, &path).is_empty());
            let both = write("ripgrep, shell");
            assert_eq!(words(&both)[0].1, [by("ripgrep"), by("shell")]);
            let asks = both.asks(&places, &path);
            assert_eq!(asks, [format!("shell:{kind} · shell")]);
        }
    }

    #[test]
    fn tools_that_a_step_ignores_are_not_what_it_needs() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.yml");
        let write = |step: &str| {
            std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
            Needed::of(&path, folder.path(), &on(folder.path())).unwrap()
        };
        let tool = write("{type: tool, name: tests, provider: shell, allow_tools: [ripgrep]}");
        let by = |by: &str| [("shell".to_string(), vec![by.to_string()])];
        assert_eq!(words(&tool), by("tests · shell"));
        assert!(tool.keys.contains("shell:shell"), "{:?}", tool.keys);
        // The type is read as the engine reads it.
        let model = write("{type: ' Reflector ', name: next, allow_tools: [ripgrep]}");
        assert_eq!(words(&model)[0], by("next · reflector · ripgrep")[0]);
    }

    #[test]
    fn a_yes_holds_until_the_document_needs_something_else() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        let write = |provider: &str, name: &str| {
            let step = format!("{{type: tool, name: {name}, provider: {provider}, params: {{}}}}");
            std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
            Needed::of(&path, home.path(), &on(home.path())).unwrap()
        };
        let shell = write("shell", "one");
        assert!(!shell.asks(&places, &path).is_empty());
        shell.allow(&places, &path).unwrap();
        keep_inputs(&places, &path, &[("topic".into(), "bees".into())]).unwrap();
        assert!(shell.asks(&places, &path).is_empty());
        // Another name is no other need, and another tool is.
        assert!(write("shell", "two").asks(&places, &path).is_empty());
        assert!(!write("git", "two").asks(&places, &path).is_empty());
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
