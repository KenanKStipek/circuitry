//! The name of a loop pass that hasn't started, from its loop's
//! `label:` or its `each` item. A started pass's label is in the
//! loop's own `meta.pass_labels`.
//!
//! A name is read the way the engine reads it: `as:` names the item of
//! an enclosing loop's pass, `prime` the nearest enclosing scope that
//! has the step, and `input` the run's input or, inside a `use`, what
//! the `use` was given.

use crate::model::RunModel;
use crate::plan::{PlanEntry, PlanEntryKind, PlanTree, UseInput};
use electricity_value::{Dict, Value as TemplateValue};
use serde_json::Value;

struct Scopes<'a> {
    plan: &'a PlanTree,
    state: &'a Value,
    model: &'a RunModel,
}

/// The name of pass `index` of the loop at `loop_path`: its `label:`,
/// or an `each` item that is plain text. `None` when what it needs
/// isn't known yet.
pub(crate) fn waiting_pass_name(
    loop_path: &str,
    index: u64,
    plan: &PlanTree,
    state: &Value,
    model: &RunModel,
) -> Option<String> {
    let scopes = Scopes { plan, state, model };
    let entry = scopes.loop_entry(loop_path)?;
    let item = scopes.item(loop_path, index)?;
    entry
        .pass_label
        .as_deref()
        .and_then(|label| scopes.render(label, loop_path, index))
        .or_else(|| item.as_str().map(str::to_string))
}

fn outward(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |p| p.rsplit_once('.').map(|(parent, _)| parent))
}

fn descend<'a>(value: &'a Value, rest: Option<&str>) -> Option<&'a Value> {
    rest.into_iter()
        .flat_map(|rest| rest.split('.'))
        .try_fold(value, |value, name| value.get(name))
}

/// A pass's loop, with the pass's index.
fn pass_of(path: &str) -> Option<(&str, u64)> {
    let (loop_path, pass) = path.rsplit_once('.')?;
    Some((loop_path, pass.strip_prefix("iter_")?.parse().ok()?))
}

impl<'a> Scopes<'a> {
    fn loop_entry(&self, path: &str) -> Option<&'a PlanEntry> {
        let entries = self.plan.match_path(path)?.entries;
        entries
            .iter()
            .find(|e| matches!(e.kind, PlanEntryKind::Loop { .. }))
    }

    /// The inputs given by the `use` at `path`.
    fn use_inputs(&self, path: &str) -> Option<&'a [(String, UseInput)]> {
        let entries = self.plan.match_path(path)?.entries;
        entries.iter().find_map(|e| e.use_inputs.as_deref())
    }

    /// The scopes from `at` outward, up to the document's own root.
    fn scopes<'p>(&self, at: &'p str) -> (Vec<&'p str>, bool) {
        let mut out = Vec::new();
        for path in outward(at) {
            out.push(path);
            if self.use_inputs(path).is_some() {
                return (out, true);
            }
        }
        (out, false)
    }

    fn item(&self, loop_path: &str, index: u64) -> Option<&'a Value> {
        let PlanEntryKind::Loop { each_in_path, .. } = &self.loop_entry(loop_path)?.kind else {
            return None;
        };
        let (enclosing, _) = loop_path.rsplit_once('.')?;
        self.lookup(each_in_path.as_deref()?, enclosing)?
            .as_array()?
            .get(usize::try_from(index).ok()?)
    }

    fn at(&self, path: &str) -> Option<&'a Value> {
        descend(self.state, Some(path))
    }

    fn lookup(&self, expr: &str, at: &str) -> Option<&'a Value> {
        let (head, rest) = match expr.split_once('.') {
            Some((head, rest)) => (head, Some(rest)),
            None => (expr, None),
        };
        let (scopes, in_use) = self.scopes(at);
        for (loop_path, index) in scopes.iter().filter_map(|path| pass_of(path)) {
            let named = self.loop_entry(loop_path).is_some_and(
                |e| matches!(&e.kind, PlanEntryKind::Loop { each_as: Some(name), .. } if name == head),
            );
            if named {
                return descend(self.item(loop_path, index)?, rest);
            }
        }
        let name = rest.map(|rest| rest.split('.').next().unwrap_or(rest));
        match (head, name) {
            ("prime", Some(name)) => scopes
                .iter()
                .find(|scope| self.at(scope).is_some_and(|v| v.get(name).is_some()))
                .filter(|scope| !self.model.is_waiting_saved_node(&format!("{scope}.{name}")))
                .and_then(|scope| descend(self.at(scope)?, rest)),
            ("input", Some(name)) if in_use => {
                let use_path = scopes.last()?;
                let (_, given) = self
                    .use_inputs(use_path)?
                    .iter()
                    .find(|(given, _)| given == name)?;
                let value = match given {
                    UseInput::Value(value) => value,
                    UseInput::Rendered => return None,
                    UseInput::From(path) => self.lookup(path, use_path.rsplit_once('.')?.0)?,
                };
                descend(value, rest?.split_once('.').map(|(_, deeper)| deeper))
            }
            _ if in_use => None,
            _ => self.at(expr),
        }
    }

    /// `label` as pass `index` renders it; `None` when a name in it
    /// isn't known.
    fn render(&self, label: &str, loop_path: &str, index: u64) -> Option<String> {
        let pass = format!("{loop_path}.iter_{index}");
        let mut root = Dict::new();
        let position = serde_json::json!({ "index": index });
        root.insert("iter".into(), template_value(&position));
        for expr in names_in(label) {
            let head = expr.split('.').next().unwrap_or(expr);
            if head == "iter" {
                continue;
            }
            let value = template_value(self.lookup(expr, &pass)?);
            let names: Vec<&str> = expr.split('.').collect();
            insert_at(&mut root, &names, value);
        }
        let rendered = electricity_template::render_template_with_escape(
            label,
            &TemplateValue::Dict(root),
            "label",
            false,
        )
        .ok()?;
        Some(electricity_template::clean_label(&rendered)).filter(|name| !name.is_empty())
    }
}

