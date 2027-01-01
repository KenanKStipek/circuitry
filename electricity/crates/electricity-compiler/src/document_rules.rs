//! Mistakes in the `rules:` of a document (#1318): a step that isn't there, and a `when`
//! that is no condition on `value`. Ports `core/document_rules.py::rule_errors`.
//!
//! Whether the rules hold in every run is what `cof check` proves. electricity doesn't:
//! [`NOT_PROVEN`] says so.
//!
//! A name stands for every step of that name, also in the documents that this one uses; a
//! path (`leaving.pay`) for one. Where a model writes the plan, or a document is only known
//! while it runs, any name can come up: nothing is said about one there.

use crate::CompileError;
use crate::document_text::Entry;
use crate::finding::{Code, Correction, Finding, messages};
use crate::library_sources::Registry;
use crate::state_ns::{validate_cel_expr, validate_cel_syntax};
use crate::use_children::{
    Kind, dict_get, follow_use, is_truthy, load_child, parse_inline, start, trimmed_str_field,
};
use electricity_value::difflib::only_close_name;
use electricity_value::{Dict, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What electricity says of a document that has rules.
pub const NOT_PROVEN: &str =
    "this document has rules, and electricity doesn't prove that they hold: `cof check` does";

/// The keys of a rule that name a step.
const STEP_KEYS: [&str; 3] = ["step", "only_after", "always_after"];

/// What is inside a step, or a document: the steps by their names.
#[derive(Debug, Default)]
struct Steps {
    inside: BTreeMap<String, Steps>,
    /// It can have steps that nobody knows before a run.
    is_open: bool,
}

impl Steps {
    fn not_known() -> Self {
        Steps {
            is_open: true,
            ..Steps::default()
        }
    }

    fn add_paths(&self, before: &str, found: &mut BTreeSet<String>) {
        for (name, steps) in &self.inside {
            found.insert(format!("{before}{name}"));
            steps.add_paths(&format!("{before}{name}."), found);
        }
    }

    /// Whether *path* leads to a step, or into what nobody knows yet.
    fn has(&self, path: &str) -> bool {
        let mut steps = self;
        for name in path.split('.') {
            match steps.inside.get(name) {
                Some(inner) => steps = inner,
                None => return steps.is_open,
            }
        }
        true
    }

    fn has_name(&self, name: &str) -> bool {
        self.is_open
            || self.inside.contains_key(name)
            || self.inside.values().any(|steps| steps.has_name(name))
    }
}

/// Whether *document* has rules.
pub fn has_rules(document: &Value) -> bool {
    dict_get(document, "rules").is_some_and(is_truthy)
}

/// The sentences of [`rule_findings`].
pub fn rule_errors(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Vec<String> {
    messages(rule_findings(document, entry, came_in, runtime))
}

/// One for each step that a rule of *document* names and that is nowhere, and for each
/// `when` that can't be read. The schema has been checked.
pub(crate) fn rule_findings(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Vec<Finding> {
    let Some(Value::List(rules)) = dict_get(document, "rules").filter(|rules| is_truthy(rules))
    else {
        return Vec::new();
    };
    let registry = Registry::from_runtime(runtime).ok();
    let (folder, came_in) = start(entry, came_in, runtime);
    let reader = Reader { registry, runtime };
    let place = Place {
        folder: folder.as_deref(),
        came_in: came_in.as_deref(),
    };
    let steps = reader.document(document, place, &mut Vec::new());
    let mut paths = BTreeSet::new();
    steps.add_paths("", &mut paths);
    let last = |path: &String| path.rsplit('.').next().unwrap_or(path).to_string();
    let names: BTreeSet<String> = paths.iter().map(last).collect();

    let mut errors = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        for key in STEP_KEYS {
            let Some(path) = dict_get(rule, key).and_then(Value::as_str) else {
                continue;
            };
            let is_path = path.contains('.');
            if if is_path {
                steps.has(path)
            } else {
                steps.has_name(path)
            } {
                continue;
            }
            let meant = only_close_name(path, if is_path { &paths } else { &names });
            let shown = |name: &str| Value::Str(name.to_string()).py_repr();
            let hint = meant
                .as_ref()
                .map(|meant| format!(" — did you mean {}?", shown(meant)));
            let at = format!("rules[{index}].{key}");
            let message = format!(
                "{at}: there is no step {}{}",
                shown(path),
                hint.unwrap_or_default()
            );
            let found = Finding::at(at, Code::UnknownStep, message);
            errors.push(match meant {
                Some(meant) => found.with_fix(Correction::Replace(meant)),
                None => found,
            });
        }
        if let Some(when) = dict_get(rule, "when").and_then(Value::as_str) {
            let place = format!("rules[{index}]");
            let checked = check_when(when, &place);
            errors.extend(checked.err().map(CompileError::into_finding));
        }
    }
    errors
}

fn check_when(expr: &str, place: &str) -> Result<(), CompileError> {
    let roots = BTreeSet::from(["value".to_string()]);
    validate_cel_expr(expr, place, &BTreeSet::new(), &roots)
        .and_then(|()| validate_cel_syntax(expr, place, None, "when CEL expression"))
        .map_err(|err| err.in_step(&format!("{place}.when")))
}

#[derive(Clone, Copy)]
struct Place<'a> {
    folder: Option<&'a Path>,
    came_in: Option<&'a Path>,
}

struct Reader<'a> {
    registry: Option<Registry<'a>>,
    runtime: Option<&'a Value>,
}

