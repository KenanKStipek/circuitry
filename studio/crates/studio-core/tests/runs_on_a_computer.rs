//! Runs as a person has them: in the list, open, started and stopped. Each test has a home folder of
//! its own, so nothing here sees or touches this computer's runs.
//!
//! The ones that start a run need an electricity: `STUDIO_TEST_ELECTRICITY=<its path>`. Without it
//! they do nothing.

mod playback;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use oscilloscope_core::registry::{self, RegistryEntry, RunEnd};
use playback::Recording;
use serde_json::{Value, json};
use studio_core::places::Places;
use studio_core::run_list::{RunGroup, RunLine, RunList};
use studio_core::run_reader::Computer;
use studio_core::run_view::{RunStatus, RunView};
use studio_core::runs::{News, RunInput, RunOptions, Runs};
use studio_core::settings::{Settings, SettingsFile};
use studio_core::shell::Environment;

/// So long a test waits for what has to come.
const PATIENCE: Duration = Duration::from_secs(30);

struct Desk {
    folder: tempfile::TempDir,
    places: Places,
}

/// The Studio's runs, and what the page would know of them.
struct Page {
    runs: Runs,
    news: Receiver<News>,
    list: RunList,
    view: Option<RunView>,
}

impl Desk {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap().join("home");
        std::fs::create_dir(&home).unwrap();
        Desk {
            places: Places::new(&home, |_| None),
            folder,
        }
    }

    fn open(&self) -> Page {
        let home = &self.places.home;
        let mut environment = Environment::default();
        for (name, value) in [
            ("HOME", home.as_os_str()),
            ("OSI_PROCESS_SCAN", "0".as_ref()),
        ] {
            environment.0.insert(name.into(), value.into());
        }
        let path = std::env::var_os("PATH").unwrap();
        environment.0.insert("PATH".into(), path);
        let settings = SettingsFile::in_home(home);
        if let Some(electricity) = electricity() {
            settings.save_electricity(&electricity).unwrap();
        }
        let computer = Computer {
            places: self.places.clone(),
            environment,
        };
        let (tell, news) = channel();
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        let tell = move |it| {
            let _ = tell.send(it);
        };
        Page {
            runs: Runs::new(computer, settings, utc, tell),
            news,
            list: RunList::default(),
            view: None,
        }
    }

    /// Puts a recorded run into osi's registry, or, without its files, only its entry.
    fn has_run(&self, name: &str, with_files: bool) -> RegistryEntry {
        let recording = Recording::open(name);
        let folder = self.folder.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        let end = *recording.moments().last().unwrap();
        recording.write(end, &folder);
        let id = registry_id(&folder);
        if !with_files {
            std::fs::remove_dir_all(&folder).unwrap();
        }
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let entry = RegistryEntry {
            run_id: id,
            orchestration: text(recording.document()),
            config: None,
            engine: "electricity".to_string(),
            pid: 2_000_000_000,
            launcher: "osi 0.2.2".to_string(),
            run_dir: text(folder.clone()),
            events: text(folder.join("events.jsonl")),
            live_state: text(folder.join("state.live.json")),
            started_at: recording.clock(0),
            end: Some(RunEnd {
                ended_at: recording.clock(end),
                ok: name != "failed",
            }),
        };
        registry::write_entry(&self.places.registry, &entry).unwrap();
        entry
    }

    fn document(&self, name: &str, text: &str) -> PathBuf {
        let project = self.places.home.join("project");
        let _ = std::fs::create_dir(&project);
        let replies = playback::recordings().join("handled/replies.yaml");
        std::fs::copy(replies, project.join("replies.yaml")).unwrap();
        let config = self.places.home.join(".config/circuitry");
        std::fs::create_dir_all(&config).unwrap();
        let replies = project.join("replies.yaml");
        let config_text = serde_json::json!(
            {"runtime": {"adapters": {"scripted": {"replies_file": replies}}}}
        );
        std::fs::write(config.join("config.json"), config_text.to_string()).unwrap();
        let document = project.join(name);
        std::fs::write(&document, text).unwrap();
        document
    }

    fn kept(&self) -> Vec<String> {
        let folders = std::fs::read_dir(self.places.studio_state.join("runs"));
        let folders = folders.into_iter().flatten().flatten();
        let mut names: Vec<_> = folders
            .map(|folder| folder.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn registry_id(folder: &Path) -> String {
    let state = std::fs::read(folder.join("state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_slice(&state).unwrap();
    state["_run_id"].as_str().unwrap().to_string()
}

fn electricity() -> Option<PathBuf> {
    let path = std::env::var_os("STUDIO_TEST_ELECTRICITY")?;
    let path = PathBuf::from(path);
    assert!(path.is_file(), "STUDIO_TEST_ELECTRICITY isn't a program");
    Some(path)
}

impl Page {
    /// Takes the news until it is as it should be.
    fn wait(&mut self, what: &str, is_it: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !is_it(self) {
            let left = PATIENCE.saturating_sub(started.elapsed());
            let Ok(news) = self.news.recv_timeout(left) else {
                let run = self.view.as_ref().map(|view| &view.run);
                panic!("no {what}: {run:?}\n{:#?}", self.list);
            };
            self.take(news);
        }
    }

    fn take(&mut self, news: News) {
        match news {
            News::Runs(list) => self.list = list,
            News::RunsChange(change) => self.list.apply(&change),
            News::Run(view) => self.view = Some(view),
            News::RunChange(change) => self.view.as_mut().unwrap().apply(&change),
        }
    }

    fn status(&self) -> Option<RunStatus> {
        self.view.as_ref().map(|view| view.run.status)
    }

    fn line(&self, id: &str) -> Option<&RunLine> {
        self.list.lines.iter().find(|line| line.id == id)
    }

    fn start(&self, document: &Path) -> String {
        let options = RunOptions {
            allow: self.runs.before_run(document, None).unwrap().asks,
            ..RunOptions::default()
        };
        self.runs.start(document, None, &[], &options).unwrap()
    }
}

#[test]
fn the_list_has_what_osi_would_show() {
    let desk = Desk::new();
    let failed = desk.has_run("failed", true);
    let issue = desk.has_run("issue", true);
    let gone = desk.has_run("handled", false);
    let mut page = desk.open();
    page.runs.show_list(true);
    page.wait("three runs", |page| page.list.lines.len() == 3);
    let ids: Vec<_> = page.list.lines.iter().map(|line| &line.id).collect();
    assert_eq!(ids, [&gone.run_id, &failed.run_id, &issue.run_id]);
    let [gone, failed, issue] = &page.list.lines[..] else {
        unreachable!()
    };
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(failed.failed_in.as_deref(), Some("check › coverage"));
    let phases: Vec<_> = failed.phases.iter().map(|it| it.name.as_str()).collect();
    assert_eq!(phases, ["intake", "check", "ship", "cleaned_up"]);
    assert_eq!(issue.document, "issue.yml");
    assert_eq!(
        (issue.tokens.as_str(), issue.effects.as_str()),
        ("67.3 kt", "19/19")
    );
    assert_eq!(issue.time.as_deref(), Some("1m22s"));
    assert!(issue.can_open && !issue.can_stop);
    assert!(!gone.can_open);
    assert_eq!(gone.document, "release.yml");
    assert_eq!(page.list.totals.runs, 3);
    assert_eq!(page.list.totals.tokens, "67.3 kt");

    // One that is dismissed in osi goes here too.
    registry::remove_entry(&desk.places.registry, &gone.id.clone()).unwrap();
    page.wait("two runs", |page| page.list.lines.len() == 2);
    assert!(page.runs.open(&page.list.lines[1].id).is_ok());
}

#[test]
fn a_run_that_ended_is_told_once_and_can_be_looked_into() {
    let desk = Desk::new();
    let entry = desk.has_run("issue", true);
    let mut page = desk.open();
    page.runs.open(&entry.run_id).unwrap();
    page.wait("run", |page| page.view.is_some());
    assert_eq!(page.status(), Some(RunStatus::Ended));
    let review = "prime.triage.fix.iter_1.review";
    let detail = page.runs.step(&entry.run_id, review).unwrap();
    assert!(detail.unwrap().prompt.is_some());
    assert_eq!(page.runs.values(&entry.run_id, None).unwrap().count, 13);
    let value = page.runs.value(&entry.run_id, review).unwrap();
    assert!(value.unwrap().reference.is_some());
    // Nothing happens any more, so nothing is told.
    let more = page.news.recv_timeout(Duration::from_millis(500));
    assert!(more.is_err(), "{more:?}");
    page.runs.close();
    assert!(page.runs.values(&entry.run_id, None).is_err());
    assert!(page.runs.open("no-such-run").is_err());
    assert!(page.runs.open("../../home").is_err());
}

#[test]
fn files_that_somebody_chose_are_opened_as_a_run() {
    let desk = Desk::new();
    let recorded = playback::recordings().join("failed");
    let mut page = desk.open();
    for chosen in [
        recorded.clone(),
        recorded.join("state.json"),
        recorded.join("events.jsonl"),
    ] {
        let id = page.runs.choose_files(&chosen).unwrap();
        page.view = None;
        page.runs.open(&id).unwrap();
        page.wait("run", |page| page.view.is_some());
        assert_eq!(page.status(), Some(RunStatus::Failed));
    }
    let other = desk.folder.path().join("other.json");
    std::fs::write(&other, "{}").unwrap();
    let error = page.runs.choose_files(&other).unwrap_err();
    assert_eq!(error, "other.json isn't a run");
}

#[test]
fn a_picture_that_a_value_names_can_be_looked_at() {
    let desk = Desk::new();
    let folder = desk.folder.path().join("pictures");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("cat.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    let recorded = playback::recordings().join("failed/state.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(recorded).unwrap()).unwrap();
    state["prime"]["intake"]["value"] = json!("cat.png");
    state["runtime"]["last_run"]["orchestration_path"] = json!(folder.join("draw.yml"));
    std::fs::write(folder.join("state.json"), state.to_string()).unwrap();
    let mut page = desk.open();
    let run = page.runs.choose_files(&folder).unwrap();
    page.runs.open(&run).unwrap();
    page.wait("run", |page| page.view.is_some());
    let value = page.runs.value(&run, "prime.intake").unwrap().unwrap();
    assert_eq!(value.images, ["cat.png"]);
    let image = |which| page.runs.image(&run, "prime.intake", which);
    let address = image(0).unwrap().unwrap();
    assert!(address.starts_with("data:image/png;base64,iVBOR"));
    assert_eq!(image(1), Ok(None));
    assert!(page.runs.image("another", "prime.intake", 0).is_err());
}

#[test]
fn a_document_that_needs_more_than_a_model_runs_only_after_a_yes() {
    let desk = Desk::new();
    let text = "effects:\n  - {type: tool, name: files, provider: shell, params: {command: ls}}\n";
    let document = desk.document("list.yml", text);
    let page = desk.open();
    let before = page.runs.before_run(&document, None).unwrap();
    assert_eq!(before.asks, ["shell:shell"]);
    assert_eq!(before.needs[0].word, "shell");
    assert_eq!(before.needs[0].by, ["files · shell"]);
    let options = RunOptions::default();
    let error = page.runs.start(&document, None, &[], &options);
    let error = error.unwrap_err();
    assert_eq!(error, "Nobody has allowed it yet to use shell");
    let plain = desk.document("plain.yml", QUICK);
    let before = page.runs.before_run(&plain, None).unwrap();
    assert!(before.asks.is_empty());
}

#[test]
fn a_yes_is_only_to_what_was_told() {
    let desk = Desk::new();
    let step = |provider: &str| format!("  - {{type: tool, name: a, provider: {provider}}}\n");
    let page = desk.open();
    let start = |document: &Path, allow: &[String]| {
        let allow = allow.to_vec();
        let options = RunOptions {
            allow,
            ..RunOptions::default()
        };
        let error = page.runs.start(document, None, &[], &options);
        error.unwrap_err()
    };
    // Nothing was asked, and then the document gets a step that runs programs.
    let document = desk.document("list.yml", QUICK);
    let told = page.runs.before_run(&document, None).unwrap().asks;
    desk.document("list.yml", &format!("effects:\n{}", step("shell")));
    let error = start(&document, &told);
    assert_eq!(error, "Nobody has allowed it yet to use shell");
    // One need was told, and then there is another one.
    let told = page.runs.before_run(&document, None).unwrap().asks;
    let both = step("shell") + &step("http");
    desk.document("list.yml", &format!("effects:\n{both}"));
    let error = start(&document, &told);
    assert_eq!(error, "Nobody has allowed it yet to use network");
    // Neither is a yes to remember.
    let asks = page.runs.before_run(&document, None).unwrap().asks;
    assert_eq!(asks, ["network:http", "shell:shell"]);
}

#[test]
fn what_a_used_document_needs_is_read_where_the_run_starts() {
    let desk = Desk::new();
    let child = "effects: [{type: tool, name: ls, provider: shell, params: {command: ls}}]";
    let project = desk.document("child.yml", child);
    let project = project.parent().unwrap();
    std::fs::create_dir_all(project.join("lib")).unwrap();
    std::fs::create_dir_all(project.join("flows")).unwrap();
    std::fs::rename(project.join("child.yml"), project.join("lib/child.yml")).unwrap();
    let uses = "effects: [{type: use, name: child, path: lib/child.yml}]";
    let document = desk.document("flows/a.yml", uses);
    let page = desk.open();
    let before = page.runs.before_run(&document, Some(project)).unwrap();
    assert_eq!(before.asks, ["shell:shell"]);
    let options = RunOptions::default();
    let error = page.runs.start(&document, Some(project), &[], &options);
    assert_eq!(error.unwrap_err(), "Nobody has allowed it yet to use shell");
    // Beside the document it isn't, and that is said.
    let before = page.runs.before_run(&document, None).unwrap();
    assert_eq!(before.not_found, ["lib/child.yml"]);
    assert_eq!(before.asks, ["use:lib/child.yml"]);
}

#[test]
fn the_latest_run_of_a_document_tells_what_each_step_did() {
    let desk = Desk::new();
    let entry = desk.has_run("issue", true);
    let page = desk.open();
    let document = Path::new(&entry.orchestration);
    let last = page.runs.last_run(document).unwrap();
    assert!(!last.is_going);
    let step = |place: &str| last.steps.iter().find(|step| step.step == place).unwrap();
    let review = step("effects[1].then[0].body[1]");
    assert_eq!(
        (review.name.as_str(), review.kind.as_str()),
        ("review", "prompt")
    );
    assert_eq!(review.lines, ["3 passes · 21.1s", "13.4 kt · $0.05"]);
    assert!(
        review.value.as_ref().unwrap().contains("Approve"),
        "{review:?}"
    );
    assert_eq!(step("effects[0]").lines, ["0.0s"]);
    // Another document has none.
    assert_eq!(page.runs.last_run(&desk.document("quick.yml", QUICK)), None);
}

#[test]
fn an_open_run_has_the_document_that_made_it() {
    let desk = Desk::new();
    let entry = desk.has_run("issue", true);
    let mut page = desk.open();
    page.runs.show_list(true);
    page.wait("line", |page| !page.list.lines.is_empty());
    let id = page.list.lines[0].id.clone();
    assert!(page.runs.document(&id).is_err(), "it isn't open");
    page.runs.open(&id).unwrap();
    let document = page.runs.document(&id).unwrap().unwrap();
    assert_eq!(document.path, Some(PathBuf::from(entry.orchestration)));
    assert_eq!(
        document.outline.steps[1].name.as_ref().unwrap().text,
        "triage"
    );
}

#[test]
fn a_document_that_electricity_cannot_run_is_refused_with_the_reason() {
    let desk = Desk::new();
    let document = desk.document(
        "kept.yml",
        "adapter: litellm\neffects: [{type: prompt, name: a, template: a}]\n",
    );
    let page = desk.open();
    let options = RunOptions::default();
    let error = page.runs.start(&document, None, &[], &options);
    assert!(error.unwrap_err().contains("litellm"));
    assert!(desk.kept().is_empty());
}

const QUICK: &str = "
name: Quick
interface: {inputs: {word: {type: string, default: hello}}}
effects:
  - {type: yield, name: said, template: '{{input.word}}'}
";

/// Its `finally:` takes long, so it is only over when it is told twice.
const SLOW: &str = "
effects:
  - type: tool
    name: work
    provider: shell
    params: {command: sleep, args: ['20'], allowed_commands: [sleep]}
finally:
  - type: tool
    name: tidy
    provider: shell
    params: {command: sleep, args: ['20'], allowed_commands: [sleep]}
";

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_run_goes_from_its_start_into_osis_registry_and_history() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.document("quick.yml", QUICK);
    let mut page = desk.open();
    page.runs.show_list(true);
    let input = RunInput {
        name: "word".to_string(),
        value: "two words, a = and a “quote”".to_string(),
    };
    let options = RunOptions {
        label: Some("Mine".to_string()),
        ..RunOptions::default()
    };
    let folder = document.parent();
    let id = page.runs.start(&document, folder, &[input], &options);
    let id = id.unwrap();
    page.runs.open(&id).unwrap();
    page.wait("end", |page| page.status() == Some(RunStatus::Ended));
    let run = &page.view.as_ref().unwrap().run;
    assert_eq!(
        (run.name.as_str(), run.engine.as_str()),
        ("Mine", "electricity")
    );
    let said = page.runs.value(&id, "prime.said").unwrap().unwrap();
    assert_eq!(said.value.unwrap().text, "two words, a = and a “quote”");
    page.wait("line", |page| {
        let line = page.line(&id);
        line.is_some_and(|line| line.group == RunGroup::Finished)
    });

    let folder = desk.places.studio_state.join("runs").join(&id);
    #[cfg(unix)]
    {
        assert_eq!(mode(&folder), 0o700);
        for name in ["run.json", "document.yml", "stdout.txt", "stderr.txt"] {
            assert_eq!(mode(&folder.join(name)), 0o600, "{name}");
        }
    }
    let entries = registry::read_finished_entries(&desk.places.registry);
    assert_eq!(entries.len(), 1);
    assert_eq!(Path::new(&entries[0].run_dir), folder);
    assert!(entries[0].launcher.starts_with("studio "));
    let history = &desk.places.history;
    let records = oscilloscope_core::history::read_all_records(history);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].run_id, entries[0].run_id);
}

#[test]
fn a_run_is_asked_to_stop_and_the_second_time_it_ends_at_once() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.document("slow.yml", SLOW);
    let mut page = desk.open();
    let id = page.start(&document);
    page.runs.open(&id).unwrap();
    let is_at = |page: &Page, step: &str| {
        let view = page.view.as_ref();
        view.is_some_and(|view| view.timeline.iter().any(|bar| bar.row == step))
    };
    page.wait("work", |page| is_at(page, "prime.work"));
    page.runs.stop(&id).unwrap();
    page.wait("stopping", |page| {
        page.status() == Some(RunStatus::Stopping)
    });
    page.wait("tidying", |page| is_at(page, "prime.tidy"));
    let started = Instant::now();
    page.runs.stop(&id).unwrap();
    page.wait("end", |page| page.status() == Some(RunStatus::Stopped));
    // Its `finally:` would have taken longer.
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn a_run_goes_on_without_the_studio_and_the_next_one_can_stop_it() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.document("slow.yml", SLOW);
    let page = desk.open();
    let id = page.start(&document);
    let is_registered =
        || !registry::read_entries(&desk.places.registry, &registry::RealLiveness).is_empty();
    let started = Instant::now();
    while !is_registered() {
        assert!(started.elapsed() < PATIENCE);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(page);

    let mut page = desk.open();
    page.runs.show_list(true);
    page.wait("line", |page| page.line(&id).is_some());
    let line = page.line(&id).unwrap();
    assert!(line.can_stop && line.group == RunGroup::Running);
    page.runs.open(&id).unwrap();
    page.wait("run", |page| page.status() == Some(RunStatus::Running));
    page.runs.stop(&id).unwrap();
    page.runs.stop(&id).unwrap();
    page.wait("end", |page| page.status() == Some(RunStatus::Stopped));
    assert!(page.runs.stop(&id).is_err());
}

#[test]
fn a_run_that_never_began_says_what_the_engine_printed() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let broken = "effects: [{type: yield, name: a, template: '{{#open}}'}]";
    let document = desk.document("broken.yml", broken);
    let mut page = desk.open();
    let id = page.start(&document);
    page.runs.show_list(true);
    page.runs.open(&id).unwrap();
    page.wait("failure", |page| page.status() == Some(RunStatus::Failed));
    let run = &page.view.as_ref().unwrap().run;
    assert!(run.error.as_ref().unwrap().contains("open"), "{run:?}");
    assert!(run.ended.is_some(), "{run:?}");
    page.wait("line", |page| {
        let line = page.line(&id);
        line.is_some_and(|line| line.status == RunStatus::Failed && line.can_open)
    });
}

#[test]
fn only_the_latest_runs_that_the_studio_started_are_kept() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.document("quick.yml", QUICK);
    let somebody_elses = desk
        .places
        .studio_state
        .join("runs")
        .join("00000000T000000");
    std::fs::create_dir_all(&somebody_elses).unwrap();
    let mut page = desk.open();
    let settings = Settings {
        keep_runs: 2,
        ..Settings::default()
    };
    let file = SettingsFile::in_home(&desk.places.home);
    file.save_settings(settings).unwrap();
    let mut ids = Vec::new();
    for _ in 0..4 {
        let id = page.start(&document);
        page.view = None;
        page.runs.open(&id).unwrap();
        page.wait("end", |page| page.status() == Some(RunStatus::Ended));
        ids.push(id);
        // The names of the folders go by the second.
        std::thread::sleep(Duration::from_millis(1100));
    }
    let started = Instant::now();
    while desk.kept().len() > 3 {
        assert!(started.elapsed() < PATIENCE, "{:?}", desk.kept());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(somebody_elses.is_dir());
    assert_eq!(desk.kept()[1..], ids[2..]);
    // What osi's history has of them stays.
    let records = oscilloscope_core::history::read_all_records(&desk.places.history);
    assert_eq!(records.len(), 4);
}
