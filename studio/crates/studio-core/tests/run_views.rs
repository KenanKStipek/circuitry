//! Recorded runs, played: what the page gets of each at every moment.

mod playback;

use std::sync::Arc;

use chrono::{FixedOffset, Offset, Utc};
use playback::Recording;
use studio_core::places::Places;
use studio_core::run_reader::{Computer, RunFiles, RunReader};
use studio_core::run_view::{Known, Moment, PassWord, RunStatus, RunView, StepRow, StepStatus};
use studio_core::shell::Environment;

/// A recording that is being played.
struct Player {
    recording: Recording,
    folder: tempfile::TempDir,
    reader: RunReader,
    known: Known,
}

impl Player {
    fn new(name: &str) -> Self {
        let recording = Recording::open(name);
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("home");
        let computer = Computer {
            places: Places::new(&home, |_| None),
            environment: Environment::default(),
        };
        let files = RunFiles {
            document: Some(recording.document()),
            ..RunFiles::in_folder(folder.path())
        };
        Player {
            recording,
            reader: RunReader::new(files, Arc::new(computer)),
            folder,
            known: Known {
                id: name.to_string(),
                name: name.to_string(),
                status: RunStatus::Running,
                error: None,
                ended: None,
            },
        }
    }

    fn at(&mut self, after: i64) -> Moment<'_> {
        self.recording.write(after, self.folder.path());
        self.reader.read(true);
        if self.reader.has_ended() {
            let ok = self.reader.model.run_end_ok();
            self.known.status = match (ok, self.reader.model.run_end_signal()) {
                (Some(true), _) => RunStatus::Ended,
                (_, Some(_)) => RunStatus::Stopped,
                _ => RunStatus::Failed,
            };
        }
        let now = self.recording.clock(after);
        Moment::new(&mut self.reader, &self.known, &*UTC, &now)
    }

    fn end(&mut self) -> Moment<'_> {
        let end = *self.recording.moments().last().unwrap();
        self.at(end)
    }
}

static UTC: std::sync::LazyLock<FixedOffset> = std::sync::LazyLock::new(|| Utc.fix());

/// The changes, one after the other, give the page the same as the whole view would.
#[test]
fn a_run_that_is_played_changes_the_view_only_where_something_happened() {
    let mut player = Player::new("issue");
    let mut shown: Option<RunView> = None;
    for at in player.recording.moments() {
        let view = player.at(at).view();
        if let Some(shown) = &mut shown {
            if let Some(change) = shown.change_to(&view) {
                shown.apply(&change);
            }
            assert_eq!(*shown, view, "after {at} ms");
            assert!(shown.change_to(&view).is_none());
        }
        shown = Some(view);
    }
}

fn step<'a>(view: &'a RunView, id: &str) -> &'a StepRow {
    view.steps.iter().find(|step| step.id == id).unwrap()
}

#[test]
fn a_view_says_what_runs_and_how_far_a_loop_is() {
    let mut player = Player::new("issue");
    let view = player.at(36_000).view();
    let review = step(&view, "prime.triage.fix.iter_1.review");
    assert_eq!(review.status, StepStatus::Running);
    assert_eq!(review.line.as_deref(), Some("thinking"));
    assert_eq!(review.step.as_deref(), Some("effects[1].then[0].body[1]"));
    assert_eq!(review.pass.as_deref(), Some("pass 2"));
    let patch = step(&view, "prime.triage.fix.iter_1.patch");
    assert_eq!(patch.line.as_deref(), Some("9.2s · 5.1 kt"));
    assert_eq!(
        step(&view, "prime.triage.answer").status,
        StepStatus::NotTaken
    );
    let fix = &view.passes[0];
    assert_eq!((fix.now, fix.of, fix.word), (2, Some(5), PassWord::Pass));
    let open = view.timeline.iter().filter(|bar| bar.end.is_none());
    assert_eq!(open.map(|bar| &bar.row).collect::<Vec<_>>(), [&review.id]);
    // After the review the loop's own question is asked.
    let view = player.at(40_000).view();
    assert_eq!(
        step(&view, "prime.triage.fix").line.as_deref(),
        Some("deciding")
    );
}

