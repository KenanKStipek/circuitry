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
use crate::state_ns::{TYPE_NAMES, validate_cel_syntax};
use crate::use_children::{
    Kind, dict_get, follow_use, is_truthy, iter_use_children, load_child, parse_inline, start,
    trimmed_str_field,
};
use electricity_value::difflib::only_close_name;
use electricity_value::{Dict, Value};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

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
pub(crate) fn has_rules(document: &Value) -> bool {
    dict_get(document, "rules").is_some_and(is_truthy)
}

/// Whether *document* has rules, or one that it uses, as far as they are known before a run.
pub fn has_rules_to_prove(
    document: &Value,
    entry: Entry<'_>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> bool {
    has_rules(document)
        || iter_use_children(document, Some(entry), came_in, runtime, true)
            .iter()
            .any(|child| has_rules(&child.document))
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

/// The same of a document in an `inline:`, whose paths lead from *folder*.
pub fn inline_rule_errors(
    document: &Value,
    folder: Option<&Path>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Vec<String> {
    let file = folder.map(|folder| folder.join("inline.yml"));
    rule_errors(document, file.as_deref().map(Entry::Text), came_in, runtime)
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
            let mut meant = only_close_name(path, if is_path { &paths } else { &names });
            let shown = |name: &str| Value::Str(name.to_string()).py_repr();
            let mut hint = String::new();
            if let Some(rest) = path.strip_prefix("prime.") {
                let is_there = if rest.contains('.') {
                    steps.has(rest)
                } else {
                    steps.has_name(rest)
                };
                if is_there {
                    meant = Some(rest.to_string());
                    hint.push_str(": a path begins without 'prime.'");
                }
            }
            if let Some(meant) = &meant {
                hint.push_str(&format!(" — did you mean {}?", shown(meant)));
            }
            let at = format!("rules[{index}].{key}");
            let message = format!("{at}: there is no step {}{hint}", shown(path));
            let found = Finding::at(at, Code::UnknownStep, message);
            errors.push(match meant {
                Some(meant) => found.with_fix(Correction::Replace(meant)),
                None => found,
            });
        }
        if let Some(when) = dict_get(rule, "when").and_then(Value::as_str) {
            let step = dict_get(rule, "only_after").map_or("None".to_string(), Value::py_repr);
            errors.extend(check_when(when, &step, &format!("rules[{index}]")));
        }
    }
    errors
}

fn check_when(expr: &str, step: &str, place: &str) -> Option<Finding> {
    let others = |expr: &str| -> Vec<String> {
        let names = electricity_cel::state_paths_and_free_identifiers(expr);
        let names = names.map(|(_, names)| names).unwrap_or_default();
        let is_other = |name: &String| name != "value" && !TYPE_NAMES.contains(&name.as_str());
        names.into_iter().filter(is_other).collect()
    };
    let at = format!("{place}.when");
    if let Err(err) = validate_cel_syntax(expr, place, None, "when CEL expression") {
        return Some(CompileError::into_finding(err.in_step(&at)));
    }
    let unknown = others(expr).into_iter().next()?;
    let unknown = Value::Str(unknown).py_repr();
    let mut message =
        format!("{at}: it sees only 'value', the last result of {step}, and no {unknown}");
    // The value of a step, as an `if` reads it.
    static VALUE_IN_STATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bstate\.prime\.(?:[A-Za-z0-9_]+\.)+?value\b").expect("it is fixed")
    });
    let meant = VALUE_IN_STATE.replace_all(expr, "value").into_owned();
    let is_all = others(&meant).is_empty();
    if is_all {
        message.push_str(&format!(": write \"{meant}\""));
    }
    let found = Finding::at(at, Code::UnknownStatePath, message);
    Some(if is_all {
        found.with_fix(Correction::Replace(meant))
    } else {
        found
    })
}

/// What an entry of `rules:` can say of its step.
const RULE_KEYS: [&str; 4] = ["only_after", "at_most", "always", "always_after"];

/// What is wrong with an entry of `rules:` that says nothing, or too much, of a step, or
/// `always: false`. Ports `core/document_check.py::_rule_sentence`.
pub(crate) fn rule_sentence(document: &Value, place: &str, code: Code) -> Option<String> {
    let (index, rest) = place.strip_prefix("rules[")?.split_once(']')?;
    let Some(Value::List(rules)) = dict_get(document, "rules") else {
        return None;
    };
    let rule = rules.get(index.parse::<usize>().ok()?)?;
    if rest == ".always" && code == Code::InvalidValue {
        let sentence = "can only be true. Without the entry, nothing is asked of the step";
        return Some(format!("{place}: {sentence}"));
    }
    if !rest.is_empty() || code != Code::ConflictingKeys || !matches!(rule, Value::Dict(_)) {
        return None;
    }
    let there = RULE_KEYS.iter().filter(|key| dict_get(rule, key).is_some());
    let there: Vec<String> = there.map(|key| format!("'{key}'")).collect();
    if let [first @ .., last] = there.as_slice() {
        return Some(format!(
            "{place}: an entry says one thing about a step, and this one has {} and {last}: \
             write an entry for each",
            first.join(", ")
        ));
    }
    let of = match dict_get(rule, "step") {
        Some(step @ Value::Str(_)) => format!(" for {}", step.py_repr()),
        _ => String::new(),
    };
    Some(format!(
        "{place}: it doesn't say what has to hold{of}: it needs 'only_after', 'at_most', \
         'always' or 'always_after'"
    ))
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
