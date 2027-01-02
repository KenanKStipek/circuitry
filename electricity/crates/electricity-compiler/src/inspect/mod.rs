//! What a program that shows a document needs to know about its text
//! (issue #1024): the outline of its steps, the inputs it declares and
//! reads, what a check says about it and what electricity can't run in
//! it, each with its place in the file.
//!
//! [`inspect`] takes a text, not a file, and reads nothing from the disk
//! unless its options allow it. A text that is broken, as an editor's is
//! half of the time, has an outline as far as it can be read
//! ([`Outline::read_to`]). `electricity/docs/inspect.md` describes the JSON all of this
//! serializes to.

mod fix;
mod outline;
mod place;
mod reads;

pub use outline::{Branch, Condition, Field, Limit, Outline, Read, Step, Text, Used, UsedBy};

pub use crate::finding::Code;

use crate::finding::Finding;
use crate::pipeline::{self, Checked};
use crate::{CheckOptions, DocumentOrigin, compile, load};
use electricity_bytecode::{
    EffectPath, OwnNames, PERMANENTLY_REFUSED_ADAPTERS, PathSegment, Refusal, RefusalReason,
    Supported, all_unsupported, format_config_refusal, format_permanent_adapter_refusal,
    format_refusal, recorders_reason, runtime_plugins_reason,
};
use electricity_platform::run_place::{self, RunPlace};
use electricity_value::{Value, pycompat::py_strip};
use electricity_yaml::{Span, compose_json_with_positions, compose_with_positions};
use outline::Tree;
use place::{At, problem_place};
use serde::Serialize;
use std::path::PathBuf;

/// The formats a document can be written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Yaml,
    Json,
    Toon,
}

