//! Ports `core/cycle_check.py`'s `detect_cycles` -- a static
//! `use` cycle walk over `path:`/`orchestration:` references (`ref:` is
//! rejected at compile time, DESIGN.md §4, so there is no library
//! lookup and no `ref:` edge to walk; `inline:` uses are skipped, the
//! same way Python's own `collect_use_refs` skips them: an inline
//! document's content only exists after its Mustache tags render, which
//! a static walk cannot see).
//!
//! A child is read the way `core/cycle_check.py::load_orch` reads it:
//! absolute path, then the working directory (the same filesystem
//! check -- a relative path that exists is found either way), then the
//! parent document's directory; an unreadable or unparseable child
//! counts as an empty document (`{}`), never a hard error.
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
use crate::use_children::{collect_use_paths, load_child, resolve_reference};
use electricity_value::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Three-color DFS cycle search starting from *document*, ported from
/// `core/cycle_check.py::detect_cycles`'s own `visit` closure.
fn visit(
    document: &Value,
    identity: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
    color: &mut HashMap<String, u8>,
    parent_chain: &mut Vec<String>,
    cache: &mut HashMap<String, Value>,
) -> Option<Vec<String>> {
    match color.get(identity).copied().unwrap_or(0) {
        1 => {
            let idx = parent_chain.iter().position(|p| p == identity).unwrap_or(0);
            let mut cycle: Vec<String> = parent_chain[idx..].to_vec();
            cycle.push(identity.to_string());
            return Some(cycle);
        }
        2 => return None,
        _ => {}
    }

    color.insert(identity.to_string(), 1);
    parent_chain.push(identity.to_string());

    let result = (|| {
        for value in collect_use_paths(document) {
            let Some(resolved) = resolve_reference(&value, parent_dir, came_in) else {
                continue;
            };
            let child_identity = resolved.to_string_lossy().to_string();
            if !cache.contains_key(&child_identity) {
                let child = load_child(&resolved);
                cache.insert(child_identity.clone(), child);
            }
            let child_document = cache.get(&child_identity).expect("just inserted").clone();
            let child_parent_dir = resolved.parent().map(PathBuf::from);
            if let Some(cycle) = visit(
                &child_document,
                &child_identity,
                child_parent_dir.as_deref(),
                came_in,
                color,
                parent_chain,
                cache,
            ) {
                return Some(cycle);
            }
        }
        None
    })();

    parent_chain.pop();
    color.insert(identity.to_string(), 2);
    result
}

/// A `Cycle: a → b → a` error among *document*'s `use` effects, if any
/// -- ported from `core/cycle_check.py::detect_cycles` (see this
/// module's own docs for the divergences from the Python reference).
///
/// *entry_path* is the entry document's own path as given (Python's
/// `root_path`, e.g. `req.orchestration_path` at
/// `cli/runtime_shim.py:786`/`:1394`) -- `None` for a document with no
/// path of its own (generated at run time, or with no path at all).
/// Matching `detect_cycles(root_orch, root_path=...)` exactly: the
/// root's own node identity is *entry_path*'s resolved (symlink-
/// following) form, so a `use` cycle that loops back through the
/// *entry* document itself -- not just among its children -- is
/// caught; and a `path:`/`orchestration:` child of the root resolves
/// against *entry_path*'s own (unresolved) parent directory, same as
/// Python's `root_path.parent` -- not a resolved/canonicalized form,
/// so an entry document reached through a symlink still resolves a
/// sibling reference against the symlink's own directory, the same
/// directory the link's target's siblings are *not* necessarily in.
///
/// *came_in* is the folder that a library's document came in: it finds its
/// own files there first.
pub fn detect_cycles(
    document: &Value,
    entry_path: Option<&Path>,
    came_in: Option<&Path>,
) -> Result<(), CompileError> {
    let root_identity = match entry_path {
        Some(path) => path
            .canonicalize()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string_lossy().into_owned()),
        None => "<root>".to_string(),
    };
    let root_parent_dir = entry_path.and_then(Path::parent).map(PathBuf::from);
    let mut color = HashMap::new();
    let mut parent_chain = Vec::new();
    let mut cache = HashMap::new();
    if let Some(cycle) = visit(
        document,
        &root_identity,
        root_parent_dir.as_deref(),
        came_in,
        &mut color,
        &mut parent_chain,
        &mut cache,
    ) {
        return Err(CompileError(format!("Cycle: {}", cycle.join(" → "))));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::detect_cycles;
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
        assert!(detect_cycles(&document, Some(&entry_at(&dir)), None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unresolvable_reference_is_not_a_cycle() {
        let document = doc_with_effects(vec![use_effect("sub", "does-not-exist.yaml")]);
        let dir = tmp_dir("unresolvable");
        assert!(detect_cycles(&document, Some(&entry_at(&dir)), None).is_ok());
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
        let err = detect_cycles(&document, Some(&entry_at(&dir)), None).unwrap_err();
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
        assert!(detect_cycles(&document, Some(&entry_at(&dir)), None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_child_counts_as_empty_not_an_error() {
        let dir = tmp_dir("unreadable");
        fs::write(dir.join("a.yaml"), "not: [valid: yaml:\n").unwrap();

        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);
        assert!(detect_cycles(&document, Some(&entry_at(&dir)), None).is_ok());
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
        assert!(detect_cycles(&document, Some(&entry_at(&dir)), None).is_ok());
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
        let err = detect_cycles(&document, Some(&entry), None).unwrap_err();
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
        let err = detect_cycles(&document, Some(&entry), None).unwrap_err();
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
        let err = detect_cycles(&document, Some(&entry), None).unwrap_err();
        assert!(err.0.starts_with("Cycle: "));
        assert!(err.0.contains(" → "));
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
        let err = detect_cycles(&document, Some(&entry_at(&dir)), None).unwrap_err();
        assert!(err.0.starts_with("Cycle: "));
        let _ = fs::remove_dir_all(&dir);
    }
}
