//! `core/cycle_check.py::check_use_path_children`: whether each document that
//! a document uses by its path is there, parses, checks and compiles, as a run
//! would have it (#832, #1087), and whether each tool exists in those of a
//! library, too (#1110).

use crate::finding::{Code, Finding, messages};
use crate::library_sources::{Entry, Registry};
use crate::prompt_files::document_path;
use crate::use_children::{
    NamedChild, all_children, find_file, find_orchestration_file, follow_use, load_child,
    not_found_message, parse_inline, start, two_files_warning,
};
use crate::{
    DocumentOrigin, compile_document, document_rules, document_text, groups, library, project_root,
    provider_names, tool_param_check,
};
use electricity_value::Value;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// The errors, and the warnings about what an `on_error` on the way there
/// lets go on. *path* is the document's own, *trusted* whether it is the
/// user's own, *runtime* what a run of it would have.
pub(crate) fn child_findings(
    document: &Value,
    path: &Path,
    trusted: bool,
    runtime: Option<&Value>,
    known_groups: &BTreeSet<String>,
) -> (Vec<Finding>, Vec<Finding>) {
    let own_path = document_path(path);
    let (folder, came_in) = start(Some(document_text::Entry::File(path)), None, runtime);
    let mut check = ChildCheck {
        runtime,
        known_groups,
        root: own_path.clone(),
        seen: HashSet::new(),
        seen_entries: HashSet::new(),
        found: Vec::new(),
        two_files: Vec::new(),
        root_step: None,
    };
    let using = Using {
        folder: folder.clone(),
        trusted,
        label: own_path.to_string_lossy().into_owned(),
        tolerant: false,
        came_in,
    };
    check.visit(document, &using);

    let root_folder = folder.unwrap_or_default();
    let (mut errors, mut warnings) = (Vec::new(), check.two_files);
    for found in check.found {
        let shown = match Path::new(&found.label).strip_prefix(&root_folder) {
            Ok(inside) => inside.to_string_lossy().into_owned(),
            Err(_) => found.label,
        };
        let sentence = format!("{shown}: {}", found.message);
        let finding = Finding::at(found.place, Code::ChildDocument, sentence);
        match found.tolerant {
            true => warnings.push(finding),
            false => errors.push(finding),
        }
    }
    (errors, warnings)
}

/// A document that uses others.
struct Using {
    folder: Option<PathBuf>,
    trusted: bool,
    label: String,
    /// Whether an `on_error` on the way to it lets the run go on.
    tolerant: bool,
    /// The folder it came in, for a library's.
    came_in: Option<PathBuf>,
}

struct Problem {
    label: String,
    message: String,
    tolerant: bool,
    place: String,
}

struct ChildCheck<'a> {
    runtime: Option<&'a Value>,
    known_groups: &'a BTreeSet<String>,
    root: PathBuf,
    /// The file, whether it is tolerated and whether it is validated: a run
    /// loads it anew for each `use`.
    seen: HashSet<(PathBuf, bool, bool)>,
    seen_entries: HashSet<(PathBuf, bool, bool)>,
    found: Vec<Problem>,
    /// The warnings about a path that is one file beside the document and
    /// another in the working directory.
    two_files: Vec<Finding>,
    /// Where the step of the first document is that is being followed.
    root_step: Option<String>,
}

