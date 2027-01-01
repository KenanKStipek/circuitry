//! Which text a run is of (issue #1225, DESIGN.md §6.3h). A document can be
//! written again while its run goes, or before somebody looks at an earlier
//! run, and the plan of the new text isn't the plan of that run. The state has
//! the hash of the text that ran (`runtime.last_run.document_hash`), so
//! [`text_of_run`] can tell. [`crate::plan::compile_for_run`] asks it for every
//! plan of a run that osi draws.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use electricity_compiler::{
    CheckOptions, DocumentOrigin, DocumentText, Loaded, RunCheckError, file_cache, library,
    prepare_document, prepare_text,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Where the document of a run is looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentOfRun {
    pub file: PathBuf,
    /// The user named *file* as the plan of this run (`osi watch --plan`).
    pub is_from_the_user: bool,
    /// The run's folder, which can have a copy of the text ([`copy_in`]).
    pub run_dir: Option<PathBuf>,
    /// What else is known of the texts that the run began with. They count also when a
    /// file with a prompt of theirs is another one by now, or gone, and none is read:
    /// so it is only for a plan whose prompts nobody is shown.
    pub kept: Vec<KeptText>,
}

/// A text of a run that somebody kept: the document's own, or that of one it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptText {
    /// The document that it is the text of.
    pub file: PathBuf,
    /// The hash that a run of it has in its state ([`crate::plan::PlanTree::used_hashes`]).
    pub hash: String,
    /// Where the text is.
    pub copy: PathBuf,
    /// Which steps ran it when the run began, each with the `use` steps that it is in,
    /// from the outside. None for the document's own.
    pub used_by: Vec<Vec<UseStep>>,
}

/// The copy of a run's text in its own folder. Circuitry Studio and
/// `osi <document>` leave one there.
pub fn copy_in(run_dir: &Path, document: &Path) -> PathBuf {
    let extension = document.extension().unwrap_or("yml".as_ref());
    run_dir.join("document").with_extension(extension)
}

/// A text that is taken for the document at `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunText {
    pub(crate) path: PathBuf,
    /// The file with the text, if it isn't the one at `path`.
    read_from: Option<PathBuf>,
    /// It is a [`KeptText`]: it counts without the files with its prompts.
    is_kept: bool,
}

impl RunText {
    /// `Err` is what the engine says of a document that it can't load. *runtime*
    /// is the config's own block, for where the library cache is.
    pub(crate) fn load(
        &self,
        runtime: Option<&electricity_value::Value>,
    ) -> Result<Loaded, RunCheckError> {
        let path = &self.path;
        let text = self.read_from.as_ref().map(|file| DocumentText {
            bytes: file_cache::read_cached(file).unwrap_or_default(),
            read_from: file.clone(),
        });
        if let Some(text) = text {
            let mut loaded = prepare_text(path, text)?;
            if self.is_kept {
                loaded.origin = DocumentOrigin::Text;
            }
            return Ok(loaded);
        }
        let loaded = prepare_document(path, &CheckOptions::default())?;
        // The files with its prompts can be anywhere in the folder that it came in.
        Ok(match library::is_cached(path, runtime) {
            true => loaded.from_the_library_cache(true, library::library_root(path, runtime)),
            false => loaded,
        })
    }

    fn hash_of_bytes(&self) -> Option<String> {
        let file = self.read_from.as_ref().unwrap_or(&self.path);
        let bytes = file_cache::read_cached(file).ok()?;
        Some(format!("{:x}", Sha256::digest(bytes)))
    }

