//! A start that the engine refused before the first step: a document that isn't valid, an input
//! that is missing. The engine writes no state then, so that the one of an earlier run stays
//! (#1275). The history and Runs need one: a start that failed belongs there, too. So whoever
//! gave the run a folder of its own, where no earlier one is, leaves a state there.

use crate::system;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::Path;
use std::time::SystemTime;

const STATE: &str = "state.json";
const LIVE_STATE: &str = "state.live.json";
/// What the engine printed.
const STDOUT: &str = "stdout.txt";

#[derive(Debug, Clone)]
pub struct RefusedStart<'a> {
    pub document: &'a Path,
    /// The one that the engine would have written ([`crate::text_of_run::hash_of`]).
    pub document_hash: Option<String>,
    pub label: Option<&'a str>,
    /// The run's own.
    pub folder: &'a Path,
    pub started: SystemTime,
}

/// Whether the engine that wrote to *folder*, and that is gone, refused the run.
pub fn was_refused(folder: &Path) -> bool {
    let has_state = [LIVE_STATE, STATE].map(|name| folder.join(name).exists());
    !has_state.contains(&true) && printed_error(&folder.join(STDOUT)).is_some()
}

/// The error in the report that an engine printed, `{"ok": false, "error": ...}`. The report can
/// go over several lines.
pub fn printed_error(stdout: &Path) -> Option<String> {
    let text = std::fs::read_to_string(stdout).ok()?;
    let printed = serde_json::Deserializer::from_str(&text).into_iter::<Value>();
    let failed = printed
        .filter_map(Result::ok)
        .filter(|it| it.get("ok") == Some(&Value::Bool(false)));
    failed
        .filter_map(|it| Some(it.get("error")?.as_str()?.to_string()))
        .last()
}

/// Leaves the state of a start that [`was_refused`]. Never over one that is there.
pub fn leave_state(start: &RefusedStart<'_>) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = system::private(&mut options).open(start.folder.join(STATE))?;
    file.write_all(state_of(start).to_string().as_bytes())
}

fn state_of(start: &RefusedStart<'_>) -> Value {
    // The report is the last thing that an engine does, and somebody can look much later.
    let printed = std::fs::metadata(start.folder.join(STDOUT)).and_then(|file| file.modified());
    let ended = printed.unwrap_or_else(|_| SystemTime::now());
    let ended = ended.max(start.started);
    let took = ended.duration_since(start.started).unwrap_or_default();
    let time = |at| DateTime::<Utc>::from(at).to_rfc3339_opts(SecondsFormat::Micros, false);
    let mut last_run = json!({
        "run_id": id_of(start),
        "orchestration_path": start.document,
        "dry_run": false,
        "validate_only": false,
        "started_at": time(start.started),
        "completed_at": time(ended),
        "totals": {
            "wall_time_s": took.as_secs_f64(),
            "effects_run": 0,
            "tokens_sent": 0,
            "tokens_received": 0,
            "cost_usd": null,
        },
    });
    if let Some(hash) = &start.document_hash {
        last_run["document_hash"] = json!(hash);
    }
    if let Some(label) = start.label {
        last_run["label"] = json!(label);
    }
    json!({"runtime": {"last_run": last_run}})
}

