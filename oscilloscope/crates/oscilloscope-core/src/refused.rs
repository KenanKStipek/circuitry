//! A start that the engine refused before the first step: a document that isn't valid, an input
//! that is missing.

use crate::engine::RunSpec;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::SystemTime;

/// The state of a run that began at *started* and has just ended without a step. Its engine
/// writes none, so that the one of an earlier run stays (#1275). The history and Runs need one:
/// a start that failed belongs there, too.
pub fn state_of(spec: &RunSpec, started: SystemTime) -> Value {
    let ended = SystemTime::now();
    let took = ended.duration_since(started).unwrap_or_default();
    let time = |at| DateTime::<Utc>::from(at).to_rfc3339_opts(SecondsFormat::Micros, false);
    let mut last_run = json!({
        "run_id": id_of(spec, started),
        "orchestration_path": spec.orchestration,
        "dry_run": false,
        "validate_only": false,
        "started_at": time(started),
        "completed_at": time(ended),
        "totals": {
            "wall_time_s": took.as_secs_f64(),
            "effects_run": 0,
            "tokens_sent": 0,
            "tokens_received": 0,
            "cost_usd": null,
        },
    });
    if let Ok(document) = std::fs::read(&spec.orchestration) {
        last_run["document_hash"] = json!(format!("{:x}", Sha256::digest(document)));
    }
    if let Some(label) = &spec.label {
        last_run["label"] = json!(label);
    }
    json!({"runtime": {"last_run": last_run}})
}

/// A UUID, as the engines give one, of the kind that its maker decides on (version 8).
fn id_of(spec: &RunSpec, started: SystemTime) -> String {
    let start = format!("{} {started:?}", spec.run_dir.display());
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
    use crate::plan::PlanTree;
    use std::time::Duration;

    #[test]
    fn a_start_that_was_refused_has_a_record_of_its_own() {
        let folder = tempfile::tempdir().unwrap();
        let document = folder.path().join("do.yml");
        std::fs::write(&document, "effects: []\n").unwrap();
        let spec = RunSpec {
            orchestration: document,
            config: None,
            sets: Vec::new(),
            run_dir: folder.path().join("run"),
            label: Some("nightly".to_string()),
            profile: None,
            state: None,
        };
        let started = SystemTime::now() - Duration::from_millis(1500);
        let record = |started| {
            let (state, plan) = (state_of(&spec, started), PlanTree::empty());
            let record = build_record("do.yml", None, None, None, &state, &RunModel::new(), &plan);
            record.unwrap()
        };
        let first = record(started);
        assert_eq!(first.outcome, Outcome::Failed);
        assert_eq!(
            (first.effects_run, first.label.as_deref()),
            (0, Some("nightly"))
        );
        assert!((1.5..60.0).contains(&first.wall_s), "{}", first.wall_s);
        let hash = "97f26cb17f03004ddfa97ac5a2b5375573d78d4effdc6df37c56cf47f7bfbef8";
        assert_eq!(first.document_hash.as_deref(), Some(hash));
        // The next one in the same folder is another run.
        assert_ne!(
            first.run_id,
            record(started + Duration::from_millis(1)).run_id
        );
        assert_eq!(first.run_id, record(started).run_id);
        assert_eq!(first.run_id.len(), 36);
    }
}
