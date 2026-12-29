//! Runs as a person has them: in the list, open, started and stopped. Each test has a home folder of
//! its own, so nothing here sees or touches this computer's runs.
//!
//! The ones that start a run need an electricity: `STUDIO_TEST_ELECTRICITY=<its path>`. Without it
//! they do nothing.

mod playback;

use std::collections::BTreeMap;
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
use studio_core::runs::{
    GoOnWith, News, RunInput, RunOptions, Runs, StartNoteKind, TryModel, TryStatus, TryView,
    TryWith,
};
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
    tries: BTreeMap<String, TryView>,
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
            ("USERPROFILE", home.as_os_str()),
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
            tries: BTreeMap::new(),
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
    state["runtime"]["last_run"]["run_id"]
        .as_str()
        .unwrap()
        .to_string()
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
            News::Try(it) => {
                self.tries.insert(it.id.clone(), *it);
            }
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

/// A document that uses these, one after the other. What one of them does then doesn't matter.
fn uses(names: &[&str]) -> String {
    let step = |name: &&str| {
        let inputs = "{url: 'http://127.0.0.1:9/'}";
        let inputs = if name.ends_with("http") { inputs } else { "{}" };
        format!("  - {{type: use, name: a, ref: '{name}', inputs: {inputs}, on_error: skip}}\n")
    };
    format!("effects:\n{}", names.iter().map(step).collect::<String>())
}

const LIST: &str = "effects: [{type: tool, name: ls, provider: shell, params: {command: ls}}]\n";
const PLAIN: &str = "effects: [{type: yield, name: said, template: hello}]\n";