impl Format {
    /// The format a file's suffix stands for, `None` for one no document has.
    pub fn of(path: &std::path::Path) -> Option<Format> {
        match path.extension()?.to_str()?.to_lowercase().as_str() {
            "yml" | "yaml" => Some(Format::Yaml),
            "json" => Some(Format::Json),
            "toon" => Some(Format::Toon),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct InspectOptions {
    pub format: Format,
    /// The file the text is, or will be, saved as. Some sentences name it.
    pub path: Option<PathBuf>,
    /// Whether the prompt files and the documents that a `use` names may be
    /// read. Without it, or without a path, what only they could tell
    /// (a file that isn't there, a cycle) is no problem here.
    pub read_files: bool,
    /// The `runtime:` of the config file the document would run with.
    pub config_runtime: Option<Value>,
    /// The folder that a run would start in, a whole path: a `path:` is looked
    /// up from the document's own folder first, then from there. This
    /// process's own working directory without it.
    pub working_dir: Option<PathBuf>,
    /// As in [`CheckOptions::own_names`].
    pub own_names: OwnNames,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Inspection {
    pub outline: Outline,
    pub inputs: Vec<Input>,
    /// What [`crate::check_report`] says, its errors first and then its warnings.
    pub problems: Vec<Problem>,
    pub unsupported: Vec<Unsupported>,
}

/// An input the document declares under `interface.inputs`, or one it reads
/// without declaring it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Input {
    pub name: String,
    pub declared: bool,
    /// `string`, `number`, ..., as it is written.
    #[serde(rename = "type")]
    pub type_: Option<String>,
    pub required: bool,
    /// `null` both for no default and for a default of `null`; `has_default`
    /// tells them apart.
    pub default: serde_json::Value,
    pub has_default: bool,
    pub description: Option<String>,
    pub document_path: String,
    /// The name where it is declared, or where it is first read.
    pub span: Span,
}

/// Something a check says about the document.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Problem {
    pub code: Code,
    pub severity: Severity,
    /// The sentence a check prints.
    pub message: String,
    /// Empty for the document itself, and where the place isn't known.
    pub document_path: String,
    pub span: Option<Span>,
    pub fix: Option<Fix>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Error,
    Warning,
}

/// The one edit that clearly puts a problem right: `text` in place of what
/// `span` covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fix {
    pub span: Span,
    pub text: String,
}

/// Something in the document that electricity can't run and `cof` can.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Unsupported {
    pub kind: UnsupportedKind,
    /// The tool, the adapter, the field or the format.
    pub name: String,
    /// The sentence a run is refused with.
    pub message: String,
    pub document_path: String,
    /// `None` for the format, and for a setting that isn't the document's own.
    pub span: Option<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnsupportedKind {
    Tool,
    Adapter,
    Field,
    Format,
}

/// Everything there is to know about *text* without running it.
pub fn inspect(text: &str, options: &InspectOptions) -> Inspection {
    if options.format == Format::Toon {
        return Inspection {
            outline: Outline::default(),
            inputs: Vec::new(),
            problems: Vec::new(),
            unsupported: vec![Unsupported {
                kind: UnsupportedKind::Format,
                name: "toon".to_string(),
                message: load::TOON_REFUSAL.to_string(),
                document_path: String::new(),
                span: None,
            }],
        };
    }
    let _elsewhere = options.working_dir.clone().map(|working_dir| {
        let (home, variables) = (run_place::home_dir(), run_place::variables());
        let place = RunPlace {
            working_dir,
            home,
            variables,
        };
        place.enter()
    });
    let document = match options.format {
        Format::Json => compose_json_with_positions(text),
        _ => compose_with_positions(text),
    };
    let root = At::root(&document);
    let mut tree = Tree::read(root.clone());

    let path = options.path.as_deref();
    let parsed = match options.format {
        // A byte-order mark, which the document leaves out, is no JSON.
        Format::Json if text.starts_with('\u{feff}') => load::parse_json(text, path),
        Format::Json => load::parse_json(document.text(), path),
        _ => load::parse_yaml(document.text(), path),
    };
    let check_options = CheckOptions {
        config_runtime: options.config_runtime.clone(),
        own_names: options.own_names.clone(),
        ..CheckOptions::default()
    };
    let mut program = None;
    let mut runtime = None;
    let nothing = Value::None;
    let problem =
        |severity, found| problem(severity, found, &root, parsed.as_ref().unwrap_or(&nothing));
    let problems = if let Some(message) = pipeline::empty_text_error(document.text()) {
        let found = Finding::at("", Code::EmptyDocument, message);
        vec![problem(Severity::Error, found)]
    } else {
        match &parsed {
            Err(err) => {
                let mut refused = problem(Severity::Error, Finding::clone(&err.found));
                if let Some(mark) = err.mark {
                    let place = document.position_of_mark(mark);
                    refused.span = Some(Span {
                        start: place,
                        end: place,
                    });
                }
                vec![refused]
            }
            Ok(value) => {
                let origin = match path {
                    Some(path) if options.read_files => {
                        pipeline::origin_for_check(path, options.config_runtime.as_ref())
                    }
                    _ => DocumentOrigin::Text,
                };
                let compile = |value: &Value| compile::compile_for_inspect(value, &origin);
                let checked =
                    pipeline::check_document(value, path, &origin, &check_options, compile);
                let Checked {
                    errors, warnings, ..
                } = checked;
                program = checked.program;
                runtime = pipeline::merged_runtime_block(&check_options, value);
                let errors = errors
                    .into_iter()
                    .map(|found| problem(Severity::Error, found));
                let warnings = warnings
                    .into_iter()
                    .map(|found| problem(Severity::Warning, found));
                errors.chain(warnings).collect()
            }
        }
    };

    let unsupported = unsupported(&tree, &root, program.as_ref(), runtime.as_ref());
    tree.resolve_reads();
    let inputs = inputs(&tree, &root);
    let read_to = document.error.is_some().then(|| document.read_to());
    Inspection {
        outline: tree.into_outline(read_to),
        inputs,
        problems,
        unsupported,
    }
}

fn problem(severity: Severity, found: Finding, root: &At<'_>, document: &Value) -> Problem {
    let (document_path, span, fix) = problem_place(root, &found, document);
    Problem {
        code: found.code,
        severity,
        message: found.message,
        document_path,
        span,
        fix,
    }
}

fn inputs(tree: &Tree<'_>, root: &At<'_>) -> Vec<Input> {
    let mut inputs: Vec<Input> = Vec::new();
    let declared = root
        .get("interface")
        .and_then(|found| found.value.get("inputs"));
    for pair in declared.iter().flat_map(|found| found.value.pairs()) {
        let field = |name: &str| pair.value.get(name).map(|found| found.value);
        let text = |name: &str| field(name).and_then(|at| at.text().map(str::to_string));
        let default = field("default");
        inputs.push(Input {
            name: pair.name().to_string(),
            declared: true,
            type_: text("type"),
            required: field("required").is_some_and(|at| at.value() == Value::Bool(true)),
            has_default: default.is_some(),
            default: default.map_or(serde_json::Value::Null, |at| as_json(&at.value())),
            description: text("description"),
            document_path: pair.value.path.clone(),
            span: pair.key.span(),
        });
    }
    for (read, document_path) in tree.all_reads() {
        let mut parts = read.path.split('.');
        let (Some("input"), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if inputs.iter().any(|input| input.name == name) {
            continue;
        }
        inputs.push(Input {
            name: name.to_string(),
            declared: false,
            type_: None,
            required: false,
            default: serde_json::Value::Null,
            has_default: false,
            description: None,
            document_path: document_path.to_string(),
            span: read.span,
        });
    }
    inputs
}

fn as_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Dict(dict) => dict
            .iter()
            .map(|(key, value)| (key.py_str(), as_json(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::List(items) => items.iter().map(as_json).collect(),
        // `Value`'s own form: dates as text, no `NaN`.
        scalar => serde_json::to_value(scalar).unwrap_or_default(),
    }
}

/// What a run would refuse, all of it. A document that compiled is asked the
/// way a run asks it; one with mistakes, step by step.
fn unsupported(
    tree: &Tree<'_>,
    root: &At<'_>,
    program: Option<&electricity_bytecode::Program>,
    runtime: Option<&Value>,
) -> Vec<Unsupported> {
    let supported = Supported::current(&[]);
    let mut found = Vec::new();

    let mut field = |name: &str, message: String, at: Option<&place::Pair<'_>>| {
        found.push(Unsupported {
            kind: UnsupportedKind::Field,
            name: name.to_string(),
            message,
            document_path: at.map_or(String::new(), |at| at.value.path.clone()),
            span: at.map(|at| at.key.span()),
        });
    };
    if let Some(plugins) = root.get("plugins") {
        let names: Vec<Value> = plugins.value.items().iter().map(At::value).collect();
        if !names.is_empty() {
            let message = format_config_refusal(&runtime_plugins_reason(&names));
            field("plugins", message, Some(&plugins));
        }
    }
    if let Some(kinds) = electricity_config::recorder_kinds(runtime) {
        let own = root.get("runtime").and_then(|at| at.value.get("record_to"));
        let message = format_config_refusal(&recorders_reason(&kinds));
        field("runtime.record_to", message, own.as_ref());
    }
    if electricity_config::persistence_enabled(runtime) {
        let own = root
            .get("runtime")
            .and_then(|at| at.value.get("persistence"));
        let message = format_config_refusal("runtime.persistence");
        field("runtime.persistence", message, own.as_ref());
    }

    let adapter = root.get("adapter").map(|at| at.value);
    let prompts = tree
        .steps
        .iter()
        .flat_map(|step| step.adapters.iter().cloned());
    for at in adapter.into_iter().chain(prompts) {
        if let Some(name) = refused_adapter(&at, runtime) {
            found.push(Unsupported {
                kind: UnsupportedKind::Adapter,
                message: format_permanent_adapter_refusal(&name),
                name,
                document_path: at.path.clone(),
                span: Some(at.span()),
            });
        }
    }

    let mut tools: Vec<(&outline::Flat<'_>, &outline::Tool<'_>, bool)> = Vec::new();
    for step in &tree.steps {
        tools.extend(step.tool.iter().map(|tool| (step, tool, false)));
    }
    let refusals = match program {
        Some(program) => all_unsupported(program, false, &supported),
        None => tools
            .iter()
            .filter_map(|(step, tool, _)| {
                Some(Refusal {
                    path: step.path.clone(),
                    reason: supported.refused_tool(&tool.name)?,
                })
            })
            .collect(),
    };
    for refusal in refusals {
        let tool = match &refusal.reason {
            RefusalReason::UnsupportedToolProvider(name) => Some(name),
            _ => None,
        };
        let at = tools.iter_mut().find(|(step, written, taken)| {
            !*taken
                && step.path == refusal.path
                && tool.is_some_and(|tool| *tool == py_strip(&written.name).to_lowercase())
        });
        let at = at.map(|(_, written, taken)| {
            *taken = true;
            &written.at
        });
        found.push(Unsupported {
            kind: match tool {
                Some(_) => UnsupportedKind::Tool,
                None => UnsupportedKind::Field,
            },
            name: tool.cloned().unwrap_or_else(|| last_name(&refusal.path)),
            message: format_refusal(&refusal),
            document_path: at.map_or(String::new(), |at| at.path.clone()),
            span: at.map(At::span),
        });
    }
    found.sort_by_key(|item| item.span.map(|span| span.start));
    found
}

fn last_name(path: &EffectPath) -> String {
    path.0
        .last()
        .map(PathSegment::to_string)
        .unwrap_or_default()
}

/// The adapter a run is refused for, if *at* names it: by its own name, as
/// `provider:model`, or by an alias under `runtime.adapters`.
fn refused_adapter(at: &At<'_>, runtime: Option<&Value>) -> Option<String> {
    let text = at.text()?;
    let name = if at.path == "adapter" {
        text.to_string()
    } else {
        electricity_config::provider_token_to_adapter(text)?
    };
    let name = py_strip(&name).to_lowercase();
    let get = |value: &Value, key: &str| {
        let key = Value::Str(key.to_string());
        value.as_dict().and_then(|dict| dict.get(&key)).cloned()
    };
    let target = runtime
        .and_then(|runtime| get(runtime, "adapters"))
        .and_then(|adapters| get(&adapters, &name))
        .and_then(|entry| get(&entry, "adapter"))
        .and_then(|target| target.as_str().map(|text| py_strip(text).to_lowercase()));
    let name = target.unwrap_or(name);
    PERMANENTLY_REFUSED_ADAPTERS
        .contains(&name.as_str())
        .then_some(name)
}