impl ChildCheck<'_> {
    /// The same problem is told once: as an error if any way to it is one.
    fn report(&mut self, tolerant: bool, label: &str, message: String) {
        let same = |found: &Problem| found.label == label && found.message == message;
        if let Some(index) = self.found.iter().position(same) {
            if tolerant || !self.found[index].tolerant {
                return;
            }
            self.found.remove(index);
        }
        self.found.push(Problem {
            label: label.to_string(),
            message,
            tolerant,
            place: self.root_step.clone().unwrap_or_default(),
        });
    }

    fn report_all(&mut self, tolerant: bool, path: &Path, errors: Vec<String>) -> bool {
        if errors.is_empty() {
            return false;
        }
        let shown = path.to_string_lossy();
        self.report_list(tolerant, &shown, &format!("Orchestration {shown}"), errors);
        true
    }

    fn report_list(&mut self, tolerant: bool, label: &str, which: &str, errors: Vec<String>) {
        let listed: Vec<String> = errors.iter().map(|error| format!("  - {error}")).collect();
        let message = format!("{which} validation failed:\n{}", listed.join("\n"));
        self.report(tolerant, label, message);
    }

    fn visit(&mut self, document: &Value, using: &Using) {
        let children = all_children(document, using.tolerant);
        let (files, others): (Vec<_>, Vec<_>) = children
            .iter()
            .partition(|child| !matches!(child.field, "ref" | "inline"));
        let is_root = self.root_step.is_none();
        let (folder, came_in) = (using.folder.as_deref(), using.came_in.as_deref());
        for child in files.into_iter().chain(others) {
            if is_root {
                self.root_step = Some(child.place.clone());
            }
            match child.field {
                "ref" => self.check_entry(child, folder, came_in),
                "inline" => self.check_inline(child, folder, came_in),
                _ => self.check_file(child, using, is_root),
            }
        }
    }

    fn look_for_two_files(&mut self, child: &NamedChild, using: &Using, is_root: bool) {
        let warning = two_files_warning(
            &child.name,
            &child.value,
            Some(Path::new(&using.label)),
            using.folder.as_deref(),
            using.came_in.as_deref(),
        );
        let Some(warning) = warning else {
            return;
        };
        let place = self.root_step.clone().unwrap_or_default();
        let same = |known: &Finding| known.path == place && known.message == warning;
        if !self.two_files.iter().any(same) {
            let mut found = Finding::at(place, Code::AmbiguousPath, warning);
            found.key = is_root.then(|| child.field.to_string());
            self.two_files.push(found);
        }
    }

    fn check_file(&mut self, child: &NamedChild, using: &Using, is_root: bool) {
        let NamedChild {
            value, tolerant, ..
        } = child;
        let came_in = using.came_in.as_deref();
        let mut entry: Option<Entry> = None;
        let find = match child.field {
            "orchestration" => find_orchestration_file,
            _ => find_file,
        };
        let on_disk = find(value, using.folder.as_deref(), came_in);
        if on_disk.is_some() {
            self.look_for_two_files(child, using, is_root);
        }
        if on_disk.is_none() && child.field == "orchestration" {
            let registry = Registry::from_runtime(self.runtime);
            match registry.and_then(|registry| registry.resolve(value)) {
                Ok(found) => entry = found,
                Err(why) => {
                    let message = format!("Use effect '{}': {why}", child.name);
                    return self.report(*tolerant, &using.label, message);
                }
            }
        }
        let Some(named) = on_disk.or_else(|| Some(entry.as_ref()?.path.clone())) else {
            let message = not_found_message(child.field, &child.name, value);
            return self.report(*tolerant, &using.label, message);
        };
        let path = document_path(&named);
        if path == self.root {
            return;
        }
        // A file in the library cache is a library entry, whatever names it.
        let is_entry =
            entry.is_some() || came_in.is_none() && library::is_cached(&path, self.runtime);
        if !self.seen.insert((path.clone(), *tolerant, child.validate)) {
            return;
        }

        let label = path.to_string_lossy().into_owned();
        let document = match crate::load_document(&path) {
            Ok(document @ Value::Dict(_)) => document,
            Ok(_) => return,
            Err(err) => return self.report(*tolerant, &label, err.0),
        };
        if child.validate {
            let errors = crate::structural_errors(&document);
            if self.report_all(*tolerant, &path, errors) {
                return;
            }
        }
        let folder = path.parent().unwrap_or(&path).to_path_buf();
        let fetched = entry.and_then(|entry| entry.fetched);
        let confinement_root = match fetched {
            Some(tree) => tree.folder,
            None => project_root::child_confinement_root(&folder, self.runtime, came_in),
        };
        let trusted = using.trusted && !is_entry;
        let origin = match trusted {
            true => DocumentOrigin::File {
                document_dir: folder.clone(),
                confinement_root,
            },
            false => DocumentOrigin::LimitedFile {
                document_dir: folder.clone(),
                confinement_root,
            },
        };
        let program = match compile_document(&document, &origin) {
            Ok(program) => program,
            Err(err) => return self.report(*tolerant, &label, err.0),
        };
        if !self.known_groups.is_empty() {
            let unknown = groups::unknown_group_findings(&document, &program, self.known_groups);
            if self.report_all(*tolerant, &path, messages(unknown)) {
                return;
            }
        }
        self.look_for_tools(&document, &path, *tolerant);
        let using = Using {
            folder: Some(folder),
            trusted,
            label,
            tolerant: *tolerant,
            came_in: match is_entry {
                true => Some(library::library_root(&path, self.runtime)),
                false => using.came_in.clone(),
            },
        };
        if child.validate {
            let came_in = using.came_in.as_deref();
            self.look_at_rules(&document, &path, *tolerant, came_in);
        }
        self.visit(&document, &using);
    }

    fn look_for_tools(&mut self, document: &Value, path: &Path, tolerant: bool) {
        let mut wrong = provider_names::unknown_tool_findings(document);
        if wrong.is_empty() {
            wrong = tool_param_check::tool_param_findings(document, &|_| false).errors;
        }
        self.report_all(tolerant, path, messages(wrong));
    }

    fn look_at_rules(
        &mut self,
        document: &Value,
        path: &Path,
        tolerant: bool,
        came_in: Option<&Path>,
    ) {
        if !crate::structural_errors(document).is_empty() {
            return; // That is said elsewhere, or not at all.
        }
        let entry = document_text::Entry::File(path);
        let errors = document_rules::rule_errors(document, Some(entry), came_in, self.runtime);
        self.report_all(tolerant, path, errors);
    }

    /// Of a document that is written in its step, without a tag in it, the `rules:` are
    /// looked at, and those of the ones in it. Its paths lead from *folder*.
    fn check_inline(&mut self, child: &NamedChild, folder: Option<&Path>, came_in: Option<&Path>) {
        let text = Some(&child.value).filter(|text| !text.contains("{{"));
        let Some(document) = text.and_then(|text| parse_inline(text)) else {
            return;
        };
        if child.validate && crate::structural_errors(&document).is_empty() {
            let errors =
                document_rules::inline_rule_errors(&document, folder, came_in, self.runtime);
            if !errors.is_empty() {
                let label = format!("inline '{}'", child.name);
                self.report_list(child.tolerant, &label, "Inline orchestration", errors);
            }
        }
        for inner in all_children(&document, child.tolerant) {
            if inner.field == "inline" {
                self.check_inline(&inner, folder, came_in);
            }
        }
    }

    /// A library's document, and what it uses in turn, belongs to somebody
    /// else: only a tool that no computer has is looked for in it, and `params`
    /// that its tool refuses (#1179), and its `rules:`, if the run does. One that
    /// isn't there is preflight's to report.
    fn check_entry(&mut self, child: &NamedChild, folder: Option<&Path>, came_in: Option<&Path>) {
        let Ok(registry) = Registry::from_runtime(self.runtime) else {
            return;
        };
        let named = (child.kind(), child.value.clone());
        let Some(found) = follow_use(&named, folder, came_in, Some(&registry), self.runtime) else {
            return;
        };
        let path = found.file.path;
        let key = (path.clone(), child.tolerant, child.validate);
        if !self.seen_entries.insert(key) {
            return;
        }
        let document = load_child(&found.file.named);
        self.look_for_tools(&document, &path, child.tolerant);
        let came_in = found.came_in.as_deref();
        if child.validate {
            self.look_at_rules(&document, &path, child.tolerant, came_in);
        }
        for inner in all_children(&document, child.tolerant) {
            match inner.field {
                "inline" => self.check_inline(&inner, path.parent(), came_in),
                _ => self.check_entry(&inner, path.parent(), came_in),
            }
        }
    }
}