impl Desk {
    /// The person's settings name these libraries, one of them from where a run starts. Answers with
    /// that folder.
    fn has_libraries(&self) -> PathBuf {
        let project = self
            .document("quick.yml", QUICK)
            .parent()
            .unwrap()
            .to_path_buf();
        let config = self.places.home.join(".config/circuitry/config.json");
        let mut all: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        all["runtime"]["library"] = json!({"sources": [
            {"type": "curation"},
            {"type": "folder", "path": "shelf"},
            {"type": "github", "repo": "somebody/hub"},
        ]});
        std::fs::write(&config, all.to_string()).unwrap();
        let hub = self.places.home.join(".cache/circuitry/library/hub");
        for (file, text) in [
            (project.join("shelf/list.yml"), LIST),
            (project.join("shelf/plain.yml"), PLAIN),
            (
                project.join("shelf/both.yml"),
                &uses(&["shelf:list", "learn/http"]),
            ),
            (
                project.join("shelf/reads.yml"),
                "effects: [{type: use, name: a, path: gone.yml}]\n",
            ),
            (hub.join("abc/fetched.yml"), &format!("{LIST}# fetched\n")),
            // It can apply only where the document beside it is the one that is run.
            (hub.join("abc/profiles/fast.yml"), "description: fast\n"),
            (hub.join("index.json"), r#"{"sha": "abc"}"#),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        project
    }

    fn trusted(&self) -> Value {
        let store = self.places.home.join(".config/circuitry/trusted.json");
        let text = std::fs::read(store).unwrap_or_else(|_| b"{}".to_vec());
        serde_json::from_slice(&text).unwrap()
    }

    /// What `electricity run` says of the document in a terminal.
    fn error_of(&self, document: &Path) -> String {
        let mut command = std::process::Command::new(electricity().unwrap());
        command.arg("run").arg(document).arg("--quiet").env_clear();
        command.env("HOME", &self.places.home);
        command.env("USERPROFILE", &self.places.home);
        command.env("PATH", std::env::var_os("PATH").unwrap());
        command.current_dir(document.parent().unwrap());
        let output = command.output().unwrap();
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        said["error"].as_str().unwrap_or_default().to_string()
    }

    /// Which library document it is refused for, for want of a yes: `<file> · network, shell`.
    fn refused(&self, document: &Path) -> Option<String> {
        let error = self.error_of(document);
        let (name, rest) = error.split_once("' needs capabilities nobody has consented to: ")?;
        let (needs, _) = rest.split_once(". ").unwrap();
        let file = name.trim_start_matches('\'').rsplit(['/', '\\']).next();
        Some(format!("{} · {needs}", file.unwrap()))
    }
}

/// What a question about a library document says, without its digest.
fn library_words(asks: &[String]) -> Vec<&str> {
    let words = asks.iter().filter_map(|key| key.strip_prefix("library:"));
    words.map(|key| key.split_once(':').unwrap().1).collect()
}

#[test]
fn a_library_document_is_asked_about_once_until_it_changes() {
    let desk = Desk::new();
    let project = desk.has_libraries();
    let document = project.join("a.yml");
    std::fs::write(&document, uses(&["shelf:list", "shelf:plain"])).unwrap();
    let page = desk.open();
    let before = page.runs.before_run(&document, None).unwrap();
    let [library] = &before.library[..] else {
        panic!("{:?}", before.library);
    };
    let place = library.place.replace('\\', "/");
    assert_eq!(
        (&*library.name, &*place),
        ("shelf:list", "~/project/shelf/list.yml")
    );
    assert_eq!(library_words(&before.asks), ["shelf:list · shell"]);
    assert_eq!(before.needs[0].by, ["shelf:list · ls · shell"]);
    assert!(before.not_found.is_empty() && before.asks.len() == 1);
    let start = |allow: &[String]| {
        let options = RunOptions {
            allow: allow.to_vec(),
            ..RunOptions::default()
        };
        page.runs.start(&document, None, &[], &options)
    };
    let refused = Err("Nobody has allowed it yet to use shelf:list · shell".to_string());
    assert_eq!(start(&[]), refused);
    // It changes while somebody reads the question.
    let entry = project.join("shelf/list.yml");
    std::fs::write(&entry, format!("{LIST}# another\n")).unwrap();
    assert_eq!(start(&before.asks), refused);
    assert_eq!(desk.trusted(), json!({}));
    let asks = page.runs.before_run(&document, None).unwrap().asks;
    assert_ne!(asks, before.asks);
    if electricity().is_none() {
        return;
    }
    start(&asks).unwrap();
    let asks = || page.runs.before_run(&document, None).unwrap().asks;
    assert_eq!(asks(), [""; 0]);
    // Another document that uses it has the same yes.
    let other = project.join("other.yml");
    std::fs::write(&other, uses(&["list"])).unwrap();
    assert_eq!(page.runs.before_run(&other, None).unwrap().asks, [""; 0]);
    std::fs::write(&entry, LIST).unwrap();
    assert_eq!(asks(), before.asks);
}

#[test]
fn a_yes_that_cof_has_recorded_is_not_asked_for_again() {
    let desk = Desk::new();
    let project = desk.has_libraries();
    let document = project.join("a.yml");
    std::fs::write(&document, uses(&["shelf:list"])).unwrap();
    // One file that uses nothing has the digest of its bytes.
    let digest = "a9ba161e4cafd421707c6895f3f385b698207d520c29138e1802a7127dcd9c6f";
    let trusted = json!({
        "document_capabilities": {digest: {"capabilities": ["shell"], "consented_at": ""}},
        "version": 1,
    });
    let store = desk.places.home.join(".config/circuitry/trusted.json");
    std::fs::write(store, trusted.to_string()).unwrap();
    let page = desk.open();
    let before = page.runs.before_run(&document, None).unwrap();
    assert!(before.asks.is_empty() && before.library.is_empty());
    assert_eq!(before.allowed[0].name, "shelf:list");
    assert!(before.needs.is_empty());
}

/// The program of the adapter is one that only says that it was started.
#[cfg(unix)]
#[test]
fn a_program_that_the_document_names_starts_only_after_a_yes_and_one_of_a_used_document_never() {
    use std::os::unix::fs::PermissionsExt;
    let desk = Desk::new();
    let project = desk
        .document("quick.yml", QUICK)
        .parent()
        .unwrap()
        .to_path_buf();
    let program = |name: &str| {
        let file = project.join(name);
        let said = project.join(format!("{name}-ran"));
        std::fs::write(
            &file,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", said.display()),
        )
        .unwrap();
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
        (file, said)
    };
    let document = |name: &str, binary: &Path| {
        let text = json!({
            "adapter": "claude_code",
            "runtime": {"adapters": {"claude_code": {"binary": binary}}},
            "effects": [{"type": "prompt", "name": "hi", "provider": "claude_code", "template": "Hello"}],
        });
        std::fs::write(project.join(name), text.to_string()).unwrap();
        project.join(name)
    };
    let ((own, own_ran), (other, other_ran)) = (program("own.sh"), program("other.sh"));
    // The engine wants the one of the person's settings to be there before it starts.
    let (configured, configured_ran) = program("configured.sh");
    let config = desk.places.home.join(".config/circuitry/config.json");
    let mut all: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    all["runtime"]["adapters"]["claude_code"] = json!({"binary": configured});
    std::fs::write(&config, all.to_string()).unwrap();
    let mut page = desk.open();
    let own = document("own.yml", &own);
    let before = page.runs.before_run(&own, None).unwrap();
    assert_eq!(
        before.settings[0].path,
        "runtime.adapters.claude_code.binary"
    );
    let error = page.runs.start(&own, None, &[], &RunOptions::default());
    let refused = "Nobody has allowed it yet to use runtime.adapters.claude_code.binary";
    assert_eq!(error.unwrap_err(), refused);
    // In a document that another one uses, nobody reads it.
    document("other.yml", &other);
    let uses = json!({
        "runtime": {"adapters": {"claude_code": {"binary": project.join("own.sh")}}},
        "effects": [{"type": "use", "name": "a", "path": "other.yml"}],
    });
    let user = project.join("user.yml");
    std::fs::write(&user, uses.to_string()).unwrap();
    let settings = page.runs.before_run(&user, None).unwrap().settings;
    assert_eq!(settings.len(), 1);
    assert!(settings[0].value.contains("own.sh"));
    if electricity().is_none() {
        return;
    }
    for document in [own, user] {
        assert!(!own_ran.exists());
        let id = page.start(&document);
        page.view = None;
        page.runs.open(&id).unwrap();
        page.wait("end", |page| page.status() == Some(RunStatus::Failed));
        assert!(own_ran.exists(), "{:?}", page.view.unwrap().run.error);
        std::fs::remove_file(&own_ran).unwrap();
        page = desk.open();
    }
    assert!(!other_ran.exists() && !configured_ran.exists());
}

#[test]
fn the_settings_of_a_fetched_document_are_told_where_the_person_trusts_every_document() {
    let desk = Desk::new();
    desk.has_libraries();
    let cached = desk
        .places
        .home
        .join(".cache/circuitry/library/hub/abc/fetched.yml");
    std::fs::write(
        &cached,
        "runtime: {adapters: {a: {binary: x}}}\neffects: []\n",
    )
    .unwrap();
    let page = desk.open();
    let settings = || page.runs.before_run(&cached, None).unwrap().settings;
    assert_eq!(settings(), []);
    let config = desk.places.home.join(".config/circuitry/config.json");
    let mut all: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    all["trust_orchestration_runtime"] = json!(true);
    std::fs::write(&config, all.to_string()).unwrap();
    assert_eq!(settings()[0].path, "runtime.adapters.a.binary");
}

#[test]
fn a_library_document_that_is_not_there_is_named() {
    let desk = Desk::new();
    let project = desk.has_libraries();
    let page = desk.open();
    let before = |name: &str, text: &str| {
        let document = project.join(name);
        std::fs::write(&document, text).unwrap();
        let before = page.runs.before_run(&document, None).unwrap();
        (document, before)
    };
    let (_, gone) = before("a.yml", &uses(&["shelf:nothing", "{{input.which}}"]));
    assert_eq!(gone.not_found, ["shelf:nothing", "{{input.which}}"]);
    assert_eq!(gone.asks, ["use:shelf:nothing", "use:{{input.which}}"]);
    assert!(!gone.must_fetch);

    // One that only the document's own settings name is looked for when its step runs.
    let sources = "runtime: {library: {sources: [{type: github, repo: somebody/own}]}}\n";
    let (_, own) = before("c.yml", &(sources.to_string() + &uses(&["own:part"])));
    assert!(own.not_fetched[0].contains("`cof library refresh own`"));
    assert_eq!(own.settings[0].path, "runtime.library.sources");
    assert_eq!(own.asks[1..], ["use:own:part"]);
    assert!(!own.must_fetch);

    let config = desk.places.home.join(".config/circuitry/config.json");
    let mut all: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    let sources = all["runtime"]["library"]["sources"].as_array_mut();
    let never = json!({"type": "github", "repo": "somebody/never"});
    sources.unwrap().push(never);
    std::fs::write(&config, all.to_string()).unwrap();
    let (document, never) = before("b.yml", &uses(&["never:part"]));
    let why = "use ref 'never:part' cannot be resolved: Library source 'never' \
               (somebody/never@main) has not been fetched yet — run `cof library refresh never`. \
               Run `cof library refresh never` before this orchestration runs.";
    assert_eq!(never.not_fetched, [why]);
    assert!(never.must_fetch && never.not_found.is_empty());
    let options = RunOptions {
        allow: never.asks,
        ..RunOptions::default()
    };
    let error = page.runs.start(&document, None, &[], &options);
    assert_eq!(error.unwrap_err(), why);
    if electricity().is_some() {
        let error = desk.error_of(&document);
        assert!(error.contains(why), "{error}");
    }
}

#[test]
fn what_electricity_refuses_is_what_is_asked_and_after_the_yes_it_starts() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let project = desk.has_libraries();
    let page = desk.open();
    let is_asked = |document: &Path, expected: Option<&str>| {
        let before = page.runs.before_run(document, None).unwrap();
        let words = library_words(&before.asks).into_iter();
        // electricity names the file, and the Studio what the document calls it.
        let words = words.map(|words| {
            let (name, needs) = words.split_once(" · ").unwrap();
            let file = name.rsplit(['/', ':']).next().unwrap();
            format!(
                "{} · {needs}",
                file.trim_end_matches(".yml").to_string() + ".yml"
            )
        });
        let asked: Vec<String> = words.collect();
        let refused: Vec<String> = desk.refused(document).into_iter().collect();
        assert_eq!(asked, refused, "{document:?}");
        assert_eq!(asked.first().map(String::as_str), expected, "{document:?}");
        assert_eq!(before.asks.len(), asked.len(), "{:?}", before.asks);
    };
    let cached = desk
        .places
        .home
        .join(".cache/circuitry/library/hub/abc/fetched.yml");
    let by_path = project.join("by_path.yml");
    let path = json!({"effects": [{"type": "use", "name": "a", "path": cached}]});
    std::fs::write(&by_path, path.to_string()).unwrap();
    let mut documents = vec![
        (by_path, Some("fetched.yml · shell")),
        // The profile that came with it is a part of this yes.
        (cached, Some("fetched.yml · shell")),
    ];
    for (name, expected) in [
        ("learn/cel_showcase", None),
        ("learn/http", Some("http.yml · network")),
        ("shelf:plain", None),
        ("shelf:list", Some("list.yml · shell")),
        ("shelf:reads", Some("reads.yml · fs-read")),
        ("shelf:both", Some("both.yml · network, shell")),
        ("hub:fetched", None),
    ] {
        let document = project.join(format!("{}.yml", documents.len()));
        std::fs::write(&document, uses(&[name])).unwrap();
        documents.push((document, expected));
    }
    let run = |document: &Path| {
        let mut page = desk.open();
        let id = page.start(document);
        page.runs.open(&id).unwrap();
        page.wait("end", |page| {
            matches!(page.status(), Some(RunStatus::Ended | RunStatus::Failed))
        });
        let run = page.view.unwrap().run;
        assert_eq!(
            (run.status, run.error),
            (RunStatus::Ended, None),
            "{document:?}"
        );
    };
    for (document, expected) in &documents {
        is_asked(document, *expected);
        run(document);
        is_asked(document, None);
    }
    // A part of an entry changes, and so does the entry.
    let plain = project.join("shelf/list.yml");
    std::fs::write(plain, format!("{LIST}# another\n")).unwrap();
    let both = &documents[7].0;
    is_asked(both, Some("both.yml · network, shell"));
    run(both);
    is_asked(both, None);
    is_asked(&documents[5].0, Some("list.yml · shell"));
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

/// A fix in passes, as in the design: a review that asks for a change leads to another pass.
const FIX: &str = "\
effects:
  - {type: yield, name: goal, template: Fix it}
  - type: if
    name: bug
    if: {mode: cel, expr: 'true'}
    then:
      - type: loop
        name: fix
        min_iterations: 1
        max_iterations: 4
        while: {mode: cel, expr: \"state.prime.review.value.contains('change')\"}
        body:
          - type: prompt
            name: patch
            template: 'Patch it. {{prime.fix.prev.review.value}}'
          - type: prompt
            name: review
            template: |
              Ask for one change, or approve it.
              {{prime.patch.value}}
      - type: tool
        name: note
        provider: shell
        params: {allowed_commands: [touch], command: touch, args: ['notes-{{_timestamp}}.txt', two words]}
finally:
  - type: tool
    name: clean_up
    provider: shell
    params: {allowed_commands: [rm], command: rm, args: [-rf, scratch]}
";

const FIX_REPLIES: &str = "\
prime.bug.fix.iter_0.patch: [{text: 'patch 1', tokens_sent: 100, tokens_received: 10}]
prime.bug.fix.iter_0.review: [{text: 'One change: a test', tokens_sent: 200, tokens_received: 20}]
prime.bug.fix.iter_1.patch: [{text: 'patch 2', tokens_sent: 100, tokens_received: 10}]
prime.bug.fix.iter_1.review: [{text: 'One change: a name', tokens_sent: 200, tokens_received: 20}]
prime.bug.fix.iter_2.patch: [{text: 'patch 3', tokens_sent: 100, tokens_received: 10}]
prime.bug.fix.iter_2.review: [{text: 'Approved', tokens_sent: 200, tokens_received: 20}]
";

const REVIEW: &str = "prime.bug.fix.iter_1.review";

impl Desk {
    /// A document whose steps get these replies.
    fn scripted(&self, name: &str, text: &str, replies: &str) -> PathBuf {
        let document = self.document(name, text);
        std::fs::write(document.with_file_name("replies.yaml"), replies).unwrap();
        document
    }

    /// What a run has saved, and the notes that the Studio has of it.
    fn saved(&self, id: &str) -> Value {
        let folder = self.places.studio_state.join("runs").join(id);
        serde_json::from_slice(&std::fs::read(folder.join("state.json")).unwrap()).unwrap()
    }
}

/// With `adapter: scripted` for the whole document.
fn with_replies(text: &str) -> String {
    format!("adapter: scripted\nmodel: script\n{text}")
}

impl Page {
    fn run_to_its_end(&mut self, id: &str) {
        self.runs.open(id).unwrap();
        self.wait("end", |page| {
            let run = page.view.as_ref().map(|view| &view.run);
            run.is_some_and(|run| run.id == id && !run.status.is_going())
        });
    }

    /// Goes on with a yes to everything that is asked.
    fn go_on(&self, run: &str, step: &str, with: &GoOnWith) -> String {
        let asked = self.runs.before_go_on(run, step, with).unwrap();
        assert_eq!(asked.cannot, None);
        let options = RunOptions {
            allow: asked.asks,
            ..RunOptions::default()
        };
        self.runs.go_on(run, step, with, &options).unwrap()
    }
}

#[test]
fn a_run_goes_on_from_a_step_with_what_a_person_wrote() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    let before = desk.saved(&first);

    let with = GoOnWith::Value("Approve it: \"yes\" 'no' $(touch x) @here\n".to_string());
    let asked = page.runs.before_go_on(&first, REVIEW, &with).unwrap();
    // The yes to the document's commands was for the first run.
    assert!(asked.run.asks.is_empty(), "{:?}", asked.run.asks);
    let reused = asked.reused.unwrap();
    assert_eq!((reused.steps, reused.tokens.as_str()), (5, "660 t"));
    let told: Vec<_> = asked.notes.iter().map(|note| note.kind).collect();
    assert_eq!(told, [StartNoteKind::Cleaned, StartNoteKind::WritesOver]);
    let texts: Vec<_> = asked.notes.iter().map(|note| &note.text[..]).collect();
    assert_eq!(
        texts[0],
        "clean_up has run since, at the end of the earlier run: rm -rf scratch"
    );
    let time = before["_timestamp"].as_str().unwrap();
    assert!(texts[1].contains(&format!("notes-{time}.txt")), "{texts:?}");
    let refused = page
        .runs
        .go_on(&first, REVIEW, &with, &RunOptions::default());
    assert_eq!(refused.unwrap_err(), texts[0]);

    let second = page.go_on(&first, REVIEW, &with);
    page.run_to_its_end(&second);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    let after = desk.saved(&second);
    let review = &after["prime"]["bug"]["fix"]["iter_1"]["review"];
    assert_eq!(
        review["value"],
        "Approve it: \"yes\" 'no' $(touch x) @here\n"
    );
    assert_eq!(review["meta"]["edited"], true);
    assert_eq!(after["prime"]["bug"]["fix"]["iter_2"], Value::Null);
    assert_eq!(after["runtime"]["last_run"]["from"]["step"], REVIEW);
    assert_eq!(
        desk.saved(&first),
        before,
        "the earlier run is never changed"
    );
}

#[test]
fn a_run_goes_on_from_a_step_anew_also_when_the_document_has_changed() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let nothing = GoOnWith::Nothing;
    let asked = page.runs.before_go_on(&first, REVIEW, &nothing).unwrap();
    let changed = with_replies(FIX).replace("Ask for one change", "Ask for a change");
    std::fs::write(&document, &changed).unwrap();
    // The yes from before the change isn't one to it.
    let options = RunOptions {
        allow: asked.asks,
        ..RunOptions::default()
    };
    let refused = page.runs.go_on(&first, REVIEW, &nothing, &options);
    let sentence =
        "fix.yml has changed since this run. The new run is of the text that is there now";
    assert_eq!(refused.unwrap_err(), sentence);
    let second = page.go_on(&first, REVIEW, &nothing);
    page.run_to_its_end(&second);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    let after = desk.saved(&second);
    assert_eq!(
        after["prime"]["bug"]["fix"]["iter_2"]["review"]["value"],
        "Approved"
    );
    let totals = &after["runtime"]["last_run"]["totals"];
    assert_eq!(
        totals["tokens_sent"], 500,
        "only what this run spent: {totals}"
    );

    // One that the run never got to.
    let cannot = page
        .runs
        .before_go_on(&first, "prime.bug.fix.iter_3.review", &nothing);
    let cannot = cannot.unwrap();
    assert_eq!(cannot.reused, None);
    let cannot = cannot.cannot.unwrap();
    assert!(
        !cannot.text.contains("--") && !cannot.text.contains("prime."),
        "{cannot:?}"
    );
}

/// The step's prompt changed, and for another model.
fn with(prompt: Option<&str>, model: Option<&str>) -> TryWith {
    TryWith {
        prompt: prompt.map(str::to_string),
        model: model.map(|model| TryModel {
            provider: "scripted".to_string(),
            model: model.to_string(),
        }),
    }
}

impl Page {
    /// Tries it with a yes to everything that is asked.
    fn try_step(&self, run: &str, step: &str, with: &TryWith) -> String {
        let asked = self.runs.before_try(run, step, with).unwrap();
        assert_eq!(asked.cannot, None);
        let options = RunOptions {
            allow: asked.asks,
            ..RunOptions::default()
        };
        self.runs.try_step(run, step, with, &options).unwrap()
    }

