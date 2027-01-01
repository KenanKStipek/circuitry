//! `--from`, `--set` and `--until` (#1106): a run that starts from a step of an
//! earlier one, or ends after a step. The options are read as `cli/run_from.py`
//! reads them, and the state is prepared as in `cli/runtime_shim.py::run`; where
//! the run begins is `electricity_vm::rewind`'s to say.

use crate::paused_run::as_finished;
use electricity_bytecode::Program;
use electricity_platform::paths::file_id;
use electricity_redaction::{REDACTED, names_a_secret};
use electricity_value::{Dict, Value};
use electricity_vm::dry_steps::forget_dry_run;
use electricity_vm::exec::use_::child_loader;
use electricity_vm::rewind::{Start, kept_library_refs, rewind, still_runs, until_error};
use electricity_vm::writes::drop_bad_writes;
use electricity_vm::{Cursor, Level, Resume, StopAfter, Store, hydrate_resumed_state};
use indexmap::IndexMap;
use std::path::Path;
use std::rc::Rc;

/// The steps that a run begins at and ends after, as they were typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepRange {
    /// `--from PATH`.
    pub from: Option<String>,
    /// `--set PATH.value=VALUE`, or `=@FILE`.
    pub set: Vec<String>,
    /// `--until PATH`.
    pub until: Option<String>,
}

impl StepRange {
    /// Whether the run starts from an earlier one, which isn't changed.
    pub fn starts_at_a_step(&self) -> bool {
        self.from.is_some() || !self.set.is_empty()
    }
}

const VALUE: &str = ".value";

/// `cli/run_from.py::_split`.
fn split(pair: &str) -> Result<(&str, &str), String> {
    let (path, value) = pair.split_once('=').unwrap_or((pair, ""));
    match path.strip_suffix(VALUE) {
        Some(step) if !step.is_empty() && pair.contains('=') => Ok((step, value)),
        _ => Err(format!(
            "Invalid --set {}: expected PATH.value=VALUE or PATH.value=@FILE, with the path of a \
             step, as in prime.draft.value=@reply.txt.",
            Value::from(path).py_repr()
        )),
    }
}

/// `cli/run_from.py::step_value`.
fn step_value(store: &Store, path: &str) -> Option<Value> {
    let node = path
        .split('.')
        .try_fold(Rc::clone(&store.root), |node, part| {
            store.child(&node, &Value::from(part)).ok().flatten()
        })?;
    let value = node.borrow().get(&Value::from("value")).cloned();
    match value {
        Some(electricity_vm::Slot::Value(value)) => Some(value),
        _ => None,
    }
}

/// `cli/run_from.py::parse_set`: a step whose value in the state is text gets
/// text; for any other, JSON is read as what it says.
pub(crate) fn parse_set(pairs: &[String], store: &Store) -> Result<Vec<(String, Value)>, String> {
    let mut values: IndexMap<String, Value> = IndexMap::new();
    for pair in pairs {
        let (path, given) = split(pair)?;
        let text = match given.strip_prefix('@') {
            None => given.to_string(),
            Some("") => {
                return Err(format!(
                    "--set {path}{VALUE}: No file is named after the '@'."
                ));
            }
            Some(file) => read_value(file).map_err(|why| {
                // It can be a secret that begins with an '@'.
                let file = match names_a_secret(path) {
                    true => REDACTED,
                    false => file,
                };
                format!("--set {path}{VALUE}: Could not read {file}: {why}")
            })?,
        };
        let value = match step_value(store, path) {
            Some(Value::Str(_)) => Value::Str(text),
            _ => electricity_json::loads(&text).unwrap_or(Value::Str(text)),
        };
        values.insert(path.to_string(), value);
    }
    Ok(values.into_iter().collect())
}

/// The text of a file as Python reads it, without the newline that ends it.
fn read_value(file: &str) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|err| electricity_platform::errors::strerror(&err))?;
    let text = String::from_utf8(bytes).map_err(|_| "It isn't UTF-8 text.".to_string())?;
    let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