/// A UUID, as the engines give one, of the kind that its maker decides on (version 8).
fn id_of(start: &RefusedStart<'_>) -> String {
    let start = format!("{} {:?}", start.folder.display(), start.started);
    let digest = format!("{:x}", Sha256::digest(start));
    let part = |from: usize, to: usize| &digest[from..to];
    let (a, b, c, d, e) = (
        part(0, 8),
        part(8, 12),
        part(12, 15),
        part(15, 18),
        part(18, 30),
    );
    format!("{a}-{b}-8{c}-8{d}-{e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Outcome, build_record};
    use crate::model::RunModel;
    use crate::plan::{LookedAgain, PlanTree, compile_for_run};
    use crate::text_of_run::{DocumentOfRun, hash_of};
    use std::time::Duration;

    const REPORT: &str = "{\n  \"ok\": false,\n  \"error\": \"no\"\n}\n";

    fn state_in(folder: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(folder.join(STATE)).unwrap()).unwrap()
    }

    #[test]
    fn a_start_that_was_refused_has_a_record_of_its_own() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(STDOUT), REPORT).unwrap();
        let started = SystemTime::now() - Duration::from_millis(1500);
        let record = |started| {
            assert!(was_refused(folder.path()));
            let start = RefusedStart {
                document: Path::new("do.yml"),
                document_hash: Some("h".to_string()),
                label: Some("nightly"),
                folder: folder.path(),
                started,
            };
            leave_state(&start).unwrap();
            let state = state_in(folder.path());
            assert!(leave_state(&start).is_err(), "over another state");
            assert!(!was_refused(folder.path()));
            std::fs::remove_file(folder.path().join(STATE)).unwrap();
            let (model, plan) = (RunModel::new(), PlanTree::empty());
            build_record("do.yml", None, None, None, &state, &model, &plan).unwrap()
        };
        let first = record(started);
        assert_eq!(first.outcome, Outcome::Failed);
        assert_eq!(
            (first.effects_run, first.label.as_deref()),
            (0, Some("nightly"))
        );
        assert!((1.4..60.0).contains(&first.wall_s), "{}", first.wall_s);
        // The next one in the same folder is another run.
        assert_ne!(
            first.run_id,
            record(started + Duration::from_millis(1)).run_id
        );
        assert_eq!(first.run_id, record(started).run_id);
        assert_eq!(first.run_id.len(), 36);
    }

    #[test]
    fn a_run_was_refused_only_if_its_engine_says_so_and_left_no_state() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        assert!(!was_refused(folder.path()), "killed");
        std::fs::write(at(STDOUT), "{\"ok\": true}").unwrap();
        assert!(!was_refused(folder.path()));
        std::fs::write(at(STDOUT), REPORT).unwrap();
        assert!(was_refused(folder.path()));
        std::fs::write(at(LIVE_STATE), "{}").unwrap();
        assert!(!was_refused(folder.path()));
    }

    /// Nobody has written to the document since, so osi doesn't say so.
    #[test]
    fn the_document_of_a_refused_start_has_not_changed() {
        let with_a_file = "effects:\n  - {name: ask, type: prompt, template: {file: ask.md}}\n";
        for (text, is_whole) in [(with_a_file, true), ("effects: [\n", false)] {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("do.yml");
            std::fs::write(&path, text).unwrap();
            std::fs::write(folder.path().join("ask.md"), "Which?").unwrap();
            let state = state_of(&RefusedStart {
                document: &path,
                document_hash: hash_of(&path, None, None),
                label: None,
                folder: folder.path(),
                started: SystemTime::now(),
            });
            let document = DocumentOfRun {
                file: path.clone(),
                is_from_the_user: false,
                run_dir: None,
                kept: Vec::new(),
            };
            let compile = |state| {
                let inputs = Default::default();
                compile_for_run(&document, state, None, &inputs, None, None)
            };
            // The plan that osi has made before the start, and the one of whoever opens it later.
            let before = compile(None).unwrap_or_else(|_| PlanTree::empty());
            assert!(before.is_of(&state), "{text}");
            let later = compile(Some(&state));
            // One that can't be loaded has no plan, and its own error says why.
            assert_eq!(later.is_ok(), is_whole, "{text}");
            for mut plan in [before, later.unwrap_or_else(|_| PlanTree::empty())] {
                assert_eq!(plan.change_notice(), None, "{text}");
                assert_eq!(plan.look_again(&document, &state), LookedAgain::Same);
                assert_eq!(plan.change_notice(), None, "{text}");
            }

            std::fs::write(&path, format!("{text}# more\n")).unwrap();
            let changed = compile(Some(&state)).unwrap().change_notice();
            let notice = "do.yml has changed since this run began";
            assert_eq!(changed.as_deref(), Some(notice), "{text}");
        }
    }
}