    fn end_of_try(&mut self, id: &str) -> TryView {
        let is_going = [TryStatus::Waits, TryStatus::Runs, TryStatus::Stopping];
        self.wait("end of the try", |page| {
            let it = page.tries.get(id);
            it.is_some_and(|it| !is_going.contains(&it.status))
        });
        self.tries[id].clone()
    }
}

#[test]
fn a_step_is_tried_with_another_prompt_and_with_three_models() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let before = desk.saved(&first);

    let step = page.runs.try_step_of(&first, REVIEW).unwrap();
    assert_eq!(step.names, ["bug", "fix", "pass 2", "review"]);
    let written = step.prompt.unwrap();
    let as_written = "Ask for one change, or approve it.\n{{prime.patch.value}}\n";
    assert_eq!(written.text, as_written);
    let lines = with_replies(FIX);
    let nth = lines.lines().position(|line| line.contains("Ask for one"));
    assert_eq!(written.line as usize, nth.unwrap() + 1);
    assert_eq!(step.inputs[0].reference, "prime.patch.value");
    assert_eq!(step.inputs[0].value.as_ref().unwrap().text, "patch 2");
    let ran = step.as_it_ran;
    assert_eq!(ran.reply.unwrap().text, "One change: a name");
    assert_eq!(ran.tokens.as_deref(), Some("220 t"));
    let asked = ran.question.unwrap();
    assert_eq!(
        (asked.is_yes, asked.leads.as_deref()),
        (Some(true), Some("again"))
    );
    assert_eq!((asked.yes.as_str(), asked.no.as_str()), ("again", "go on"));