    fn compared_with(&self, ran: &str, runtime: Option<&electricity_value::Value>) -> Compared {
        if file_cache::read_cached(self.read_from.as_ref().unwrap_or(&self.path)).is_err() {
            return Compared::Missing;
        }
        let is_it = |digest: Option<String>| digest.as_deref() == Some(ran);
        let is_same = match self.load(runtime) {
            // An engine before #407 counted in another way.
            Ok(loaded) => is_it(loaded.content_digest()) || is_it(loaded.legacy_sha256()),
            // The run can have been refused for just that.
            Err(_) => is_it(self.hash_of_bytes()),
        };
        match is_same {
            true => Compared::Same,
            false => Compared::Another,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compared {
    Same,
    Another,
    Missing,
}

/// Why a file isn't the text of the run. The name is the file's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotTheText {
    /// It was, and has been written since.
    Changed(String),
    /// Nothing says that it ever was.
    Another(String),
}

pub(crate) struct TextOfRun {
    /// `None` when no text at hand is the run's.
    pub(crate) text: Option<RunText>,
    /// What there is to say of the file that the plan would be from. The text
    /// can be at hand all the same.
    pub(crate) not_the_text: Option<NotTheText>,
}

/// The hash that an engine writes for *document*, whose text is in *copy*, if that is given. Of
/// one that can't be loaded, and that no engine has a hash for, it is that of its bytes. *config*
/// is the run's.
pub fn hash_of(document: &Path, copy: Option<&Path>, config: Option<&Path>) -> Option<String> {
    let text = RunText {
        path: document.to_path_buf(),
        read_from: copy.map(Path::to_path_buf),
        is_kept: false,
    };
    let _files = file_cache::enter();
    let runtime = crate::plan::config_runtime(config);
    match text.load(runtime.as_ref()) {
        Ok(loaded) => loaded.content_digest(),
        Err(_) => text.hash_of_bytes(),
    }
}

/// The hash of the text that ran. `None` in a state of an old engine.
pub(crate) fn hash_in(state: &Value) -> Option<&str> {
    let hash = state.pointer("/runtime/last_run/document_hash")?.as_str();
    hash.filter(|hash| !hash.is_empty())
}

fn name_of(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The text of the run that wrote *state*. Without a hash in it that is the
/// file, whatever has become of it.
pub(crate) fn text_of_run(
    document: &DocumentOfRun,
    state: Option<&Value>,
    runtime: Option<&electricity_value::Value>,
) -> TextOfRun {
    let file = |path: &Path| RunText {
        path: path.to_path_buf(),
        read_from: None,
        is_kept: false,
    };
    let Some((state, ran)) = state.and_then(|state| Some((state, hash_in(state)?))) else {
        return TextOfRun {
            text: Some(file(&document.file)),
            not_the_text: None,
        };
    };
    let _files = file_cache::enter();
    let named = crate::model::orchestration_path(state).map(Path::new);
    let own = named.filter(|path| path.is_absolute());
    let own = own.unwrap_or(&document.file);
    // What the document names leads from its own path, wherever the text is.
    let text_in = |file: &Path| RunText {
        path: own.to_path_buf(),
        read_from: Some(file.to_path_buf()),
        is_kept: false,
    };
    // `--as` runs the text of another file than the document's.
    let run_as = state.pointer("/runtime/last_run/text_path");
    let run_as = run_as.and_then(Value::as_str).map(Path::new);

    let mut kept = document.kept.iter();
    let is_it = |kept: &&KeptText| kept.hash == ran && kept.copy.is_file();
    if let Some(kept) = kept.find(is_it) {
        return TextOfRun {
            text: Some(RunText {
                is_kept: true,
                ..text_in(&kept.copy)
            }),
            not_the_text: None,
        };
    }

    // First what the run is said to be of, then where else its text can be.
    let (said, name) = if document.is_from_the_user {
        let texts = vec![file(&document.file), text_in(&document.file)];
        (texts, name_of(&document.file))
    } else if let Some(run_as) = run_as {
        (vec![text_in(run_as)], name_of(run_as))
    } else {
        (vec![file(own)], name_of(own))
    };
    let compare = |text: &RunText| text.compared_with(ran, runtime);
    let compared: Vec<Compared> = said.iter().map(compare).collect();
    if let Some(at) = compared.iter().position(|it| *it == Compared::Same) {
        return TextOfRun {
            text: said.into_iter().nth(at),
            not_the_text: None,
        };
    }
    let is_missing = compared.iter().all(|it| *it == Compared::Missing);
    let was_the_runs = !document.is_from_the_user
        || run_as.is_none() && named.is_some_and(|named| name_of(named) == name);
    let not_the_text = match was_the_runs {
        _ if is_missing => None,
        true => Some(NotTheText::Changed(name)),
        false => Some(NotTheText::Another(name)),
    };
    let run_as = run_as.filter(|_| document.is_from_the_user).map(text_in);
    let copy = document.run_dir.as_deref().map(|dir| copy_in(dir, own));
    let elsewhere = run_as.into_iter().chain([file(own)]);
    let mut elsewhere = elsewhere.chain(copy.as_deref().map(text_in));
    if let Some(text) = elsewhere.find(|text| compare(text) == Compared::Same) {
        return TextOfRun {
            text: Some(text),
            not_the_text,
        };
    }
    if not_the_text.is_some() {
        return TextOfRun {
            text: None,
            not_the_text,
        };
    }
    // Nothing is where the text was. With no file to read, the plan's compiler
    // says so; a file that wasn't the run's to begin with isn't its plan.
    let main = file(&document.file);
    match compare(&main) {
        Compared::Missing => TextOfRun {
            text: Some(main),
            not_the_text: None,
        },
        _ => TextOfRun {
            text: None,
            not_the_text: Some(NotTheText::Another(name_of(&document.file))),
        },
    }
}

/// What osi says of the texts that aren't the run's any more: the document's
/// own, and those of the documents that it uses, *used*.
pub(crate) fn sentence(document: Option<&NotTheText>, used: &[String]) -> Option<String> {
    let mut changed: Vec<&str> = Vec::new();
    let mut sentences: Vec<String> = Vec::new();
    match document {
        Some(NotTheText::Changed(name)) => changed.push(name),
        Some(NotTheText::Another(name)) => {
            sentences.push(format!("{name} isn't the text that this run began with"));
        }
        None => {}
    }
    for name in used {
        if !changed.contains(&name.as_str()) {
            changed.push(name);
        }
    }
    let verb = if changed.len() == 1 { "has" } else { "have" };
    if let Some((last, others)) = changed.split_last() {
        let names = match others {
            [] => last.to_string(),
            others => format!("{} and {last}", others.join(", ")),
        };
        sentences.push(format!("{names} {verb} changed since this run began"));
    }
    (!sentences.is_empty()).then(|| sentences.join("; "))
}

/// A `use` step of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UseStep {
    /// The plan's own path (`iter_*` for every pass).
    pub path: String,
    /// The document, as the step writes it.
    pub document: String,
}

/// The hashes of the documents that a `use` step ran, by the numbers of the passes
/// that it is in (none outside a loop).
pub(crate) type RecordedHashes = BTreeMap<Vec<u64>, String>;

/// What *state* has of the last step of *steps*, which are the `use` steps that it
/// is in, from the outside, and then the step itself. Steps of the same name in
/// `then` and `else` have one path, so a node counts only if it, and each one
/// around it, ran the document that its step names.
pub(crate) fn recorded_hashes(state: &Value, steps: &[UseStep]) -> RecordedHashes {
    let mut nodes = vec![(Vec::new(), state)];
    let mut around = "";
    for step in steps {
        let own = step.path.strip_prefix(around).unwrap_or(&step.path);
        for segment in own.split('.').filter(|segment| !segment.is_empty()) {
            let inside = nodes.into_iter();
            nodes = match segment {
                "iter_*" => inside
                    .flat_map(|(passes, node)| passes_of(passes, node))
                    .collect(),
                name => inside
                    .filter_map(|(passes, node)| Some((passes, node.get(name)?)))
                    .collect(),
            };
        }
        nodes.retain(|(_, node)| {
            let ran = node.pointer("/meta/orchestration").and_then(Value::as_str);
            ran == Some(&step.document)
        });
        around = &step.path;
    }
    let hashes = nodes.into_iter().filter_map(|(passes, node)| {
        let hash = node.pointer("/meta/orchestration_sha256")?.as_str()?;
        Some((passes, hash.to_string()))
    });
    hashes.collect()
}

fn passes_of(around: Vec<u64>, node: &Value) -> impl Iterator<Item = (Vec<u64>, &Value)> {
    let children = node.as_object().into_iter().flatten();
    children.filter_map(move |(key, pass)| {
        let mut passes = around.clone();
        passes.push(crate::render::pass_index(key)?);
        Some((passes, pass))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{LookedAgain, PlanTree, compile_for_run};
    use serde_json::json;

    const SHELL: &str = "type: tool, provider: shell, params: {command: echo}";

    fn steps(names: &[&str]) -> String {
        let steps = names.iter().map(|name| match name.strip_prefix("use:") {
            Some(file) => format!("  - {{name: part, type: use, path: {file}}}\n"),
            None => format!("  - {{name: {name}, {SHELL}}}\n"),
        });
        format!("effects:\n{}", steps.collect::<String>())
    }

    struct Folder(tempfile::TempDir);

    impl Folder {
        fn new() -> Self {
            let folder = Folder(tempfile::tempdir().unwrap());
            std::fs::create_dir(folder.at("run")).unwrap();
            folder
        }

        fn at(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.at(name), text).unwrap();
        }

        /// The document `release.yml`, as Runs has it.
        fn release(&self) -> DocumentOfRun {
            DocumentOfRun {
                file: self.at("release.yml"),
                is_from_the_user: false,
                run_dir: Some(self.at("run")),
                kept: Vec::new(),
            }
        }

        /// The state of a run of the documents as they are now, whose step `part`
        /// used the one named.
        fn ran(&self, used: Option<&str>) -> Value {
            let digest = |name: &str| {
                let path = self.at(name);
                let loaded = prepare_document(&path, &CheckOptions::default()).unwrap();
                loaded.content_digest().unwrap()
            };
            let mut state = json!({
                "input": {},
                "runtime": {"last_run": {
                    "run_id": "run-a",
                    "orchestration_path": self.at("release.yml"),
                    "document_hash": digest("release.yml"),
                }},
                "prime": {},
            });
            if let Some(used) = used {
                let meta = json!({"orchestration": used, "orchestration_sha256": digest(used)});
                state["prime"]["part"] = json!({"value": null, "meta": meta});
            }
            state
        }
    }

    fn plan(document: &DocumentOfRun, state: &Value) -> PlanTree {
        plan_after(document, state, None)
    }

    /// The plan that takes the place of *replaced*.
    fn plan_after(
        document: &DocumentOfRun,
        state: &Value,
        replaced: Option<&PlanTree>,
    ) -> PlanTree {
        compile_for_run(
            document,
            Some(state),
            None,
            &Default::default(),
            None,
            replaced,
        )
        .unwrap_or_else(|err| panic!("{err}"))
    }

    fn has(plan: &PlanTree, step: &str) -> bool {
        plan.match_path(&format!("prime.{step}"))
            .is_some_and(|found| !found.entries.is_empty())
    }

    const RELEASE_CHANGED: &str = "release.yml has changed since this run began";

    #[test]
    fn a_changed_document_has_no_plan_and_the_same_one_has_its_own() {
        let folder = Folder::new();
        folder.write("release.yml", &steps(&["extracted"]));
        let state = folder.ran(None);
        let same = plan(&folder.release(), &state);
        assert!(has(&same, "extracted") && !same.lacks_a_text());
        assert_eq!(same.change_notice(), None);

        folder.write("release.yml", &steps(&["source", "first"]));
        let changed = plan(&folder.release(), &state);
        assert!(!changed.has_plan() && changed.lacks_a_text());
        assert_eq!(changed.change_notice().as_deref(), Some(RELEASE_CHANGED));
        assert!(changed.is_of(&state), "nothing to compile again");

        // Written halfway, it isn't the run's either.
        folder.write("release.yml", "effects: [");
        let broken = plan(&folder.release(), &state);
        assert_eq!(broken.change_notice().as_deref(), Some(RELEASE_CHANGED));
    }

    #[test]
    fn a_changed_file_with_a_prompt_makes_it_another_text() {
        let folder = Folder::new();
        let text = "effects:\n  - {name: ask, type: prompt, template: {file: ask.md}}\n";
        folder.write("release.yml", text);
        folder.write("ask.md", "Which?");
        let state = folder.ran(None);
        assert!(has(&plan(&folder.release(), &state), "ask"));
        folder.write("ask.md", "Who?");
        assert!(plan(&folder.release(), &state).lacks_a_text());
    }

    /// An engine from before the hash was in the state, or one that couldn't
    /// read the file for it.
    #[test]
    fn a_state_without_a_hash_has_the_plan_of_the_file() {
        let folder = Folder::new();
        folder.write("release.yml", &steps(&["extracted"]));
        let mut state = folder.ran(None);
        folder.write("release.yml", &steps(&["source"]));
        for hash in [Value::Null, json!("")] {
            state["runtime"]["last_run"]["document_hash"] = hash;
            let plan = plan(&folder.release(), &state);
            assert!(has(&plan, "source"));
            assert_eq!(plan.change_notice(), None);
        }
    }

    #[test]
    fn a_hash_as_older_engines_counted_it_is_the_files() {
        let folder = Folder::new();
        let text = "effects:\n  - {name: ask, type: prompt, template: {file: ask.md}}\n";
        folder.write("release.yml", text);
        folder.write("ask.md", "Which?");
        let mut state = folder.ran(None);
        let path = folder.at("release.yml");
        let loaded = prepare_document(&path, &CheckOptions::default()).unwrap();
        let older = loaded.legacy_sha256().unwrap();
        assert_ne!(state["runtime"]["last_run"]["document_hash"], json!(older));
        state["runtime"]["last_run"]["document_hash"] = json!(older);
        let plan = plan(&folder.release(), &state);
        assert!(has(&plan, "ask") && plan.is_of(&state));
        assert_eq!(plan.change_notice(), None);
    }

    /// Its steps stay, and it says that the document has changed.
    #[test]
    fn the_copy_in_the_runs_folder_gives_the_plan_of_a_changed_document() {
        let folder = Folder::new();
        folder.write("part.yml", &steps(&["inner"]));
        let text = format!(
            "description: Ships it.\n{}",
            steps(&["old", "use:part.yml"])
        );
        folder.write("release.yml", &text);
        let state = folder.ran(Some("part.yml"));
        folder.write("run/document.yml", &text);
        folder.write("release.yml", &steps(&["new"]));
        let from_copy = plan(&folder.release(), &state);
        assert!(has(&from_copy, "old") && !has(&from_copy, "new"));
        assert!(
            has(&from_copy, "part.inner"),
            "what it names leads from release.yml's folder"
        );
        assert_eq!(from_copy.document_description(), Some("Ships it."));
        assert_eq!(from_copy.change_notice().as_deref(), Some(RELEASE_CHANGED));
        assert!(!from_copy.lacks_a_text());

        // A copy that another run left there is of no use.
        folder.write("run/document.yml", &steps(&["older"]));
        assert!(!plan(&folder.release(), &state).has_plan());

        // A document that is gone hasn't changed.
        folder.write("run/document.yml", &text);
        std::fs::remove_file(folder.at("release.yml")).unwrap();
        let gone = plan(&folder.release(), &state);
        assert!(has(&gone, "old"));
        assert_eq!(gone.change_notice(), None);
        std::fs::remove_file(folder.at("run/document.yml")).unwrap();
        let state = Some(&state);
        let nowhere = compile_for_run(
            &folder.release(),
            state,
            None,
            &Default::default(),
            None,
            None,
        )
        .err();
        let nowhere = nowhere.expect("no text is left").to_string();
        assert!(nowhere.contains("release.yml"), "{nowhere}");
    }

    /// `run changed.yml --as release.yml`: the run was never one of the file at
    /// release.yml.
    #[test]
    fn a_text_that_stood_for_the_document_is_the_runs() {
        let folder = Folder::new();
        folder.write("release.yml", &steps(&["tried"]));
        let mut state = folder.ran(None);
        folder.write("changed.yml", &steps(&["tried"]));
        folder.write("release.yml", &steps(&["saved"]));
        state["runtime"]["last_run"]["text_path"] = json!(folder.at("changed.yml"));
        let tried = plan(&folder.release(), &state);
        assert!(has(&tried, "tried"));
        assert_eq!(tried.change_notice(), None);

        folder.write("changed.yml", &steps(&["again"]));
        let notice = plan(&folder.release(), &state).change_notice();
        let changed = "changed.yml has changed since this run began";
        assert_eq!(notice.as_deref(), Some(changed));

        std::fs::remove_file(folder.at("changed.yml")).unwrap();
        let without = plan(&folder.release(), &state);
        assert!(!without.has_plan());
        let another = "release.yml isn't the text that this run began with";
        assert_eq!(without.change_notice().as_deref(), Some(another));
    }

    #[test]
    fn a_plan_that_the_user_names_is_compared_too() {
        let folder = Folder::new();
        folder.write("release.yml", &steps(&["old"]));
        let state = folder.ran(None);
        folder.write("before.yml", &steps(&["old"]));
        folder.write("release.yml", &steps(&["new"]));
        let named = |name: &str| DocumentOfRun {
            file: folder.at(name),
            is_from_the_user: true,
            run_dir: None,
            kept: Vec::new(),
        };
        // An older version, saved beside it.
        let before = plan(&named("before.yml"), &state);
        assert!(has(&before, "old"));
        assert_eq!(before.change_notice(), None);

        let release = plan(&named("release.yml"), &state).change_notice();
        assert_eq!(release.as_deref(), Some(RELEASE_CHANGED));

        folder.write("other.yml", &steps(&["other"]));
        let other = plan(&named("other.yml"), &state);
        assert!(!other.has_plan());
        let another = "other.yml isn't the text that this run began with";
        assert_eq!(other.change_notice().as_deref(), Some(another));
    }

    #[test]
    fn a_used_document_that_has_changed_is_left_out_by_itself() {
        let folder = Folder::new();
        folder.write("part.yml", &steps(&["old"]));
        folder.write("release.yml", &steps(&["first", "use:part.yml"]));
        let state = folder.ran(Some("part.yml"));
        let same = plan(&folder.release(), &state);
        assert!(has(&same, "part.old") && same.change_notice().is_none());

        folder.write("part.yml", &steps(&["new"]));
        let changed = plan(&folder.release(), &state);
        assert!(has(&changed, "first") && has(&changed, "part"));
        assert!(!has(&changed, "part.new") && changed.lacks_a_text());
        let notice = "part.yml has changed since this run began";
        assert_eq!(changed.change_notice().as_deref(), Some(notice));

        // Before the step has begun, nothing is known of it.
        let before = folder.ran(None);
        let before = plan(&folder.release(), &before);
        assert!(has(&before, "part.new") && before.change_notice().is_none());
    }

    /// osi has read the document, it is written, and then its step begins.
    #[test]
    fn a_used_document_that_was_written_before_its_step_isnt_the_plans() {
        let folder = Folder::new();
        folder.write("part.yml", &steps(&["old"]));
        folder.write("release.yml", &steps(&["use:part.yml"]));
        let before = plan(&folder.release(), &folder.ran(None));
        folder.write("part.yml", &steps(&["new"]));
        let state = folder.ran(Some("part.yml"));
        assert!(!before.is_of(&state));
        let after = plan(&folder.release(), &state);
        assert!(has(&after, "part.new") && after.is_of(&state));
        assert_eq!(after.change_notice(), None);
    }

    #[test]
    fn each_pass_of_a_loop_says_what_its_step_used() {
        let folder = Folder::new();
        folder.write("part.yml", &steps(&["old"]));
        let body = "{name: part, type: use, path: part.yml}";
        let text = format!(
            "effects:\n  - {{name: rounds, type: loop, each: {{in: input.items, as: n}}, body: [{body}]}}\n"
        );
        folder.write("release.yml", &text);
        let mut state = folder.ran(None);
        let used = folder.ran(Some("part.yml"))["prime"]["part"].clone();
        state["prime"]["rounds"] = json!({"meta": {}, "iter_0": {"part": used}});
        let first = plan(&folder.release(), &state);
        assert!(has(&first, "rounds.iter_0.part.old") && first.is_of(&state));

        folder.write("part.yml", &steps(&["new"]));
        let used = folder.ran(Some("part.yml"))["prime"]["part"].clone();
        state["prime"]["rounds"]["iter_1"] = json!({"part": used});
        assert!(!first.is_of(&state), "the second pass used another");
        let both = plan(&folder.release(), &state);
        assert!(!has(&both, "rounds.iter_0.part.new") && both.lacks_a_text());
        assert!(both.is_of(&state));
    }

    /// `then` and `else` with a step `part` of a document each, in the `if`
    /// written as *head*.
    fn a_part_on_both_sides(head: &str) -> String {
        let part = |file: &str| format!("[{{name: part, type: use, path: {file}}}]");
        let (quick, full) = (part("quick.yml"), part("full.yml"));
        format!(
            "effects:\n  - {{type: if, {head}if: {{mode: cel, expr: 'state.input.quick == true'}}, \
             then: {quick}, else: {full}}}\n"
        )
    }

    #[test]
    fn the_side_that_didnt_run_isnt_another_text_of_the_one_that_did() {
        for (head, around) in [("", ""), ("name: route, ", "route.")] {
            let folder = Folder::new();
            folder.write("quick.yml", &steps(&["fast"]));
            folder.write("full.yml", &steps(&["slow"]));
            folder.write("release.yml", &a_part_on_both_sides(head));
            let step = |name: &str| format!("{around}part.{name}");
            let state = |ran: &str| {
                let mut state = folder.ran(Some(ran));
                if !around.is_empty() {
                    let prime = state["prime"].take();
                    state["prime"] = json!({"route": prime});
                }
                state
            };
            for ran in ["quick.yml", "full.yml"] {
                let state = state(ran);
                let mut same = plan(&folder.release(), &state);
                assert_eq!(same.change_notice(), None, "{ran} ran");
                assert!(same.is_of(&state) && !same.lacks_a_text());
                assert!(has(&same, &step("fast")) && has(&same, &step("slow")));
                let again = same.look_again(&folder.release(), &state);
                assert_eq!(again, LookedAgain::Same);
                let before = plan(&folder.release(), &folder.ran(None));
                assert!(before.is_of(&state), "nothing to compile again");
            }

            // Only the one that ran can have changed since.
            let state = state("quick.yml");
            let mut open = plan(&folder.release(), &state);
            folder.write("full.yml", &steps(&["slower"]));
            let again = open.look_again(&folder.release(), &state);
            assert_eq!(again, LookedAgain::Same);
            assert_eq!(plan(&folder.release(), &state).change_notice(), None);
            folder.write("quick.yml", &steps(&["faster"]));
            let changed = plan(&folder.release(), &state);
            let notice = "quick.yml has changed since this run began";
            assert_eq!(changed.change_notice().as_deref(), Some(notice));
            assert!(!has(&changed, &step("faster")) && has(&changed, &step("slower")));
        }
    }

    /// An `inline:` child has a hash, too, and no document's name.
    #[test]
    fn a_child_without_a_file_isnt_another_text_of_the_other_sides() {
        let folder = Folder::new();
        folder.write("full.yml", &steps(&["slow"]));
        let sides = a_part_on_both_sides("");
        let sides = sides.replace("path: quick.yml", "inline: 'effects: []'");
        folder.write("release.yml", &sides);
        let mut state = folder.ran(None);
        let meta = json!({"orchestration": null, "inline": true, "orchestration_sha256": "abc"});
        state["prime"]["part"] = json!({"value": null, "meta": meta});
        let same = plan(&folder.release(), &state);
        assert_eq!(same.change_notice(), None);
        assert!(same.is_of(&state) && has(&same, "part.slow"));
    }

    /// Each side's document uses a `part.yml` of its own folder.
    #[test]
    fn a_step_counts_only_in_the_document_that_ran() {
        let folder = Folder::new();
        for (side, step) in [("quick", "fast"), ("full", "slow")] {
            std::fs::create_dir(folder.at(side)).unwrap();
            folder.write(&format!("{side}/all.yml"), &steps(&["use:part.yml"]));
            folder.write(&format!("{side}/part.yml"), &steps(&[step]));
        }
        let sides = a_part_on_both_sides("");
        let sides = sides.replace("quick.yml", "quick/all.yml");
        folder.write("release.yml", &sides.replace("full.yml", "full/all.yml"));
        let mut state = folder.ran(Some("quick/all.yml"));
        let mut inner = folder.ran(Some("quick/part.yml"))["prime"]["part"].take();
        inner["meta"]["orchestration"] = json!("part.yml");
        state["prime"]["part"]["part"] = inner;
        let same = plan(&folder.release(), &state);
        assert_eq!(same.change_notice(), None);
        assert!(same.is_of(&state));
        assert!(has(&same, "part.part.fast") && has(&same, "part.part.slow"));

        folder.write("quick/part.yml", &steps(&["faster"]));
        let changed = plan(&folder.release(), &state);
        let notice = "part.yml has changed since this run began";
        assert_eq!(changed.change_notice().as_deref(), Some(notice));
        assert!(has(&changed, "part.part.slow") && !has(&changed, "part.part.faster"));
    }

    #[test]
    fn a_used_document_whose_text_is_back_is_in_the_plan_again() {
        let folder = Folder::new();
        folder.write("part.yml", &steps(&["old"]));
        folder.write("release.yml", &steps(&["use:part.yml"]));
        let state = folder.ran(Some("part.yml"));
        folder.write("part.yml", &steps(&["new"]));
        let document = folder.release();
        let mut without = plan(&document, &state);
        assert!(without.lacks_a_text());
        assert_eq!(without.look_again(&document, &state), LookedAgain::Same);
        std::fs::remove_file(folder.at("part.yml")).unwrap();
        assert_eq!(without.look_again(&document, &state), LookedAgain::Same);

        folder.write("part.yml", &steps(&["old"]));
        let again = without.look_again(&document, &state);
        assert_eq!(again, LookedAgain::TextIsBack);
        let back = plan(&document, &state);
        assert!(has(&back, "part.old") && back.change_notice().is_none());
    }

    const INNER_CHANGED: &str = "inner.yml has changed since this run began";

    /// `release.yml` uses `part.yml`, which uses `inner.yml` in its own step
    /// `part`, and then `later.yml`. The state is of the time when all have begun.
    fn a_use_in_a_use(folder: &Folder) -> Value {
        folder.write("inner.yml", &steps(&["old"]));
        folder.write("part.yml", &steps(&["use:inner.yml"]));
        folder.write("later.yml", &steps(&["last"]));
        let later = "  - {name: later, type: use, path: later.yml}\n";
        let release = steps(&["use:part.yml"]) + later;
        folder.write("release.yml", &release);
        let mut state = folder.ran(Some("part.yml"));
        state["prime"]["part"]["part"] = folder.ran(Some("inner.yml"))["prime"]["part"].take();
        state["prime"]["later"] = folder.ran(Some("later.yml"))["prime"]["part"].take();
        state
    }

    /// The state of *state*'s run once the outer step has ended: it has none of
    /// the inner ones any more.
    fn when_the_outer_use_has_ended(state: &Value) -> Value {
        let mut ended = state.clone();
        let outer = ended["prime"]["part"].as_object_mut().unwrap();
        outer.remove("part").expect("the inner step");
        ended
    }

    #[test]
    fn a_changed_document_stays_out_when_the_use_around_it_ends() {
        let folder = Folder::new();
        let running = a_use_in_a_use(&folder);
        let ended = when_the_outer_use_has_ended(&running);
        folder.write("inner.yml", &steps(&["new"]));
        let document = folder.release();
        let mut open = plan(&document, &running);
        assert_eq!(open.change_notice().as_deref(), Some(INNER_CHANGED));
        assert_eq!(open.look_again(&document, &ended), LookedAgain::Same);
        assert_eq!(open.change_notice().as_deref(), Some(INNER_CHANGED));
        assert!(has(&open, "part.part") && !has(&open, "part.part.new"));

        // Its own text can still come back.
        folder.write("inner.yml", &steps(&["old"]));
        let again = open.look_again(&document, &ended);
        assert_eq!(again, LookedAgain::TextIsBack);
        let back = plan_after(&document, &ended, Some(&open));
        assert!(has(&back, "part.part.old") && back.change_notice().is_none());
    }

    /// Another document's text is back, or its step begins with another text.
    #[test]
    fn a_plan_that_compiles_again_knows_what_the_state_has_lost() {
        let folder = Folder::new();
        let running = a_use_in_a_use(&folder);
        let ended = when_the_outer_use_has_ended(&running);
        let document = folder.release();
        let same = plan(&document, &running);
        folder.write("inner.yml", &steps(&["new"]));
        folder.write("later.yml", &steps(&["other"]));
        let mut open = plan(&document, &running);
        folder.write("later.yml", &steps(&["last"]));
        let again = open.look_again(&document, &ended);
        assert_eq!(again, LookedAgain::TextIsBack);
        for replaced in [&open, &same] {
            let again = plan_after(&document, &ended, Some(replaced));
            assert_eq!(again.change_notice().as_deref(), Some(INNER_CHANGED));
            assert!(has(&again, "later.last") && !has(&again, "part.part.new"));
        }
    }

    #[test]
    fn a_document_in_the_plan_has_changed_also_after_the_use_around_it() {
        let folder = Folder::new();
        let running = a_use_in_a_use(&folder);
        let ended = when_the_outer_use_has_ended(&running);
        let document = folder.release();
        let mut open = plan(&document, &running);
        folder.write("inner.yml", &steps(&["new"]));
        let again = open.look_again(&document, &running);
        assert_eq!(again, LookedAgain::NoticeChanged);
        assert_eq!(open.look_again(&document, &ended), LookedAgain::Same);
        assert_eq!(open.change_notice().as_deref(), Some(INNER_CHANGED));
        assert!(has(&open, "part.part.old"));
    }

    /// The pass that ended had the old text, and the one that goes on has the new.
    #[test]
    fn a_later_pass_with_the_new_text_isnt_the_text_of_the_first_one() {
        let folder = Folder::new();
        let first = a_use_in_a_use(&folder)["prime"]["part"].take();
        let body = "{name: part, type: use, path: part.yml}";
        let text = format!(
            "effects:\n  - {{name: rounds, type: loop, each: {{in: input.items, as: n}}, body: [{body}]}}\n"
        );
        folder.write("release.yml", &text);
        let mut state = folder.ran(None);
        state["prime"]["rounds"] = json!({"meta": {}, "iter_0": {"part": first}});
        let document = folder.release();
        folder.write("inner.yml", &steps(&["new"]));
        let mut open = plan(&document, &state);

        let mut second = first.clone();
        second["part"] = folder.ran(Some("inner.yml"))["prime"]["part"].take();
        let rounds = &mut state["prime"]["rounds"];
        rounds["iter_0"]["part"]
            .as_object_mut()
            .unwrap()
            .remove("part");
        rounds["iter_1"] = json!({"part": second});
        assert_eq!(open.look_again(&document, &state), LookedAgain::Same);
        assert_eq!(open.change_notice().as_deref(), Some(INNER_CHANGED));
        assert!(!has(&open, "rounds.iter_0.part.part.new"));
    }

    /// A step that runs again (`retry`) has one hash, the last.
    #[test]
    fn a_step_that_ran_again_is_of_the_text_that_it_ran_last() {
        let folder = Folder::new();
        folder.write("part.yml", &steps(&["old"]));
        folder.write("release.yml", &steps(&["use:part.yml"]));
        let first = folder.ran(Some("part.yml"));
        folder.write("part.yml", &steps(&["new"]));
        let second = folder.ran(Some("part.yml"));
        let document = folder.release();
        let mut open = plan(&document, &first);
        assert!(open.lacks_a_text());
        let again = open.look_again(&document, &second);
        assert_eq!(again, LookedAgain::TextIsBack);
        let after = plan_after(&document, &second, Some(&open));
        assert!(has(&after, "part.new") && after.change_notice().is_none());
    }

    #[test]
    fn looking_again_says_what_has_changed_and_keeps_the_plan() {
        let folder = Folder::new();
        let release = steps(&["use:part.yml"]);
        folder.write("part.yml", &steps(&["old"]));
        folder.write("release.yml", &release);
        let state = folder.ran(Some("part.yml"));
        let document = folder.release();
        let mut own = plan(&document, &state);
        assert_eq!(own.look_again(&document, &state), LookedAgain::Same);

        folder.write("release.yml", &steps(&["new"]));
        folder.write("part.yml", &steps(&["new"]));
        assert_eq!(
            own.look_again(&document, &state),
            LookedAgain::NoticeChanged
        );
        let both = "release.yml and part.yml have changed since this run began";
        assert_eq!(own.change_notice().as_deref(), Some(both));
        assert!(has(&own, "part.old") && !own.lacks_a_text());
        assert_eq!(own.look_again(&document, &state), LookedAgain::Same);

        let mut without = plan(&document, &state);
        assert!(!without.has_plan());
        folder.write("release.yml", &release);
        assert_eq!(
            own.look_again(&document, &state),
            LookedAgain::NoticeChanged
        );
        assert_eq!(
            without.look_again(&document, &state),
            LookedAgain::TextIsBack
        );
    }

    #[test]
    fn the_sentence_names_each_document_once() {
        let used = ["a.yml".to_string(), "b.yml".to_string()];
        let release = NotTheText::Changed("a.yml".to_string());
        let of = |document, used| sentence(document, used);
        assert_eq!(of(None, &[]), None);
        assert_eq!(
            of(Some(&release), &used).as_deref(),
            Some("a.yml and b.yml have changed since this run began")
        );
        let another = NotTheText::Another("c.yml".to_string());
        assert_eq!(
            of(Some(&another), &used[..1]).as_deref(),
            Some(
                "c.yml isn't the text that this run began with; \
                 a.yml has changed since this run began"
            )
        );
    }

    /// The document `release.yml`, with the texts that it and `part.yml` have now
    /// kept as the run's.
    fn with_kept_texts(folder: &Folder) -> DocumentOfRun {
        let began = plan(&folder.release(), &json!({}));
        let own = folder.at("release.yml");
        let own = (own.as_path(), began.document_hash().unwrap(), &[][..]);
        let used = began.used_hashes().into_iter();
        let texts = used.chain([own]).enumerate();
        let kept = texts.map(|(nth, (file, hash, steps))| {
            let copy = folder.at("run").join(format!("{nth}.yml"));
            std::fs::copy(file, &copy).unwrap();
            KeptText {
                file: file.to_path_buf(),
                hash: hash.to_string(),
                copy,
                used_by: vec![steps.to_vec()],
            }
        });
        DocumentOfRun {
            kept: kept.collect(),
            ..folder.release()
        }
    }

    #[test]
    fn a_kept_text_of_a_used_document_stands_for_its_file() {
        let folder = Folder::new();
        folder.write("release.yml", &steps(&["use:part.yml"]));
        folder.write("part.yml", &steps(&["old"]));
        let document = with_kept_texts(&folder);
        let began = folder.ran(None);
        let ran = folder.ran(Some("part.yml"));
        folder.write("part.yml", &steps(&["new"]));
        // A step that hasn't begun, or that a state has no word of any more, too.
        for state in [&ran, &began] {
            let plan = plan(&document, state);
            assert!(has(&plan, "part.old") && !has(&plan, "part.new"));
            assert!(plan.is_of(state));
            assert_eq!(plan.left_out().count(), 0);
            let [used] = &plan.used_texts()[..] else {
                panic!("not one");
            };
            assert_eq!((&*used.path, &*used.document), ("prime.part", "part.yml"));
            let whole = |path: &Path| path.canonicalize().unwrap();
            assert_eq!(whole(&used.file), whole(&folder.at("part.yml")));
            assert_eq!(used.text, steps(&["old"]));
        }
        // It was written before the step began: then that is what ran.
        let before = plan(&document, &began);
        let ran = folder.ran(Some("part.yml"));
        assert!(!before.is_of(&ran));
        let plan = plan_after(&document, &ran, Some(&before));
        assert!(has(&plan, "part.new") && !has(&plan, "part.old"));
        // And once more since.
        folder.write("part.yml", &steps(&["newest"]));
        let plan = plan_after(&document, &ran, Some(&before));
        assert_eq!(plan.left_out().collect::<Vec<_>>(), ["part.yml"]);
        assert!(plan.used_texts().is_empty() && !has(&plan, "part.old"));
    }

    /// `release.yml` uses `parts/part.yml`, which uses `inner.yml` beside it, and then
    /// `end.yml` of a library, which uses `last.yml` that came with it.
    fn uses_of_every_kind(folder: &Folder) -> Value {
        for folder in ["parts", "library"].map(|name| folder.at(name)) {
            std::fs::create_dir(folder).unwrap();
        }
        let library = json!([{"type": "folder", "name": "mine", "path": folder.at("library")}]);
        let release = format!(
            "runtime: {{library: {{sources: {library}}}}}\n{}  \
             - {{name: end, type: use, ref: 'mine:end'}}\n",
            steps(&["use:parts/part.yml"])
        );
        folder.write("release.yml", &release);
        folder.write("parts/part.yml", &steps(&["hello", "use:inner.yml"]));
        folder.write("parts/inner.yml", &steps(&["deep"]));
        folder.write("library/end.yml", &steps(&["use:last.yml"]));
        folder.write("library/last.yml", &steps(&["bye"]));
        let ran = |file: &str, named: &str| {
            let mut step = folder.ran(Some(file))["prime"]["part"].take();
            step["meta"]["orchestration"] = json!(named);
            step
        };
        let mut state = folder.ran(None);
        state["prime"]["part"] = ran("parts/part.yml", "parts/part.yml");
        state["prime"]["part"]["part"] = ran("parts/inner.yml", "inner.yml");
        state["prime"]["end"] = ran("library/end.yml", "mine:end");
        state["prime"]["end"]["part"] = ran("library/last.yml", "last.yml");
        state
    }

    #[test]
    fn a_kept_text_stands_for_a_file_that_is_gone() {
        let folder = Folder::new();
        let state = uses_of_every_kind(&folder);
        let document = with_kept_texts(&folder);
        let began = folder.ran(None);
        let files = |plan: &PlanTree| {
            let used = plan.used_texts().into_iter();
            used.map(|used| (used.path, used.file, used.text))
                .collect::<Vec<_>>()
        };
        let whole = files(&plan(&document, &state));
        assert_eq!(whole.len(), 4);
        std::fs::remove_dir_all(folder.at("parts")).unwrap();
        std::fs::rename(folder.at("library"), folder.at("elsewhere")).unwrap();
        for state in [&state, &began] {
            let plan = plan(&document, state);
            for step in ["part.hello", "part.part.deep", "end.part.bye"] {
                assert!(has(&plan, step), "{step}");
            }
            assert_eq!(files(&plan), whole);
            assert_eq!(plan.left_out().count(), 0);
            assert!(plan.is_of(state));
        }
        // Another one that is found now under the same name isn't the run's.
        std::fs::create_dir(folder.at("library")).unwrap();
        folder.write("library/end.yml", &steps(&["new"]));
        assert_eq!(files(&plan(&document, &state)), whole);
    }

    #[test]
    fn a_used_document_that_is_gone_is_left_out_by_name_and_osi_doesnt_say_that_it_changed() {
        let folder = Folder::new();
        let state = uses_of_every_kind(&folder);
        for gone in ["parts/inner.yml", "library/end.yml"] {
            std::fs::remove_file(folder.at(gone)).unwrap();
        }
        let document = folder.release();
        let left_out = |plan: &PlanTree| {
            let names = plan.left_out().map(str::to_string);
            names.collect::<Vec<_>>()
        };
        let gone = plan(&document, &state);
        assert!(has(&gone, "part.hello") && has(&gone, "part.part"));
        assert_eq!(left_out(&gone), ["inner.yml", "mine:end"]);
        assert!(gone.is_of(&state) && gone.change_notice().is_none());
        // Also when the state doesn't have the inner one any more.
        let ended = when_the_outer_use_has_ended(&state);
        let again = plan_after(&document, &ended, Some(&gone));
        assert_eq!(left_out(&again), ["inner.yml", "mine:end"]);
        // The run hasn't found these, as far as anybody knows.
        assert_eq!(left_out(&plan(&document, &folder.ran(None))), [""; 0]);
    }

    /// A step of the run writes the document that the next one uses.
    #[test]
    fn a_used_document_that_the_run_has_written_is_in_its_next_plan() {
        let folder = Folder::new();
        folder.write("release.yml", &steps(&["use:part.yml"]));
        let document = folder.release();
        let before = plan(&document, &folder.ran(None));
        folder.write("part.yml", &steps(&["new"]));
        let state = folder.ran(Some("part.yml"));
        assert!(before.is_of(&folder.ran(None)) && !before.is_of(&state));
        let after = plan_after(&document, &state, Some(&before));
        assert!(has(&after, "part.new") && after.is_of(&state));
        // And taken away again: there is nothing more to find out.
        std::fs::remove_file(folder.at("part.yml")).unwrap();
        let after = plan_after(&document, &state, Some(&before));
        assert_eq!(after.left_out().collect::<Vec<_>>(), ["part.yml"]);
        assert!(after.is_of(&state));
    }

    #[test]
    fn a_kept_text_counts_also_with_another_file_of_a_prompt() {
        let folder = Folder::new();
        let asks = "  - {name: ask, type: prompt, template: {file: ask.md}}\n";
        folder.write(
            "release.yml",
            &format!("{}{asks}", steps(&["use:part.yml"])),
        );
        folder.write("part.yml", &format!("effects:\n{asks}"));
        folder.write("ask.md", "Which?");
        let document = with_kept_texts(&folder);
        let state = folder.ran(Some("part.yml"));
        folder.write("ask.md", "Who?");
        let kept = plan(&document, &state);
        assert!(has(&kept, "ask") && has(&kept, "part.ask"));
        assert!(kept.is_of(&state));
        assert!(plan(&folder.release(), &state).lacks_a_text());
        std::fs::remove_file(folder.at("ask.md")).unwrap();
        let kept = plan(&document, &state);
        assert!(has(&kept, "ask") && has(&kept, "part.ask"));
    }
}
