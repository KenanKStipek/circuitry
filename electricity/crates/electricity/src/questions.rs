//! What `--answers` and `--no-ask` come to before the first step runs: the part
//! of `cli/runtime_shim.py::run` that looks at the questions of a document, and
//! the file with the answers.

use crate::run::RunRequest;
use electricity_ask::{Answers, Lines};
use electricity_bytecode::Program;
use electricity_compiler::Loaded;
use electricity_compiler::library::Granted;
use electricity_compiler::questions::{
    questions_of, unknown_answer, variables_for_secrets, without_answer,
};
use electricity_platform::errors::strerror;
use electricity_platform::paths::written_by_python;
use electricity_tools::programs_of_run::RUN_ID;
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use std::collections::BTreeSet;
use std::io::{ErrorKind, IsTerminal, Read};
use std::time::Duration;

/// `ask/sources.py::read_answers`: what the file of `--answers` has, which is YAML
/// or JSON.
pub fn read_answers(file: &str) -> Result<Dict, String> {
    let named = written_by_python(file);
    let bytes =
        std::fs::read(file).map_err(|err| format!("Could not read {named}: {}", strerror(&err)))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("Could not read {named}: It isn't UTF-8 text."))?;
    let answers = electricity_yaml::load_yaml(&text)
        .map_err(|err| format!("{named} isn't valid YAML or JSON: {err}"))?;
    match answers.as_dict() {
        Some(answers) if answers.keys().all(|key| key.as_str().is_some()) => Ok(answers.clone()),
        _ => Err(format!(
            "{named} must have the path of a step and its answer on each line, \
             as in 'prime.approve: publish'."
        )),
    }
}

/// `ask/lines.py::stdin_lines`: the lines of stdin, or None if it is a terminal.
pub(crate) fn stdin_lines() -> Option<Lines> {
    if std::io::stdin().is_terminal() {
        return None;
    }
    let mut stdin = electricity_platform::stdin::unbuffered().ok()?;
    Some(Lines::new(move || {
        let mut byte = [0];
        loop {
            return match stdin.read(&mut byte) {
                Ok(0) => Ok(None),
                Ok(_) => Ok(Some(byte[0])),
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    // Whoever shares the pipe has set it to not wait.
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(err) => Err(format!("it can't be read: {}", strerror(&err))),
            };
        }
    }))
}

/// The run that has a step which started this one. That one ends with it, and is
/// never put aside.
pub(crate) fn within() -> Option<String> {
    std::env::var(RUN_ID).ok().filter(|run| !run.is_empty())
}

/// What `run.json` in the folder of the run's questions says of it, besides what
/// [`electricity_ask::folder`] knows itself.
pub(crate) fn about_the_run(
    req: &RunRequest,
    program: &Program,
    label: Option<&str>,
    started_at: &str,
    document_hash: Value,
    needed_variables: &BTreeSet<String>,
    granted: &Granted,
) -> Dict {
    let document = crate::out::python_path_str(&req.orchestration_path);
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut about = vec![
        ("document", Value::Str(document)),
        ("document_hash", document_hash),
        (
            "name",
            Value::from(program.root.name.as_deref().unwrap_or("prime")),
        ),
    ];
    about.extend(label.map(|label| ("label", Value::from(label))));
    about.extend([
        ("engine", Value::from("electricity")),
        ("version", Value::from(crate::VERSION)),
        ("cwd", Value::Str(cwd.to_string_lossy().into_owned())),
        ("started_at", Value::from(started_at)),
    ]);
    // What had ended before this doesn't count as done for a run that goes on with this
    // one: it is from the state that this one only began with.
    let done_since = Value::from("done_since");
    let done_since = match &req.goes_on_with {
        Some(paused) => paused.data.get(&done_since).cloned(),
        None if req.resume || req.steps.starts_at_a_step() => None,
        None => Some(Value::from(started_at)),
    };
    about.extend(done_since.map(|since| ("done_since", since)));
    // What had failed before this is from an earlier try (`--resume`).
    let try_since = match &req.goes_on_with {
        Some(paused) => crate::paused_run::try_since(paused),
        None => started_at,
    };
    about.push(("try_since", Value::from(try_since)));
    about.extend(within().map(|run| ("within", Value::from(run))));
    about.extend(crate::paused_run::variables_in_run_json(needed_variables));
    about.extend(crate::paused_run::allowed_in_run_json(granted));
    about.extend([(
        "arguments",
        Value::Dict(req.arguments.clone().unwrap_or_default()),
    )]);
    let about = about.into_iter().map(|(key, it)| (Value::from(key), it));
    about.collect()
}

/// What is known of the questions before the first step.
pub(crate) struct Checked {
    pub(crate) warning: Option<String>,
    /// If the document, or one that it uses, asks something, or lets a plan do it.
    pub(crate) may_ask: bool,
    /// If one that it uses, and that is only known when the run gets there, could.
    pub(crate) has_unseen: bool,
    /// From which its secrets come.
    pub(crate) variables: BTreeSet<String>,
}

/// The document that a run is of, and what is known of the run.
pub(crate) struct Asked<'a> {
    pub(crate) loaded: &'a Loaded,
    pub(crate) root_name: &'a str,
    pub(crate) runtime: Option<&'a Value>,
    /// What the profile changes, by the paths of the steps.
    pub(crate) overrides: Option<&'a IndexMap<String, Dict>>,
    /// The document without what this run reuses or switches off.
    pub(crate) still_runs: &'a Value,
    /// What a run that is resumed has saved.
    pub(crate) saved: Option<&'a Value>,
    /// It goes on after a restart, so what had failed in this try has ended, too.
    pub(crate) try_since: Option<String>,
}

impl Asked<'_> {
    /// An `Err` says why the run can't start.
    pub(crate) fn check(&self, answers: &Answers) -> Result<Checked, String> {
        let providers = |path: &str| {
            let own = self.overrides?.get(path)?;
            Some(own.get(&Value::from("provider"))?.as_str()?.to_string())
        };
        let questions_in = |document: &Value| {
            questions_of(
                document,
                self.root_name,
                Some(self.loaded.entry()),
                self.loaded.came_in.as_deref(),
                self.runtime,
                &providers,
            )
        };
        let questions = questions_in(&self.loaded.document)?;
        if let Some(problem) = unknown_answer(&questions, answers) {
            return Err(problem);
        }
        let checked = Checked {
            warning: None,
            may_ask: !questions.is_empty(),
            has_unseen: questions.has_unseen,
            variables: variables_for_secrets(&questions, self.runtime),
        };
        if !answers.no_ask {
            return Ok(checked);
        }
        let questions = questions_in(self.still_runs)?;
        let lacking = without_answer(&questions, answers, &|path| self.has_finished(path));
        match lacking.error {
            Some(problem) => Err(problem),
            None => Ok(Checked {
                warning: lacking.warning,
                ..checked
            }),
        }
    }

    fn has_finished(&self, path: &[&str]) -> bool {
        let below =
            |node: &Value, part: &str| Some(node.as_dict()?.get(&Value::from(part))?.clone());
        let node = self.saved.and_then(|saved| {
            path.iter()
                .try_fold(saved.clone(), |node, part| below(&node, part))
        });
        let meta = node.and_then(|node| below(&node, "meta"));
        let meta = meta.as_ref().and_then(Value::as_dict);
        electricity_vm::rewind::finished_ok(meta)
            || self
                .try_since
                .as_ref()
                .is_some_and(|since| electricity_vm::rewind::ended_in_try(meta, since))
    }
}