    // Another reply for the same step, and none of the text goes into the document.
    let replies = document.with_file_name("replies.yaml");
    let approved = FIX_REPLIES.replace("One change: a name", "Approved: # fine");
    std::fs::write(replies, approved).unwrap();
    let new = "Ask for one change only if a caller: would # notice it.\n{{prime.patch.value}}\n";
    let refused = page.runs.try_step(
        &first,
        REVIEW,
        &with(Some(new), None),
        &RunOptions::default(),
    );
    assert!(refused.unwrap_err().starts_with("clean_up has run since"));
    let models = [None, Some("small"), Some("large")];
    let ids = models.map(|model| page.try_step(&first, REVIEW, &with(Some(new), model)));
    for (id, model) in ids.iter().zip(models) {
        let tried = page.end_of_try(id);
        assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
        assert_eq!(tried.came.reply.unwrap().text, "Approved: # fine");
        assert_eq!(tried.came.model.as_deref(), model.or(Some("script")));
        assert_eq!(tried.came.tokens.as_deref(), Some("220 t"));
        assert_eq!(tried.prompt.as_deref(), Some(new));
        let asked = tried.came.question.unwrap();
        assert_eq!(asked.answer.as_deref(), Some("false"));
        assert_eq!(asked.leads.as_deref(), Some("go on"));
        let folder = desk.places.studio_state.join("runs").join(&first);
        let state = std::fs::read(folder.join("tries").join(id).join("state.json")).unwrap();
        let state: Value = serde_json::from_slice(&state).unwrap();
        assert_eq!(state["runtime"]["last_run"]["totals"]["tokens_sent"], 200);
        let sent = &state["prime"]["bug"]["fix"]["iter_1"]["review"]["meta"];
        assert!(sent.to_string().contains("notice it.\\npatch 2"), "{sent}");
    }
    assert_eq!(
        std::fs::read_to_string(&document).unwrap(),
        with_replies(FIX)
    );
    assert_eq!(desk.saved(&first), before);
    // It isn't a run: not in the list, the registry or the history.
    page.runs.show_list(true);
    page.wait("list", |page| !page.list.lines.is_empty());
    let all: Vec<_> = page.list.lines.iter().map(|line| &line.id).collect();
    assert_eq!(all, [&first]);
    let entries = registry::read_finished_entries(&desk.places.registry);
    assert_eq!(entries.len(), 1);
    let records = oscilloscope_core::history::read_all_records(&desk.places.history);
    assert_eq!(records.len(), 1);

