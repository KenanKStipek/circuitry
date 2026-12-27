//! Ports `core/cycle_check.py`'s `detect_cycles` -- a static
//! `use` cycle walk over `path:`/`orchestration:`/`ref:` references
//! (`inline:` uses are skipped, the
//! same way Python's own `collect_use_refs` skips them: an inline
//! document's content only exists after its Mustache tags render, which
//! a static walk cannot see).
//!
//! A child is found with [`crate::use_children::follow_use`] and read the
//! way `core/cycle_check.py::load_orch` reads it; an unreadable or
//! unparseable child counts as an empty document (`{}`), never a hard error.
//!
//! Called from `pipeline.rs`, after a document compiles, in
//! both `check_for_run` and `check_report` -- mirroring
//! `cli/runtime_shim.py`'s own two calls to `core/cycle_check.py`'s
//! `detect_cycles`, right after the concurrency-group check
//! ([`crate::groups::unknown_group_errors`]).
//!
//! # Known divergences
//!
//! - **Non-UTF-8 content.** Python's `path.read_text(encoding="utf-8")`
//!   raises `UnicodeDecodeError` uncaught here (not a `yaml.YAMLError`,
//!   so `load_orch`'s own `except (OSError, yaml.YAMLError)` doesn't
//!   catch it) -- an existing Circuitry edge case this port does not
//!   reproduce; a non-UTF-8 child is treated as unreadable (empty)
//!   rather than propagating a hard error.

use crate::CompileError;
use crate::document_text::Entry;
use crate::finding::Code;
use crate::library_sources::{Registry, wrong_source};
use crate::prompt_files::document_path;
use crate::use_children::{Kind, collect_use_refs, follow_use, load_child, named_children, start};
use electricity_value::Value;
use std::collections::HashMap;
use std::path::Path;

/// Three-color DFS cycle search, ported from
/// `core/cycle_check.py::detect_cycles`'s own `visit` closure.
struct Search<'a> {
    registry: Registry<'a>,
    /// A config's own `runtime:` block.
    runtime: Option<&'a Value>,
    color: HashMap<String, u8>,
    parent_chain: Vec<String>,
    cache: HashMap<String, Value>,
    /// What the root's own step names that leads into the cycle.
    leads_there: Option<(Kind, String)>,
}

impl Search<'_> {
    fn visit(
        &mut self,
        document: &Value,
        identity: &str,
        folder: Option<&Path>,
        came_in: Option<&Path>,
    ) -> Option<Vec<String>> {
        match self.color.get(identity).copied().unwrap_or(0) {
            1 => {
                let chain = &self.parent_chain;
                let idx = chain.iter().position(|p| p == identity).unwrap_or(0);
                let mut cycle: Vec<String> = chain[idx..].to_vec();
                cycle.push(identity.to_string());
                return Some(cycle);
            }
            2 => return None,
            _ => {}
        }

        self.color.insert(identity.to_string(), 1);
        self.parent_chain.push(identity.to_string());
        let is_root = self.parent_chain.len() == 1;
        let cycle = collect_use_refs(document).iter().find_map(|named| {
            let registry = Some(&self.registry);
            let found = follow_use(named, folder, came_in, registry, self.runtime)?;
            let identity = found.file.path.to_string_lossy().to_string();
            let child = self
                .cache
                .entry(identity.clone())
                .or_insert_with(|| load_child(&found.file.named))
                .clone();
            let (folder, came_in) = (found.file.path.parent(), found.came_in.as_deref());
            let cycle = self.visit(&child, &identity, folder, came_in)?;
            if is_root {
                self.leads_there = Some(named.clone());
            }
            Some(cycle)
        });
        self.parent_chain.pop();
        self.color.insert(identity.to_string(), 2);
        cycle
    }
}

