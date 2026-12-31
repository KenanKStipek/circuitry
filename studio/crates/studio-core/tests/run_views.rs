//! Recorded runs, played: what the page gets of each at every moment.

mod playback;

use playback::{Player, Recording, UTC};
use studio_core::run_view::{
    BarKind, Moment, PassWord, RunStatus, RunView, StepRow, StepStatus, StorySign,
};

/// The changes, one after the other, give the page the same as the whole view would.
#[test]
fn a_run_that_is_played_changes_the_view_only_where_something_happened() {
    let more = ["repaired", "stopped-branches"].map(str::to_string);
    for name in playback::all().into_iter().chain(more) {
        let mut player = Player::new(&name);
        let mut shown: Option<RunView> = None;
        for at in player.recording.moments() {
            let view = player.at(at).view();
            if let Some(shown) = &mut shown {
                if let Some(change) = shown.change_to(&view) {
                    shown.apply(&change);
                }
                assert_eq!(*shown, view, "{name} after {at} ms");
                assert!(shown.change_to(&view).is_none());
            }
            shown = Some(view);
        }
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

/// The page counts from the model's last sign: what it gets doesn't change while nothing comes.
#[test]
fn a_running_step_has_the_last_sign_of_its_model() {
    let id = "prime.triage.fix.iter_1.review";
    let mut player = Player::new("issue");
    let thinks = player.at(36_000);
    let view = thinks.view();
    let review = step(&view, id);
    // No word has come: since it was asked.
    let (since, started) = (review.silent_since.unwrap(), review.started.unwrap());
    assert!(since.abs_diff(started) <= 1, "{since} {started}");
    let wait = thinks.detail(id).unwrap().wait.unwrap();
    assert_eq!(Some(wait.since), review.silent_since);
    assert!(wait.is_streamed);
    assert_eq!(wait.about.len(), 1, "{:?}", wait.about);
    let waits = view.steps.iter().filter(|row| row.silent_since.is_some());
    assert_eq!(waits.count(), 1);
    // The first word is the newest sign.
    let view = player.at(37_300).view();
    assert_eq!(step(&view, id).silent_since, Some(37_300));
    let end = player.end();
    assert_eq!(end.detail(id).unwrap().wait, None);
    assert!(
        end.view()
            .steps
            .iter()
            .all(|row| row.silent_since.is_none())
    );
}

/// The state of an engine that is gone still has the call's `meta.live`.
#[test]
fn a_step_of_a_lost_run_waits_for_no_model() {
    let mut player = Player::new("issue");
    player.known.status = RunStatus::Lost;
    let moment = player.at(36_000);
    let view = moment.view();
    assert_eq!(view.run.status, RunStatus::Lost);
    assert!(view.steps.iter().all(|row| row.silent_since.is_none()));
    let review = moment.detail("prime.triage.fix.iter_1.review").unwrap();
    assert_eq!(review.wait, None);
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
    assert_eq!(
        story(&view),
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
    let values = end.values(None, "2026-12-25T00:00:00Z");
    assert_eq!(values.count, 13);
    let ids = values.rows.iter().filter_map(|row| row.id.as_deref());
    let ids: Vec<_> = ids.collect();
    assert!(ids.contains(&"prime.triage.fix.iter_1.review"), "{ids:?}");
    let found = end
        .values(Some("arabic-indic"), "2026-12-25T00:00:00Z")
        .rows;
    let found = found.into_iter().filter(|row| !row.is_group);
    let found: Vec<_> = found.filter_map(|row| row.id).collect();
    assert_eq!(found, ["prime.triage.fix.iter_1.review"]);
    let value = end
        .value("prime.triage.fix.iter_1.review", "2026-12-25T00:00:00Z")
        .unwrap();
    assert_eq!(
        value.reference.unwrap(),
        "{{prime.triage.fix.iter_1.review.value}}"
    );
    assert!(end.value("prime.nothing", "2026-12-25T00:00:00Z").is_none());
}

fn story(view: &RunView) -> Vec<&str> {
    view.story.iter().map(|line| line.text.as_str()).collect()
}

#[test]
fn a_failure_that_is_handled_is_no_failure_of_the_run() {
    let view = Player::new("handled").end().view();
    assert_eq!(view.run.status, RunStatus::Ended);
    assert_eq!(step(&view, "prime.spelling").status, StepStatus::Handled);
    assert_eq!(view.story[1].sign, StorySign::Handled);
    // Both branches have a step of this name, and only the one that ran is it.
    let verdict = step(&view, "prime.looks_fine.verdict");
    assert_eq!(verdict.kind, "prompt");
    assert_eq!(verdict.step.as_deref(), Some("effects[2].else[0]"));
    let read = &view.decisions[0].times[0].read[0];
    assert_eq!(read.row.as_deref(), Some("prime.spelling"));
}

#[test]
fn a_failure_that_ends_the_run_is_told_once_and_the_rest_did_not_run() {
    let view = Player::new("failed").end().view();
    assert_eq!(view.run.status, RunStatus::Failed);
    assert!(view.run.error.as_deref().unwrap().contains("coverage"));
    let ids = view.steps.iter().map(|step| step.name.as_str());
    let ids: Vec<_> = ids.collect();
    let expected = [
        "intake",
        "check",
        "format",
        "coverage",
        "ship",
        "cleaned_up",
    ];
    assert_eq!(ids, expected);
    assert_eq!(step(&view, "prime.check").status, StepStatus::Failed);
    assert_eq!(step(&view, "prime.ship").status, StepStatus::Skipped);
    assert_eq!(step(&view, "prime.cleaned_up").status, StepStatus::Done);
    let story = story(&view);
    let [_, failure, end] = story[..] else {
        panic!("{story:?}");
    };
    assert!(failure.starts_with("check › coverage · "));
    assert_eq!(end, "run failed");
}

#[test]
fn lanes_beside_each_other_have_the_names_of_their_items() {
    let mut player = Player::new("lanes");
    let view = player.at(60).view();
    let running = view.timeline.iter().filter(|bar| bar.end.is_none());
    assert_eq!(running.count(), 4);
    let view = player.end().view();
    let lanes = view.steps.iter().filter(|step| step.depth == 1);
    let lanes: Vec<_> = lanes.map(|step| step.name.as_str()).collect();
    assert_eq!(lanes[..2], ["app.py", "cli.py"]);
    assert_eq!(lanes.len(), 12);
    assert_eq!((view.passes[0].now, view.passes[0].of), (10, Some(10)));
}

#[test]
fn a_loop_in_a_loop_and_decisions_without_a_name_say_where_they_are() {
    let view = Player::new("nested").end().view();
    let sea = step(&view, "prime.rounds.iter_1.chapters.iter_0");
    assert_eq!((sea.name.as_str(), sea.kind.as_str()), ("The Sea", "pass"));
    assert_eq!(sea.status, StepStatus::Done);
    let story = story(&view);
    assert!(story.contains(&"The Sea › if → then"), "{story:?}");
    assert!(story.contains(&"loop · ends"), "{story:?}");
    let first = &view.decisions[1];
    let (step, time) = (first.step.as_deref(), &first.times[0]);
    assert_eq!(step, Some("effects[0].body[0].body[1]"));
    assert_eq!(time.pass.as_deref(), Some("The Sea"));
    assert_eq!(time.followed, "then · shortened");
}

#[test]
fn a_run_that_was_stopped_says_what_it_was_doing_and_what_still_ran() {
    let view = Player::new("stopped").end().view();
    assert_eq!(view.run.status, RunStatus::Stopped);
    let work = step(&view, "prime.long_work");
    assert_eq!(work.status, StepStatus::Cancelled);
    assert_eq!(step(&view, "prime.tidy").status, StepStatus::Done);
    assert_eq!(story(&view), ["run started · wait.yml", "run stopped"]);
}

#[test]
fn a_stopped_run_shows_the_branches_that_had_finished() {
    let mut player = Player::new("stopped-branches");
    let end = player.end();
    let summary = end.detail("prime.both.summary").unwrap();
    assert_eq!(summary.reply.unwrap().text, "Two letters.");
    let view = end.view();
    assert_eq!(view.run.status, RunStatus::Stopped);
    for (id, status) in [
        ("prime.both.summary", StepStatus::Done),
        ("prime.both.upload.name", StepStatus::Done),
        ("prime.both.upload.send", StepStatus::Cancelled),
        ("prime.both.upload.sent", StepStatus::Skipped),
        ("prime.both.check", StepStatus::Cancelled),
        ("prime.both.last", StepStatus::Skipped),
    ] {
        assert_eq!(step(&view, id).status, status, "{id}");
    }
}

#[test]
fn a_plan_that_was_refused_is_kept_beside_the_one_after_it() {
    let mut player = Player::new("refused");
    // The second one runs: it isn't told of yet.
    let post = |event: &serde_json::Value| {
        event["path"] == "prime.texts.generated.iter_0.post" && event["ev"] == "end"
    };
    let at = player.recording.when(post);
    let plans = player.at(at).view().written;
    assert_eq!(plans.len(), 2);
    assert!(plans[0].refused.as_ref().unwrap().contains("notes.yml"));
    assert_eq!((plans[1].steps.len(), &plans[1].refused), (2, &None));
    let view = player.end().view();
    assert_eq!(view.written[..2], plans);
    assert!(view.written[2].is_done);
    let failed = view
        .story
        .iter()
        .filter(|line| line.sign == StorySign::Failed);
    assert_eq!(failed.count(), 0);
}

#[test]
fn each_plan_that_was_refused_and_asked_for_again_is_one_of_its_own() {
    let mut player = Player::new("repaired");
    let asked = |event: &serde_json::Value| {
        event["path"] == "prime.texts.inner.propose_steps" && event["ev"] == "start"
    };
    let first = player.recording.when(asked);
    // The third question is being answered.
    let third = |event: &serde_json::Value| asked(event) && event["id"] == 8;
    let third = player.recording.when(third);
    assert!(player.at(first).view().written.is_empty());
    let view = player.at(third).view();
    assert_eq!(view.written.len(), 2);
    assert_eq!((view.passes[0].now, view.passes[0].of), (1, None));

    let end = player.end().view();
    let [missing, unread, ran] = &end.written[..] else {
        panic!("{:?}", end.written);
    };
    assert_eq!([missing, unread], [&view.written[0], &view.written[1]]);
    assert!(missing.refused.as_ref().unwrap().contains("notes.yml"));
    assert!(unread.refused.as_ref().unwrap().contains("quoted scalar"));
    assert_eq!((ran.steps.len(), &ran.refused), (2, &None));
    let passes: Vec<_> = end.written.iter().map(|plan| &*plan.pass).collect();
    assert_eq!(passes, ["plan 1", "plan 2", "plan 3"]);
    // Each has the time of its own answer.
    assert!(missing.at < unread.at && unread.at < ran.at);
    assert!(ran.at.unwrap() > third as u32);
    let [refused, broken, checked] = &story(&end)[1..4] else {
        panic!("{:?}", story(&end));
    };
    assert!(refused.starts_with("texts · plan 1 · refused: generated_exec_failed: "));
    assert!(broken.starts_with("texts · plan 2 · refused: parse_failed: "));
    assert_eq!(*checked, "texts · 2 new steps, checked");
    assert!(end.story.iter().all(|line| line.sign != StorySign::Failed));
    assert_eq!((end.passes[0].now, end.run.status), (1, RunStatus::Ended));
}

#[test]
fn a_run_without_events_has_its_decisions_from_its_state() {
    let mut player = Player::new("handled");
    let end = *player.recording.moments().last().unwrap();
    player.recording.write(end, player.folder.path());
    std::fs::remove_file(player.folder.path().join("events.jsonl")).unwrap();
    player.reader.read(false);
    player.known.status = RunStatus::Ended;
    let now = player.recording.clock(end);
    let view = Moment::new(&mut player.reader, &player.known, &*UTC, &now).view();
    assert_eq!(view.decisions[0].times[0].followed, "else · verdict");
    assert_eq!(view.steps.len(), 4);
}

#[test]
fn a_run_stays_as_it_was_when_a_later_one_writes_over_its_files() {
    let mut player = Player::new("issue");
    let before = player.at(36_000).view();
    let later = Recording::open("failed");
    later.write(*later.moments().last().unwrap(), player.folder.path());
    assert!(player.reader.read(true));
    assert!(player.reader.is_whole() && !player.reader.has_ended());
    let now = player.recording.clock(36_000);
    let after = Moment::new(&mut player.reader, &player.known, &*UTC, &now).view();
    assert_eq!(before, after);
}

/// The `_run_id` of its state is that of the earlier run.
#[test]
fn the_result_of_a_run_that_goes_on_in_an_earlier_one_is_its_own() {
    let mut player = Player::new("issue");
    player.recording.state["_run_id"] = "the earlier one".into();
    player.end();
    assert!(player.reader.is_whole());
}

/// The moment of `design/go-on.png`.
#[test]
fn a_run_that_goes_on_in_an_earlier_one_shows_what_is_its_own() {
    let mut player = Player::new("quiet-otter");
    let view = player.at(17_100).view();
    let from = view.run.from.as_ref().unwrap();
    assert_eq!((&*from.name, from.is_edited), ("pebbly-larch", true));
    assert_eq!(from.place, "pass 2 › review");
    // Not the step that has another value now.
    assert_eq!(from.reused.line, "4 steps · 22.3s · 17.4 kt · $0.06");
    let totals = &view.run.totals;
    assert_eq!(
        (&*totals.tokens, totals.cost.as_deref(), &totals.cached),
        ("14.1 kt", Some("≥$0.04"), &None)
    );
    let line = |id: &str| step(&view, id).line.clone().unwrap_or_default();
    assert_eq!(line("prime.triage.fix.iter_1.review"), "edited by you");
    assert_eq!(line("prime.triage.fix.iter_1.patch"), "9.2s · 5.1 kt");
    // A pass that is there from before, and a loop that has asked once more.
    assert_eq!(line("prime.triage.fix.iter_0"), "13.1s · 8.4 kt");
    assert_eq!(line("prime.triage.fix"), "4.1s · 4.0 kt");
    let reused = view.steps.iter().filter(|step| step.is_reused);
    let reused: Vec<_> = reused
        .map(|step| step.id.rsplit('.').next().unwrap())
        .collect();
    let expected = [
        "goal", "iter_0", "patch", "review", "iter_1", "patch", "review",
    ];
    assert_eq!(reused, expected);
    // Nobody asks again what the earlier run had decided, and it is there all the same.
    let decided: Vec<_> = view.decisions.iter().map(|it| &*it.name).collect();
    assert_eq!(decided, ["triage", "fix", "follow_up"]);
    let triage = &view.decisions[0].times[0];
    assert_eq!((&*triage.answer, triage.at), ("yes", None));
    let bars: Vec<_> = view.timeline.iter().map(|bar| &*bar.name).collect();
    let own = ["fix", "propose_steps", "changelog_entry", "issue_reply"];
    assert_eq!(bars, own);
    let end = player.end().view().run.totals;
    assert_eq!((&*end.tokens, &end.cached), ("27.7 kt", &None));
}

#[test]
fn a_run_that_asks_a_person_waits_unless_another_step_works() {
    let mut player = Player::new("release");
    let view = player.at(1_000).view();
    let first = "prime.notes.iter_0.approve";
    assert_eq!((view.run.status, view.run.questions), (RunStatus::Waits, 1));
    assert!(view.run.status.is_going());
    let approve = step(&view, first);
    assert_eq!(approve.status, StepStatus::Asks);
    assert_eq!(approve.line.as_deref(), Some("waits for you"));
    let question = approve.question.as_ref().unwrap();
    assert!(question.id.as_ref().unwrap().ends_with("/1"));
    assert_eq!((&question.answered, &question.waited), (&None, &None));
    assert_eq!(step(&view, "prime.notes").status, StepStatus::Running);
    let paused = view.run.paused.unwrap();
    assert_eq!(paused.before, 0);
    assert_eq!(paused.since, approve.started);
    let bar = view.timeline.iter().find(|bar| bar.row == first).unwrap();
    assert_eq!((bar.kind, bar.end), (BarKind::Question, None));

    let told = view.story.iter().map(|line| line.text.as_str());
    let asked = "notes › pass 1 › approve asks: Release Notes for 0.5";
    assert!(
        told.clone().any(|text| text == asked),
        "{:?}",
        Vec::from_iter(told)
    );

    // Another branch works while the last question is open, and then it has ended.
    let view = player.at(4_000).view();
    assert_eq!(
        (view.run.status, view.run.questions),
        (RunStatus::Running, 1)
    );
    assert_eq!(view.run.paused.unwrap().since, None);
    let answered = step(&view, first).question.as_ref().unwrap();
    assert_eq!(answered.answered.as_deref(), Some("in the Studio"));
    assert_eq!(answered.waited.as_deref(), Some("2.1s"));
    let view = player.at(5_300).view();
    assert_eq!(view.run.status, RunStatus::Waits);
    let paused = view.run.paused.unwrap();
    assert_eq!(paused.since, step(&view, "prime.publish.upload").ended);

    let view = player.end().view();
    assert_eq!((view.run.status, view.run.questions), (RunStatus::Ended, 0));
    let said = view.run.paused.unwrap();
    assert_eq!((said.before, said.since), (4_333, None));
    let told = view.story.iter().map(|line| line.text.as_str());
    let answered = "publish › announce · answered with cof answer after 2.6s";
    assert!(
        told.clone().any(|text| text == answered),
        "{:?}",
        Vec::from_iter(told)
    );
}

/// The state of a run that goes on has it still, until its step begins again.
#[test]
fn a_question_from_before_a_restart_waits_for_nobody_until_it_is_asked_again() {
    let mut player = Player::new("release");
    let asks = "prime.notes.iter_0.approve";
    let node = &mut player.recording.state["prime"]["notes"]["iter_0"]["approve"];
    node["meta"]["question"]["id"] = "the-run-before/1".into();
    let view = player.at(1_000).view();
    assert_eq!(
        (view.run.status, view.run.questions),
        (RunStatus::Running, 0)
    );
    assert_eq!(step(&view, asks).status, StepStatus::Running);
    // If this run is put aside as well, somebody can answer it.
    player.known.status = RunStatus::Paused;
    let now = player.recording.clock(1_000);
    let view = Moment::new(&mut player.reader, &player.known, &*UTC, &now).view();
    assert_eq!(step(&view, asks).status, StepStatus::Asks);
}

/// What is worked out while a run goes comes to what the engine says at its end.
#[test]
fn the_time_that_a_run_only_waited_is_the_engines() {
    let mut player = Player::new("release");
    let last = *player.recording.moments().last().unwrap();
    let live = player.at(last - 1).view().run.paused.unwrap();
    let engines = player.end().view().run.paused.unwrap();
    let before = i64::from(live.before);
    assert!(
        (before - i64::from(engines.before)).abs() < 50,
        "{live:?} {engines:?}"
    );
    let view = Player::new("issue").end().view();
    assert_eq!((view.run.paused, view.run.questions), (None, 0));
}