    // The run goes on with the reply of the second one.
    let second = page.go_on(&first, REVIEW, &GoOnWith::Try(ids[1].clone()));
    page.run_to_its_end(&second);
    let after = desk.saved(&second);
    let fix = &after["prime"]["bug"]["fix"];
    assert_eq!(fix["iter_1"]["review"]["value"], "Approved: # fine");
    assert_eq!(fix["iter_2"], Value::Null);

    // They stay until they are closed, also for the next Studio.
    drop(page);
    let page = desk.open();
    let there: Vec<_> = page
        .runs
        .tries(&first)
        .into_iter()
        .map(|it| it.id)
        .collect();
    assert_eq!(there, ids);
    page.runs.close_try(&ids[0]).unwrap();
    assert_eq!(page.runs.tries(&first).len(), 2);
    assert!(page.runs.close_try("../../runs").is_err());
}

#[test]
fn a_try_of_a_tool_says_what_it_does_and_one_can_be_stopped() {
    if electricity().is_none() {
        return;
    }
    let slow = "
effects:
  - type: tool
    name: work
    provider: shell
    params: {command: sleep, args: ['{{input.seconds}}'], allowed_commands: [sleep]}
interface: {inputs: {seconds: {type: string, default: '0'}}}
";
    let desk = Desk::new();
    let document = desk.document("slow.yml", slow);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    // As if the run had been one that takes its time.
    let file = desk
        .places
        .studio_state
        .join("runs")
        .join(&first)
        .join("state.json");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace("\"seconds\": \"0\"", "\"seconds\": \"20\""),
    )
    .unwrap();
    let nothing = TryWith::default();
    let asked = page
        .runs
        .before_try(&first, "prime.work", &nothing)
        .unwrap();
    let notes: Vec<_> = asked.notes.iter().map(|it| (it.kind, &*it.text)).collect();
    assert_eq!(
        notes,
        [(StartNoteKind::Does, "work does this again: sleep 0")]
    );
    let ids: Vec<_> = (0..4)
        .map(|_| page.try_step(&first, "prime.work", &nothing))
        .collect();
    let options = RunOptions {
        allow: asked.asks,
        ..RunOptions::default()
    };
    let more = page.runs.try_step(&first, "prime.work", &nothing, &options);
    assert!(more.unwrap_err().starts_with("Four tries go already"));
    let goes = |page: &Page| ids.iter().all(|id| page.tries.contains_key(id));
    page.wait("four tries", goes);
    let started = Instant::now();
    page.runs.stop_try(&ids[0]).unwrap();
    assert_eq!(page.end_of_try(&ids[0]).status, TryStatus::Stopped);
    for id in &ids[1..] {
        page.runs.close_try(id).unwrap();
    }
    assert_eq!(page.runs.tries(&first).len(), 1);
    let folder = desk
        .places
        .studio_state
        .join("runs")
        .join(&first)
        .join("tries");
    while std::fs::read_dir(&folder).unwrap().count() > 1 {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "they are never gone"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_step_of_a_run_that_somebody_else_started_is_tried_only_with_the_text_that_ran() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let text = with_replies(
        "effects:\n  - {type: prompt, name: a, template: {file: ask.md}}\n  - type: if\n    \
         name: fine\n    if: {mode: cel, expr: \"state.prime.a.value == 'one'\"}\n    \
         then: [{type: yield, name: b, template: b}]\n",
    );
    let document = desk.scripted("ask.yml", &text, "prime.a: [{text: one}]\n");
    std::fs::write(document.with_file_name("ask.md"), "Say one.\n").unwrap();
    let folder = desk.places.home.join("mine");
    std::fs::create_dir(&folder).unwrap();
    let mut command = std::process::Command::new(electricity().unwrap());
    command.arg("run").arg(&document).arg("--quiet").env_clear();
    command.arg("--out").arg(folder.join("state.json"));
    command.arg("--events").arg(folder.join("events.jsonl"));
    command.env("HOME", &desk.places.home);
    command.env("USERPROFILE", &desk.places.home);
    command.env("PATH", std::env::var_os("PATH").unwrap());
    assert!(command.output().unwrap().status.success());
    let mut page = desk.open();
    let run = page.runs.choose_files(&folder).unwrap();
    let step = page.runs.try_step_of(&run, "prime.a").unwrap();
    let prompt = step.prompt.unwrap();
    assert_eq!(
        (&*prompt.text, prompt.file.as_deref()),
        ("Say one.\n", Some("ask.md"))
    );
    let asked = step.as_it_ran.question.unwrap();
    assert_eq!((asked.leads.as_deref(), &*asked.no), (Some("b"), "go on"));
    let id = page.try_step(&run, "prime.a", &with(Some("Say two."), None));
    let tried = page.end_of_try(&id);
    assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
    assert_eq!(tried.came.question.unwrap().leads.as_deref(), Some("b"));
    let kept = desk.places.studio_state.join("tries").join(&id);
    let copy = std::fs::read_to_string(kept.join("document.yml")).unwrap();
    assert!(
        copy.contains("Say two.") && !copy.contains("ask.md"),
        "{copy}"
    );
    let file = std::fs::read_to_string(document.with_file_name("ask.md")).unwrap();
    assert_eq!(file, "Say one.\n");

    // Its text is only the document's as long as nobody changes that.
    std::fs::write(&document, format!("{text}# later\n")).unwrap();
    let step = page.runs.try_step_of(&run, "prime.a").unwrap();
    assert!(
        step.cannot
            .unwrap()
            .starts_with("ask.yml has changed since this run")
    );
    // And with the run its tries are gone.
    std::fs::remove_dir_all(&folder).unwrap();
    drop(page);
    drop(desk.open());
    assert!(!kept.exists());
}