impl Reader<'_> {
    /// *around*: the documents that lead to this one.
    fn document(&self, document: &Value, place: Place<'_>, around: &mut Vec<PathBuf>) -> Steps {
        let mut steps = Steps::default();
        self.add(own_steps(document), &mut steps, place, around);
        self.add(dict_get(document, "finally"), &mut steps, place, around);
        steps
    }

    fn add(
        &self,
        effects: Option<&Value>,
        to: &mut Steps,
        place: Place<'_>,
        around: &mut Vec<PathBuf>,
    ) {
        let Some(Value::List(effects)) = effects else {
            return;
        };
        for value in effects {
            let Some(effect) = value.as_dict() else {
                continue;
            };
            let name = dict_get(value, "name").and_then(Value::as_str);
            let here = match name {
                Some(name) => to.inside.entry(name.to_string()).or_default(),
                None => &mut *to,
            };
            let kind = trimmed_str_field(effect, "type").unwrap_or_default();
            match kind.to_lowercase().as_str() {
                "reflector" => here.is_open = true,
                "use" => {
                    let child = self.used(effect, place, around);
                    here.is_open |= child.is_open;
                    here.inside.extend(child.inside);
                }
                _ => {}
            }
            self.add(own_steps(value), here, place, around);
            for key in ["then", "else", "body", "finally"] {
                self.add(dict_get(value, key), here, place, around);
            }
        }
    }

    fn used(&self, effect: &Dict, place: Place<'_>, around: &mut Vec<PathBuf>) -> Steps {
        let inline = effect.get(&Value::from("inline")).and_then(Value::as_str);
        if let Some(inline) = inline {
            // What a tag puts in can be a step, or the end of a quoted text.
            let child = parse_inline(inline).filter(|_| !inline.contains("{{"));
            return match child {
                Some(child) => self.document(&child, place, around),
                None => Steps::not_known(),
            };
        }
        let mut named = ["ref", "path", "orchestration"].into_iter();
        let named = named.find_map(|field| {
            let value = trimmed_str_field(effect, field)?;
            Some((Kind::of(field), value.to_string()))
        });
        // What can't be found or read is another check's to say.
        let registry = self.registry.as_ref();
        let found = named.and_then(|named| {
            follow_use(&named, place.folder, place.came_in, registry, self.runtime)
        });
        let Some(found) = found.filter(|found| !found.outside) else {
            return Steps::not_known();
        };
        if around.contains(&found.file.path) {
            return Steps::not_known();
        }
        let child = load_child(&found.file.named);
        if !is_truthy(&child) {
            return Steps::not_known();
        }
        around.push(found.file.path.clone());
        let place = Place {
            folder: found.file.path.parent(),
            came_in: found.came_in.as_deref(),
        };
        let steps = self.document(&child, place, around);
        around.pop();
        steps
    }
}

fn own_steps(document: &Value) -> Option<&Value> {
    let effects = dict_get(document, "effects").filter(|effects| is_truthy(effects));
    effects.or_else(|| dict_get(document, "steps"))
}