/// `cli/run_from.py::remembered_set`: *pairs* for `--last`, which may run in
/// another folder.
pub fn remembered_set(pairs: &[String], cwd: &Path) -> Vec<String> {
    pairs
        .iter()
        .map(|pair| match pair.split_once("=@") {
            Some((path, file)) if !path.contains('=') => {
                format!("{path}=@{}", crate::out::python_path_str(&cwd.join(file)))
            }
            _ => pair.clone(),
        })
        .collect()
}

/// `cli/run_from.py::source_file_error`: why a run that starts from the state in
/// *source* can't write to *path*, which *what* names, or None.
pub fn source_file_error(source: Option<&Path>, what: &str, path: Option<&Path>) -> Option<String> {
    let (source, path) = (source?, path?);
    // One that isn't there yet is another one.
    let same = file_id(source)? == file_id(path)?;
    same.then(|| {
        let option = match what {
            "--live-state" => what,
            _ => "--out",
        };
        format!(
            "{what} names {}, the file of the run that this one starts from, which is never \
             changed. Name another file with {option}.",
            crate::out::python_path_str(path)
        )
    })
}

/// What the run is told, and what it says about itself.
pub(crate) struct Prepared {
    pub(crate) resume: Resume,
    pub(crate) stop_after: Option<Rc<StopAfter>>,
    pub(crate) notes: Vec<String>,
    /// `runtime.last_run.from` and `.reused`.
    pub(crate) begun: Option<(Value, Value)>,
    cursor: Vec<Level>,
}

impl Prepared {
    /// *document* without what this run reuses. None if it isn't told to begin
    /// at a step.
    pub(crate) fn still_runs(&self, document: &Value) -> Option<Value> {
        self.begun.as_ref()?;
        Some(still_runs(document, &self.cursor))
    }
}

/// Rewinds *store* to the step that the run starts from, and checks where it ends.
/// *earlier*: `runtime.last_run` of the state that it goes on with.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare(
    steps: &StepRange,
    set: &[(String, Value)],
    resume: Resume,
    store: &Store,
    program: &Program,
    runtime_config: &Value,
    orchestration_dir: &Path,
    earlier: &Value,
    now: &str,
) -> Result<Prepared, String> {
    let mut prepared = Prepared {
        resume: resume.clone(),
        stop_after: None,
        notes: Vec::new(),
        begun: None,
        cursor: Vec::new(),
    };
    let root_key = Value::from(program.root.name.as_deref().unwrap_or("prime"));
    if resume.is_saved() || steps.starts_at_a_step() {
        let prime = store.child(&store.root, &root_key).ok().flatten();
        let mut prime = prime.map_or(Value::None, |prime| store.saved(&prime));
        if drop_bad_writes(&mut prime) | forget_dry_run(&mut prime, earlier, resume.is_saved()) {
            let slot = electricity_vm::Slot::Node(hydrate_resumed_state(prime));
            store.root.borrow_mut().insert(root_key.clone(), slot);
        }
    }
    if !steps.starts_at_a_step() && steps.until.is_none() {
        return Ok(prepared);
    }
    let state = Rc::new(store.snapshot(&store.root));
    let load = child_loader(
        runtime_config,
        orchestration_dir,
        program,
        Rc::clone(&state),
    );
    if steps.starts_at_a_step() {
        let prime = store
            .child(&store.root, &root_key)
            .ok()
            .flatten()
            .map_or(Value::None, |prime| store.saved(&prime));
        let from = steps.from.as_deref();
        let rewound = rewind(&program.root, &prime, from, set, load.as_ref(), now)?;
        keep_library_refs(store, &prime, &rewound.prime);
        let node = hydrate_resumed_state(rewound.prime);
        let slot = electricity_vm::Slot::Node(node);
        store.root.borrow_mut().insert(root_key.clone(), slot);
        prepared.notes = rewound.notes;
        prepared.cursor = rewound.cursor;
        prepared.resume = Cursor::new(prepared.cursor.clone()).map_or(Resume::No, Resume::At);
        let edited = set.iter().map(|(path, _)| Value::from(path.as_str()));
        let mut begun = Dict::new();
        let run_id = earlier
            .as_dict()
            .and_then(|last| last.get(&Value::from("run_id")));
        begun.insert(
            Value::from("run_id"),
            run_id.cloned().unwrap_or(Value::None),
        );
        begun.insert(Value::from("step"), Value::from(first_step(steps, set)));
        begun.insert(Value::from("edited"), Value::List(edited.collect()));
        prepared.begun = Some((Value::Dict(begun), rewound.reused));
    }
    if let Some(until) = &steps.until {
        let prime = store
            .child(&store.root, &root_key)
            .ok()
            .flatten()
            .map_or(Value::None, |prime| store.snapshot(&prime));
        let in_this_try = resume.try_since().map(|since| as_finished(&state, since));
        let start = match (steps.starts_at_a_step(), resume.is_saved()) {
            (true, _) => Start::At {
                from_path: first_step(steps, set),
                prime: &prime,
                cursor: &prepared.cursor,
            },
            (false, true) => Start::Saved(in_this_try.as_ref().unwrap_or(&state)),
            (false, false) => Start::Anew,
        };
        if let Some(problem) = until_error(&program.root, until, &start, load.as_ref()) {
            return Err(problem);
        }
        let already_set = steps.from.is_none() && set.iter().any(|(path, _)| path == until);
        prepared.stop_after = Some(StopAfter::new(until.clone(), already_set));
    }
    Ok(prepared)
}