/// A `Cycle: a → b → a` error among *document*'s `use` effects, if any
/// -- ported from `core/cycle_check.py::detect_cycles` (see this
/// module's own docs for the divergences from the Python reference).
///
/// *entry* is where the entry document is, its path as given (Python's
/// `root_path`) -- `None` for a document with no
/// path of its own (generated at run time, or with no path at all).
/// Matching `detect_cycles(root_orch, root_path=...)` exactly: the
/// root's own node identity is its path's resolved (symlink-
/// following) form, so a `use` cycle that loops back through the
/// *entry* document itself -- not just among its children -- is
/// caught; and a `path:`/`orchestration:` child of the root resolves
/// against that form's parent directory, as it does in a run. A text that stands
/// for a document ([`Entry::Text`]) has the directory alone: a child that uses
/// that path gets the file there, which is a cycle only if the file leads back.
///
/// *came_in* is the folder that a library's document came in: it finds its
/// own files there first. *runtime* is a config's own `runtime:` block, whose
/// sources say what a `ref:` leads to; a mistake in them is an error, too.
pub fn detect_cycles(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Result<(), CompileError> {
    let root_identity = match entry.and_then(Entry::file) {
        Some(path) => document_path(path).to_string_lossy().into_owned(),
        None => "<root>".to_string(),
    };
    let (folder, came_in) = start(entry, came_in, runtime);
    let mut search = Search {
        registry: Registry::from_runtime(runtime).map_err(wrong_source)?,
        runtime,
        color: HashMap::new(),
        parent_chain: Vec::new(),
        cache: HashMap::new(),
        leads_there: None,
    };
    if let Some(cycle) = search.visit(
        document,
        &root_identity,
        folder.as_deref(),
        came_in.as_deref(),
    ) {
        let steps = named_children(document, false).into_iter();
        let step = search.leads_there.and_then(|(kind, value)| {
            let mut steps = steps.filter(|step| step.kind() == kind && step.value == value);
            steps.next()
        });
        let message = format!("Cycle: {}", cycle.join(" → "));
        let error = CompileError::new(Code::UseCycle, "", message);
        return Err(match step {
            Some(step) => error.in_step(&step.place),
            None => error,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::detect_cycles;
    use crate::document_text::Entry;
    use electricity_value::{Dict, Value};
    use std::fs;
    use std::path::PathBuf;

    fn use_effect(name: &str, path: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("type".to_string()),
            Value::Str("use".to_string()),
        );
        dict.insert(Value::Str("name".to_string()), Value::Str(name.to_string()));
        dict.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        Value::Dict(dict)
    }

    fn doc_with_effects(effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    /// A not-necessarily-existing entry path inside *dir*: every
    /// existing test here only needs *its* `.parent()` (always `dir`,
    /// whether or not the file itself exists), not its resolved
    /// identity -- that only matters for the self-cycle tests below,
    /// which write the entry file for real.
    fn entry_at(dir: &std::path::Path) -> PathBuf {
        dir.join("root.yaml")
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "electricity-cycles-test-{tag}-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_use_effects_is_fine() {
        let document = doc_with_effects(vec![]);
        let dir = tmp_dir("none");
        assert!(detect_cycles(&document, Some(Entry::File(&entry_at(&dir))), None, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unresolvable_reference_is_not_a_cycle() {
        let document = doc_with_effects(vec![use_effect("sub", "does-not-exist.yaml")]);
        let dir = tmp_dir("unresolvable");
        assert!(detect_cycles(&document, Some(Entry::File(&entry_at(&dir))), None, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_two_hop_cycle_among_children_is_detected() {
        let dir = tmp_dir("two-hop");
        fs::write(
            dir.join("a.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: b.yaml\n",
        )
        .unwrap();
        fs::write(
            dir.join("b.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: a.yaml\n",
        )
        .unwrap();

        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);
        let err =
            detect_cycles(&document, Some(Entry::File(&entry_at(&dir))), None, None).unwrap_err();
        assert!(err.0.starts_with("Cycle: "));
        assert!(err.0.contains(" → "));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_acyclic_chain_is_fine() {
        let dir = tmp_dir("chain");
        fs::write(
            dir.join("a.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: b.yaml\n",
        )
        .unwrap();
        fs::write(dir.join("b.yaml"), "effects: []\n").unwrap();

        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);
        assert!(detect_cycles(&document, Some(Entry::File(&entry_at(&dir))), None, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_child_counts_as_empty_not_an_error() {
        let dir = tmp_dir("unreadable");
        fs::write(dir.join("a.yaml"), "not: [valid: yaml:\n").unwrap();

        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);
        assert!(detect_cycles(&document, Some(Entry::File(&entry_at(&dir))), None, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_uses_are_not_followed() {
        let mut inline_effect = Dict::new();
        inline_effect.insert(
            Value::Str("type".to_string()),
            Value::Str("use".to_string()),
        );
        inline_effect.insert(Value::Str("name".to_string()), Value::Str("s".to_string()));
        inline_effect.insert(
            Value::Str("inline".to_string()),
            Value::Str("effects: []".to_string()),
        );
        let document = doc_with_effects(vec![Value::Dict(inline_effect)]);
        let dir = tmp_dir("inline");
        assert!(detect_cycles(&document, Some(Entry::File(&entry_at(&dir))), None, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_document_that_uses_itself_is_a_cycle() {
        let dir = tmp_dir("self-cycle");
        let entry = dir.join("root.yaml");
        fs::write(
            &entry,
            "effects:\n  - type: use\n    name: s\n    path: root.yaml\n",
        )
        .unwrap();

        let document = doc_with_effects(vec![use_effect("s", "root.yaml")]);
        let err = detect_cycles(&document, Some(Entry::File(&entry)), None, None).unwrap_err();
        assert!(err.0.starts_with("Cycle: "));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cycle_through_the_entry_document_itself_is_detected() {
        let dir = tmp_dir("entry-cycle");
        let entry = dir.join("root.yaml");
        fs::write(
            &entry,
            "effects:\n  - type: use\n    name: s\n    path: a.yaml\n",
        )
        .unwrap();
        fs::write(
            dir.join("a.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: root.yaml\n",
        )
        .unwrap();

        let document = doc_with_effects(vec![use_effect("s", "a.yaml")]);
        let err = detect_cycles(&document, Some(Entry::File(&entry)), None, None).unwrap_err();
        assert!(err.0.starts_with("Cycle: "));
        assert!(err.0.contains(" → "));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cycle_through_the_entry_document_is_caught_from_the_other_side_too() {
        let dir = tmp_dir("entry-cycle-other-side");
        let entry = dir.join("a.yaml");
        fs::write(
            &entry,
            "effects:\n  - type: use\n    name: s\n    path: root.yaml\n",
        )
        .unwrap();
        fs::write(
            dir.join("root.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: a.yaml\n",
        )
        .unwrap();

        let document = doc_with_effects(vec![use_effect("s", "root.yaml")]);
        let err = detect_cycles(&document, Some(Entry::File(&entry)), None, None).unwrap_err();
        assert!(err.0.starts_with("Cycle: "));
        assert!(err.0.contains(" → "));
        let _ = fs::remove_dir_all(&dir);
    }

    /// What uses the path that a text stands for gets the file there (#1130).
    #[test]
    fn a_text_is_in_a_cycle_only_when_the_file_leads_back_to_itself() {
        let dir = tmp_dir("text");
        let issue = dir.join("root.yaml");
        let uses = |path: &str| format!("effects: [{{type: use, name: s, path: {path}}}]\n");
        fs::write(dir.join("a.yaml"), uses("root.yaml")).unwrap();
        let document = doc_with_effects(vec![use_effect("s", "a.yaml")]);
        let cycle = || detect_cycles(&document, Some(Entry::Text(&issue)), None, None);

        assert!(cycle().is_ok(), "the file isn't there");
        fs::write(&issue, "effects: []\n").unwrap();
        assert!(cycle().is_ok(), "the file uses nothing");
        fs::write(&issue, uses("a.yaml")).unwrap();
        assert!(cycle().unwrap_err().0.starts_with("Cycle: "));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_duplicate_key_in_a_child_does_not_hide_a_cycle_through_it() {
        let dir = tmp_dir("dup-key-child");
        // `name` repeated: Circuitry's own main loader would reject this
        // outright, but `core/cycle_check.py::load_orch` reads a `use`
        // child with plain `yaml.safe_load` (last key wins), so the
        // cycle through it is still real.
        fs::write(
            dir.join("a.yaml"),
            "effects:\n  - type: use\n    name: s\n    name: s\n    path: b.yaml\n",
        )
        .unwrap();
        fs::write(
            dir.join("b.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: a.yaml\n",
        )
        .unwrap();

        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);
        let err =
            detect_cycles(&document, Some(Entry::File(&entry_at(&dir))), None, None).unwrap_err();
        assert!(err.0.starts_with("Cycle: "));
        let _ = fs::remove_dir_all(&dir);
    }
}