/// The dotted names in `label`'s tags. A name inside a section is
/// looked up from the label's own scope too, so a label with one that
/// only the section has is not known.
fn names_in(label: &str) -> Vec<&str> {
    label
        .split("{{")
        .skip(1)
        .filter_map(|tag| tag.split("}}").next())
        .map(|tag| tag.trim_matches(|c: char| c.is_whitespace() || "{}&#^".contains(c)))
        .filter(|name| !name.is_empty() && !name.starts_with(['/', '!']))
        .collect()
}

fn insert_at(root: &mut Dict, names: &[&str], value: TemplateValue) {
    let [name, deeper @ ..] = names else {
        return;
    };
    let key = TemplateValue::from(*name);
    if deeper.is_empty() {
        root.insert(key, value);
        return;
    }
    let mut inner = match root.get(&key) {
        Some(TemplateValue::Dict(inner)) => inner.clone(),
        _ => Dict::new(),
    };
    insert_at(&mut inner, deeper, value);
    root.insert(key, TemplateValue::Dict(inner));
}

fn template_value(json: &Value) -> TemplateValue {
    match json {
        Value::Null => TemplateValue::None,
        Value::Bool(b) => TemplateValue::from(*b),
        Value::Number(n) => match n.as_i64() {
            Some(n) => TemplateValue::from(n),
            None => TemplateValue::from(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => TemplateValue::from(s.as_str()),
        Value::Array(items) => {
            TemplateValue::from(items.iter().map(template_value).collect::<Vec<_>>())
        }
        Value::Object(map) => TemplateValue::from(
            map.iter()
                .map(|(k, v)| (TemplateValue::from(k.as_str()), template_value(v)))
                .collect::<Dict>(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan(files: &[(&str, &str)]) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let main = dir.path().join(files[0].0);
        let program = crate::plan::compile(&main, None, &indexmap::IndexMap::new()).unwrap();
        PlanTree::from_program(&program)
    }

    fn body(names: &str) -> String {
        format!("{names}\n        body:\n          - {{type: prompt, name: go, template: hi}}\n")
    }

    /// A `use` child's loop reads the child's input, and a loop inside
    /// its pass reads the pass's own steps and its item.
    #[test]
    fn a_waiting_pass_is_named_in_its_own_scope() {
        let main = "name: main\ninterface:\n  inputs:\n    places: {type: array}\neffects:\n  - type: use\n    name: build\n    path: child.yml\n    inputs:\n      repos: {from: input.places}\n";
        let child = format!(
            "name: child\ninterface:\n  inputs:\n    repos: {{type: array}}\n    checks: {{type: array, default: [lint, links]}}\neffects:\n  - type: loop\n    name: repos\n    flow: tree\n    max_concurrency: 2\n    each: {{in: input.repos, as: repo}}\n    label: \"{{{{repo.name}}}}\"\n    body:\n      - {{type: prompt, name: list, template: hi}}\n      - type: loop\n        name: edits\n        each: {{in: prime.list.value, as: file}}\n        label: \"{{{{repo.name}}}}: {{{{file.path}}}} & {{{{iter.index}}}}\"{}      - type: loop\n        name: files\n        each: {{in: repo.files, as: file}}{}      - type: loop\n        name: checks\n        each: {{in: input.checks, as: check}}{}",
            body(""),
            body(""),
            body("")
        );
        let plan = plan(&[("main.yml", main), ("child.yml", &child)]);
        let state = json!({
            "input": {"places": [
                {"name": "a", "files": ["one.rs", "two.rs"]},
                {"name": "b", "files": ["three.rs"]},
            ]},
            "prime": {"build": {"repos": {"iter_1": {
                "list": {"value": [{"path": "x"}, {"path": "y"}]},
            }}}},
        });
        let name =
            |path: &str, index| waiting_pass_name(path, index, &plan, &state, &RunModel::new());
        assert_eq!(name("prime.build.repos", 1).as_deref(), Some("b"));
        assert_eq!(name("prime.build.repos", 2), None);
        let pass = "prime.build.repos.iter_1";
        assert_eq!(
            name(&format!("{pass}.edits"), 1).as_deref(),
            Some("b: y & 1")
        );
        assert_eq!(
            name(&format!("{pass}.files"), 0).as_deref(),
            Some("three.rs")
        );
        assert_eq!(name(&format!("{pass}.checks"), 1).as_deref(), Some("links"));
        // Its list isn't made yet.
        assert_eq!(name("prime.build.repos.iter_0.edits", 0), None);
    }

    /// An item that isn't text has no name of its own without a label
    /// that reads it.
    #[test]
    fn a_waiting_pass_without_a_label_is_named_by_its_text_item() {
        let main = format!(
            "name: main\ninterface:\n  inputs:\n    topics: {{type: array}}\neffects:\n      - type: loop\n        name: drafts\n        each: {{in: input.topics, as: topic}}{}",
            body("")
        );
        let plan = plan(&[("main.yml", &main)]);
        let state = json!({"input": {"topics": ["roof", {"name": "wall"}]}});
        let model = RunModel::new();
        assert_eq!(
            waiting_pass_name("prime.drafts", 0, &plan, &state, &model).as_deref(),
            Some("roof")
        );
        assert_eq!(
            waiting_pass_name("prime.drafts", 1, &plan, &state, &model),
            None
        );
    }

    /// A name is rendered once for a state, and what an earlier run
    /// saved names nothing until this run has made it again.
    #[test]
    fn a_waiting_pass_is_named_from_this_runs_own_newest_state() {
        let main = format!(
            "name: main\neffects:\n      - {{type: prompt, name: list, template: hi}}\n      - type: loop\n        name: drafts\n        each: {{in: prime.list.value, as: topic}}{}",
            body("")
        );
        let plan = plan(&[("main.yml", &main)]);
        let state = |topic: &str, listed_at: &str| {
            json!({
                "runtime": {"last_run": {"started_at": "2026-01-02T00:00:00Z"}},
                "prime": {
                    "meta": {"created_at": "2026-01-02T00:00:00Z"},
                    "list": {"value": [topic], "meta": {"created_at": listed_at, "completed_at": listed_at}},
                },
            })
        };
        let (old, new) = (
            state("old", "2026-01-01T00:00:00Z"),
            state("new", "2026-01-02T00:00:05Z"),
        );
        let mut model = RunModel::new();
        let running = crate::model::ProcessState::Running;
        let name =
            |model: &RunModel, state| model.waiting_pass_name("prime.drafts", 0, &plan, state);
        assert_eq!(name(&model, &old).as_deref(), Some("old"));
        assert_eq!(name(&model, &new).as_deref(), Some("old"));
        model.note_new_state();
        assert_eq!(name(&model, &new).as_deref(), Some("new"));
        model.observe_event(&crate::observe::Event::Start {
            ts: "2026-01-02T00:00:01Z".to_string(),
            id: None,
            path: "prime.list".to_string(),
            label: None,
        });
        model.observe(&old, &plan, running);
        assert_eq!(name(&model, &old), None);
    }
}