#[test]
fn a_decision_has_what_it_read_and_both_ways() {
    let view = Player::new("issue").end().view();
    let [triage, fix, follow_up] = &view.decisions[..] else {
        panic!("{:?}", view.decisions);
    };
    assert_eq!(triage.times[0].followed, "then · fix, follow_up");
    assert_eq!(triage.times[0].otherwise, "else · answer");
    let answers: Vec<_> = fix.times.iter().map(|time| time.answer.as_str()).collect();
    assert_eq!(answers, ["yes", "yes", "no"]);
    let last = &fix.times[2];
    assert_eq!(
        last.read[0].row.as_deref(),
        Some("prime.triage.fix.iter_2.review")
    );
    assert_eq!(
        (last.followed.as_str(), last.otherwise.as_str()),
        ("ends after 3 passes", "pass 4")
    );
    let answers: Vec<_> = follow_up
        .times
        .iter()
        .map(|time| time.answer.as_str())
        .collect();
    assert_eq!(answers, ["not done", "done"]);
}

#[test]
fn a_plan_is_there_as_soon_as_its_steps_run() {
    let mut player = Player::new("issue");
    assert!(player.at(66_000).view().written.is_empty());
    let while_it_runs = player.at(69_000).view().written;
    let end = player.end().view();
    assert_eq!(while_it_runs[0], end.written[0]);
    let names = end.written[0]
        .steps
        .iter()
        .map(|step| step.name.as_deref().unwrap());
    let names: Vec<_> = names.collect();
    assert_eq!(names, ["changelog_entry", "issue_reply", "release_note"]);
    let first = step(&end, "prime.triage.follow_up.generated.iter_0.issue_reply");
    assert_eq!(
        first.step.as_deref(),
        Some("effects[1].then[1]/issue_reply")
    );
    assert!(end.written[1].is_done);
}

#[test]
fn a_run_that_ended_has_osis_figures_and_its_story() {
    let view = Player::new("issue").end().view();
    assert_eq!(view.run.status, RunStatus::Ended);
    assert_eq!(view.run.time.as_deref(), Some("1m22s"));
    let totals = &view.run.totals;
    assert_eq!(
        (totals.tokens.as_str(), totals.effects.as_str()),
        ("67.3 kt", "19/19")
    );
    assert_eq!(totals.cost.as_deref(), Some("≥$0.20"));
    let story: Vec<_> = view.story.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(
        story,
        [
            "run started · issue.yml",
            "triage → then · “yes”",
            "fix · again · “yes”",
            "fix · again · “yes”",
            "fix · ends · “no”",
            "follow_up · 3 new steps, checked",
            "follow_up · done",
            "run ended · 19/19 effects",
        ]
    );
    assert_eq!(view.story[1].clock, "21:09:48");
}

#[test]
fn a_step_and_a_value_can_be_opened() {
    let mut player = Player::new("issue");
    let writing = player
        .at(37_300)
        .detail("prime.triage.fix.iter_1.review")
        .unwrap();
    assert!(writing.is_part && !writing.reply.unwrap().text.is_empty());
    let end = player.end();
    let review = end.detail("prime.triage.fix.iter_1.review").unwrap();
    assert_eq!(review.names, ["triage", "fix", "pass 2", "review"]);
    assert!(review.prompt.unwrap().starts_with("We merge a patch"));
    assert!(!review.is_part && review.reply.unwrap().text.starts_with("**One change:**"));
    assert_eq!(
        review.reads[0].row.as_deref(),
        Some("prime.triage.fix.iter_1.patch")
    );
    let values = end.values("2026-12-25T00:00:00Z");
    assert_eq!(values.count, 13);
    let ids = values.rows.iter().filter_map(|row| row.id.as_deref());
    let ids: Vec<_> = ids.collect();
    assert!(ids.contains(&"prime.triage.fix.iter_1.review"), "{ids:?}");
    let value = end
        .value("prime.triage.fix.iter_1.review", "2026-12-25T00:00:00Z")
        .unwrap();
    assert_eq!(
        value.reference.unwrap(),
        "{{prime.triage.fix.iter_1.review.value}}"
    );
    assert!(end.value("prime.nothing", "2026-12-25T00:00:00Z").is_none());
}