/// `runtime.library_refs` goes on with what the reused steps have used.
fn keep_library_refs(store: &Store, saved: &Value, rewound: &Value) {
    let Some(runtime) = store
        .child(&store.root, &Value::from("runtime"))
        .ok()
        .flatten()
    else {
        return;
    };
    let key = Value::from("library_refs");
    let removed = runtime.borrow_mut().shift_remove(&key);
    let Some(electricity_vm::Slot::Value(Value::List(entries))) = &removed else {
        return;
    };
    let kept = kept_library_refs(entries, saved, rewound);
    if !kept.is_empty() {
        store.set_leaf(&runtime, key, Value::List(kept));
    }
}

fn first_step<'a>(steps: &'a StepRange, set: &'a [(String, Value)]) -> &'a str {
    match (&steps.from, set.first()) {
        (Some(from), _) => from,
        (None, Some((path, _))) => path,
        (None, None) => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_a_set_names_is_remembered_by_its_whole_path() {
        let pairs = [
            "prime.a.value=@b.txt",
            "prime.a.value=x=@b",
            "prime.a.value=1",
        ];
        let pairs = pairs.map(str::to_string);
        // Absolute on each system.
        let folder = std::env::temp_dir();
        assert_eq!(
            remembered_set(&pairs, &folder),
            [
                format!("prime.a.value=@{}", folder.join("b.txt").display()),
                "prime.a.value=x=@b".to_string(),
                "prime.a.value=1".to_string(),
            ]
        );
    }

    #[test]
    fn a_value_is_text_where_the_step_had_text_and_json_elsewhere() {
        let state = r#"{"prime": {"a": {"value": "t"}, "b": {"value": 1}}}"#;
        let store = Store::with_resumed_state(electricity_json::loads(state).unwrap());
        let pairs = [
            "prime.a.value=12",
            "prime.b.value=12",
            "prime.b.value=no json",
        ];
        let pairs = pairs.map(str::to_string);
        assert_eq!(
            parse_set(&pairs[..2], &store).unwrap(),
            [
                ("prime.a".to_string(), Value::from("12")),
                ("prime.b".to_string(), Value::from(12)),
            ]
        );
        assert_eq!(
            parse_set(&pairs[2..], &store).unwrap(),
            [("prime.b".to_string(), Value::from("no json"))]
        );
        for wrong in ["prime.a=1", "prime.a.value", ".value=1"] {
            let error = parse_set(&[wrong.to_string()], &store).unwrap_err();
            assert!(error.contains("expected PATH.value=VALUE"), "{error}");
        }
        for (given, error) in [
            ("prime.a.value=@", "No file is named after the '@'."),
            ("prime.a.value=@/no/x", "Could not read /no/x: "),
            (
                "prime.token.value=@/no/x",
                "Could not read ***REDACTED***: ",
            ),
        ] {
            let told = parse_set(&[given.to_string()], &store).unwrap_err();
            assert!(told.contains(error), "{told}");
        }
    }
}
