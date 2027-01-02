//! Runs as a person has them: in the list, open, started and stopped. Each test has a home folder of
//! its own, so nothing here sees or touches this computer's runs.
//!
//! The ones that start a run need an electricity: `STUDIO_TEST_ELECTRICITY=<its path>`. Without it
//! they do nothing.

#[cfg(unix)]
mod ending;
mod playback;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use oscilloscope_core::registry::{self, RegistryEntry, RunEnd};
use playback::Recording;
use serde_json::{Value, json};
use studio_core::document::UnsupportedKind;
use studio_core::engine::EngineName;
use studio_core::models::NamedModel;
use studio_core::places::Places;
use studio_core::run_list::{RunGroup, RunLine, RunList};
use studio_core::run_model::ModelFrom;
use studio_core::run_reader::Computer;
use studio_core::run_view::{RunStatus, RunView};
use studio_core::runs::{
    GoOnWith, InUsed, KeptFile, News, OnlyInCof, OpenText, RunInput, RunOptions, Runs,
    StartNoteKind, StartOf, TryStatus, TryView, TryWith,
};
use studio_core::settings::{Settings, SettingsFile};
use studio_core::shell::Environment;

/// So long a test waits for what has to come.
const PATIENCE: Duration = Duration::from_secs(30);

struct Desk {
    folder: tempfile::TempDir,
    places: Places,
}

/// No engine runs in these tests on Windows.
#[cfg(unix)]
impl Drop for Desk {
    fn drop(&mut self) {
        ending::end_runs(&self.places);
    }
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
        #[cfg(unix)]
        ending::also_from_outside(folder.path());
        Desk {
            places: Places::new(&home, |_| None),
            folder,
        }
    }

    fn open(&self) -> Page {
        self.open_with(&[])
    }

    /// With the `cof` that `STUDIO_TEST_COF` names, if it does.
    fn open_with_cof(&self) -> Option<Page> {
        let cof = PathBuf::from(std::env::var_os("STUDIO_TEST_COF")?);
        let path = std::env::var_os("PATH").unwrap();
        let folders = std::iter::once(cof.parent().unwrap().to_path_buf());
        let path = std::env::join_paths(folders.chain(std::env::split_paths(&path))).unwrap();
        Some(self.open_with(&[("PATH", path.to_str().unwrap())]))
    }

    /// With these variables, too.
    fn open_with(&self, variables: &[(&str, &str)]) -> Page {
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
        for (name, value) in variables {
            environment.0.insert(name.into(), value.into());
        }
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
            News::Questions(_) => {}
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

/// Nine steps, some in others, with two tools that only `cof` has.
const PAGES: &str = "\
runtime: {persistence: {enabled: true, provider: sqlite}}
effects:
  - {type: tool, name: extracted, provider: pdf_extract, params: {path: a.pdf}}
  - {type: tool, name: pages, provider: python_eval, params: {code: '1'}}
  - type: if
    name: is_long
    if: {expr: 'true'}
    then:
      - {type: tool, name: words, provider: Python_Eval, params: {code: '1'}}
      - {type: tool, provider: pdf_extract, params: {path: b.pdf}}
  - {type: tool, name: c, provider: pdf_extract, params: {path: c.pdf}}
  - {type: tool, name: d, provider: pdf_extract, params: {path: d.pdf}}
  - {type: tool, name: e, provider: python_eval, params: {code: '1'}}
  - {type: tool, name: f, provider: python_eval, params: {code: '1'}}
  - {type: tool, name: g, provider: pdf_extract, params: {path: g.pdf}}
  - {type: prompt, name: say, provider: 'litellm:gpt', template: Hello}
  - {type: tool, name: day, provider: clock, params: {mode: now}}
";

fn only_in_cof(kind: UnsupportedKind, name: &str, steps: &[&str]) -> OnlyInCof {
    OnlyInCof {
        kind,
        name: name.to_string(),
        steps: steps.iter().map(|step| step.to_string()).collect(),
        used: Vec::new(),
        only_in_run: false,
    }
}

#[test]
fn what_only_cof_has_is_told_once_with_the_steps_that_have_it() {
    let desk = Desk::new();
    let document = desk.document("pages.yml", PAGES);
    let page = desk.open();
    let extract = ["extracted", "tool", "c", "d", "g"];
    let told = page.runs.before_run(&document, None).unwrap().unsupported;
    let expected = [
        only_in_cof(UnsupportedKind::Field, "runtime.persistence", &[]),
        only_in_cof(UnsupportedKind::Tool, "pdf_extract", &extract),
        only_in_cof(
            UnsupportedKind::Tool,
            "python_eval",
            &["pages", "words", "e", "f"],
        ),
        only_in_cof(UnsupportedKind::Adapter, "litellm", &["say"]),
    ];
    assert_eq!(told, expected);
}

#[test]
fn a_document_that_needs_cof_since_it_was_asked_about_is_refused_in_one_sentence() {
    let desk = Desk::new();
    let document = desk.document("pages.yml", QUICK);
    let page = desk.open();
    assert_eq!(
        page.runs.before_run(&document, None).unwrap().unsupported,
        []
    );
    desk.document("pages.yml", PAGES);
    let options = RunOptions::default();
    let error = page.runs.start(&document, None, &[], &options);
    let names = "runtime.persistence, pdf_extract, python_eval, litellm";
    let refused = format!("electricity can't run it: only cof has {names}");
    assert_eq!(error.unwrap_err(), refused);
}

/// A step with a tool that only `cof` has.
const EXTRACT: &str = "{type: tool, name: extracted, provider: pdf_extract, params: {path: a.pdf}}";
/// The marker of a run that electricity refuses before its first step, or at a step that uses something.
const REFUSED: &str = "is a preview and can't run this orchestration";

/// What the window says is what electricity refuses before the first step, and nothing else.
#[test]
fn a_used_document_that_needs_cof_is_told_with_its_name() {
    let desk = Desk::new();
    let project = desk.has_libraries();
    let write = |name: &str, steps: &str| {
        let file = project.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("effects: [{steps}]\n")).unwrap();
        file
    };
    write("parts/read.yml", EXTRACT);
    write("parts/more.yml", "{type: use, name: a, path: read.yml}");
    write("shelf/pdf.yml", EXTRACT);
    write("shelf/around.yml", "{type: use, name: a, path: pdf.yml}");
    write(
        "parts/broken.yml",
        &format!("{EXTRACT}, {{type: nothing, name: b}}"),
    );
    let asks = "{type: prompt, name: say, provider: 'litellm:gpt', template: Hello}";
    write("parts/asks.yml", asks);
    let plan = "{type: reflector, name: plan, allow_tools: [pdf_extract]";
    let lets = format!("{plan}, effects: [{{type: yield, name: a, template: a}}]}}");
    write("parts/lets.yml", &lets);
    let lets = "{type: use, name: b, path: sets.yml, allow_tools: [pdf_extract]}";
    write("parts/lets_use.yml", lets);
    let settings = "runtime: {persistence: {enabled: true, provider: sqlite}}\nplugins: [a.b]\n";
    let sets = write("parts/sets.yml", "{type: yield, name: a, template: a}");
    let text = std::fs::read_to_string(&sets).unwrap();
    std::fs::write(&sets, settings.to_string() + &text).unwrap();
    let page = desk.open();
    let uses = |what: &str| format!("{{type: use, name: part, {what}}}");
    let never = |step: &str| {
        let no = "{mode: cel, expr: 'false'}";
        format!("{{type: if, name: is_long, if: {no}, then: [{step}]}}")
    };
    let no_items = |step: &str| {
        let each = "{in: input.none, as: it}";
        format!("{{type: loop, name: each, each: {each}, body: [{step}]}}")
    };
    let inline = format!("inline: 'effects: [{EXTRACT}]'");
    let read = Some("parts/read.yml");
    for (steps, expected) in [
        (uses("path: parts/read.yml"), read),
        (uses("orchestration: parts/read.yml"), read),
        (uses("path: parts/read.yml, on_error: skip"), read),
        (uses("path: parts/more.yml"), read),
        // No run comes to these, and electricity refuses it all the same.
        (never(&uses("path: parts/read.yml")), read),
        (no_items(&uses("path: parts/read.yml")), read),
        (never(&uses("ref: 'shelf:pdf'")), Some("shelf:pdf")),
        (never(&uses("ref: 'shelf:around'")), Some("shelf/pdf.yml")),
        // These it knows only once it comes to them.
        (never(&uses(&inline)), None),
        (never(&uses("path: 'parts/{{input.which}}.yml'")), None),
        (never(&uses("path: parts/broken.yml")), None),
        (never(&uses("path: parts/asks.yml")), None),
        // Only in the document itself it looks at what a model may use.
        (uses("path: parts/lets_use.yml"), None),
        (never(&uses("path: parts/lets.yml")), None),
        // Nobody reads the settings of a used document.
        (uses("path: parts/sets.yml"), None),
    ] {
        let document = write("a.yml", &steps);
        let text = std::fs::read_to_string(&document).unwrap();
        let inputs = "interface: {inputs: {none: {default: []}, which: {default: read}}}\n";
        std::fs::write(&document, inputs.to_string() + &text).unwrap();
        let told = page.runs.before_run(&document, None).unwrap();
        let expected = expected.map(|name| OnlyInCof {
            used: vec![InUsed {
                document: name.to_string(),
                steps: vec!["extracted".to_string()],
            }],
            ..only_in_cof(UnsupportedKind::Tool, "pdf_extract", &[])
        });
        assert_eq!(told.unsupported, Vec::from_iter(expected), "{steps}");
        let is_refused = !told.unsupported.is_empty();
        if is_refused {
            let options = RunOptions {
                allow: told.asks,
                ..RunOptions::default()
            };
            let error = page.runs.start(&document, None, &[], &options);
            let refused = "electricity can't run it: only cof has pdf_extract";
            assert_eq!(error.unwrap_err(), refused, "{steps}");
        }
        if electricity().is_some() {
            let error = desk.error_with(&document, &["--allow-capabilities", "fs-read"]);
            assert_eq!(error.contains(REFUSED), is_refused, "{steps}: {error}");
            assert!(is_refused || error.is_empty(), "{steps}: {error}");
        }
    }
}

#[test]
fn a_tool_that_a_model_may_use_is_a_reason_for_cof_with_the_step_that_allows_it() {
    let desk = Desk::new();
    let page = desk.open();
    let said = "{type: yield, name: said, template: a}";
    let lets = |name: &str, tools: &str| {
        format!("{{type: reflector, name: {name}, effects: [{said}], allow_tools: [{tools}]}}")
    };
    let never = |steps: &str| {
        let no = "{mode: cel, expr: 'false'}";
        format!("{{type: if, name: is_long, if: {no}, then: [{steps}]}}")
    };
    let part = "{type: use, name: part, path: part.yml, allow_tools: [web_fetch]}";
    let ignored =
        format!("{{type: dynamic, name: all, effects: [{said}], allow_tools: [pdf_extract]}}");
    desk.document("part.yml", &format!("effects: [{said}]\n"));
    let extract = |steps: &[&str]| only_in_cof(UnsupportedKind::Tool, "pdf_extract", steps);
    let fetch = only_in_cof(UnsupportedKind::Tool, "web_fetch", &["part"]);
    for (steps, expected) in [
        (
            never(&lets("plan", "shell, ' PDF_Extract '")),
            vec![extract(&["plan"])],
        ),
        (part.to_string(), vec![fetch.clone()]),
        // The same tool twice is one reason.
        (
            never(&format!(
                "{}, {part}, {EXTRACT}",
                lets("plan", "pdf_extract")
            )),
            vec![extract(&["extracted", "plan"]), fetch],
        ),
        (never(&lets("plan", "shell")), vec![]),
        // Another kind of step ignores it.
        (ignored, vec![]),
    ] {
        let document = desk.document("a.yml", &format!("effects: [{steps}]\n"));
        let told = page.runs.before_run(&document, None).unwrap().unsupported;
        assert_eq!(told, expected, "{steps}");
        if electricity().is_some() {
            let error = desk.error_of(&document);
            let is_refused =
                error.contains(REFUSED) || error.contains("'allow_tools' names unknown");
            assert_eq!(is_refused, !told.is_empty(), "{steps}: {error}");
        }
    }
    // cof hasn't that one either.
    let text = format!("effects: [{}]\n", lets("plan", "pdf_extrakt"));
    let document = desk.document("a.yml", &text);
    let told = page.runs.before_run(&document, None).unwrap().unsupported;
    assert_eq!(told, []);
}

#[test]
fn a_tool_of_the_document_and_of_what_it_uses_is_told_once() {
    let desk = Desk::new();
    let project = desk.has_libraries();
    let also = EXTRACT.replace("extracted", "also");
    let evaluates = "{type: tool, name: pages, provider: python_eval, params: {code: '1'}}";
    std::fs::create_dir(project.join("flows")).unwrap();
    let part = |name: &str, steps: &str| {
        std::fs::write(project.join(name), format!("effects: [{steps}]\n")).unwrap();
    };
    part("read.yml", &format!("{EXTRACT}, {evaluates}, {also}"));
    let used = "{type: use, name: a, path: ../read.yml}, {type: use, name: b, ref: comic_strip}";
    part("flows/a.yml", &format!("{EXTRACT}, {used}"));
    let page = desk.open();
    let document = project.join("flows/a.yml");
    let told = |folder: Option<&Path>| page.runs.before_run(&document, folder).unwrap().unsupported;
    let told_from = told(Some(&project));
    let names: Vec<&str> = told_from.iter().map(|it| &*it.name).collect();
    assert_eq!(names, ["pdf_extract", "python_eval", "comfyui"]);
    let in_used = |document: &str, steps: &[&str]| InUsed {
        document: document.to_string(),
        steps: steps.iter().map(|step| step.to_string()).collect(),
    };
    assert_eq!(told_from[0].steps, ["extracted"]);
    assert_eq!(
        told_from[0].used,
        [in_used("read.yml", &["extracted", "also"])]
    );
    assert!(told_from[1].steps.is_empty());
    assert_eq!(told_from[1].used, [in_used("read.yml", &["pages"])]);
    assert_eq!(told_from[2].used[0].document, "comic_strip");
    // From somewhere else a person needs all of its path.
    let place = Path::new("~").join("project").join("read.yml");
    let place = place.to_string_lossy();
    assert_eq!(told(None)[1].used, [in_used(&place, &["pages"])]);
}

#[test]
fn what_only_the_config_of_a_run_has_is_told_before_it() {
    let desk = Desk::new();
    let document = desk.document("a.yml", "");
    let config = desk.places.home.join(".config/circuitry/config.json");
    let page = desk.open();
    let told = |settings: &Value, text: &str| {
        std::fs::write(&config, settings.to_string()).unwrap();
        std::fs::write(&document, text).unwrap();
        let told = page.runs.before_run(&document, None).unwrap().unsupported;
        if !told.is_empty() {
            let error = page
                .runs
                .start(&document, None, &[], &RunOptions::default());
            let error = error.unwrap_err();
            assert!(error.starts_with("electricity can't run it: only cof has"));
        }
        if electricity().is_some() {
            let error = desk.error_of(&document);
            assert_eq!(error.contains(REFUSED), !told.is_empty(), "{text}: {error}");
        }
        told
    };
    let of_config = |name: &str| OnlyInCof {
        only_in_run: true,
        ..only_in_cof(UnsupportedKind::Field, name, &[])
    };
    let dsn = "postgres://127.0.0.1:1/a";
    let persists = json!({"runtime": {"persistence": {"enabled": true, "dsn": dsn}}});
    assert_eq!(told(&persists, QUICK), [of_config("runtime.persistence")]);
    let off = format!("runtime: {{persistence: {{enabled: false}}}}\n{QUICK}");
    assert_eq!(told(&persists, &off), []);
    let own = format!("runtime: {{persistence: {{enabled: true, dsn: '{dsn}'}}}}\n{QUICK}");
    let persistence = only_in_cof(UnsupportedKind::Field, "runtime.persistence", &[]);
    assert_eq!(told(&persists, &own), [persistence]);
    assert_eq!(
        told(&json!({"plugins": ["a.b"]}), QUICK),
        [of_config("plugins")]
    );
    let records = json!({"runtime": {"record_to": ["jsonl"]}});
    assert_eq!(told(&records, QUICK), [of_config("runtime.record_to")]);
    let none = format!("runtime: {{record_to: []}}\n{QUICK}");
    assert_eq!(told(&records, &none), []);
    let own = format!("runtime: {{record_to: [{{kind: sqlite}}]}}\n{QUICK}");
    let of_document = only_in_cof(UnsupportedKind::Field, "runtime.record_to", &[]);
    assert_eq!(told(&json!({}), &own), [of_document]);
    // Those are only allowed.
    assert_eq!(told(&json!({"enabled_plugins": ["a.b"]}), QUICK), []);

    let litellm = json!({"default_adapter": " LiteLLM", "default_model": "gpt"});
    let adapter = |steps: &[&str]| [only_in_cof(UnsupportedKind::Adapter, "litellm", steps)];
    let of_run = || {
        let [adapter] = adapter(&[]);
        [OnlyInCof {
            only_in_run: true,
            ..adapter
        }]
    };
    assert_eq!(told(&litellm, ONE_STEP), of_run());
    let own = format!("adapter: litellm\n{ONE_STEP}");
    assert_eq!(told(&litellm, &own), adapter(&[]));
    assert_eq!(told(&litellm, QUICK), []);
    let alias = json!({"default_adapter": "mine", "default_model": "gpt",
        "runtime": {"adapters": {"mine": {"adapter": "litellm"}}}});
    assert_eq!(told(&alias, ONE_STEP), of_run());
    let named = ONE_STEP.replace("name: say", "name: say, provider: 'mine:gpt'");
    assert_eq!(told(&alias, &named), adapter(&["say"]));
}

/// The settings of a document that was fetched count only where the person says so.
#[test]
fn what_a_fetched_document_may_not_set_is_no_reason_for_cof() {
    let desk = Desk::new();
    desk.has_libraries();
    let library = desk.places.home.join(".cache/circuitry/library/hub/abc");
    let document = library.join("fetched.yml");
    let sets = "runtime: {persistence: {enabled: true, dsn: 'postgres://127.0.0.1:1/a'}}\n";
    std::fs::write(&document, format!("{sets}plugins: [a.b]\n{PLAIN}")).unwrap();
    let page = desk.open();
    let told = || page.runs.before_run(&document, None).unwrap().unsupported;
    assert_eq!(told(), []);
    if electricity().is_some() {
        assert_eq!(desk.error_of(&document), "");
    }
    let config = desk.places.home.join(".config/circuitry/config.json");
    let mut all: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    all["trust_orchestration_runtime"] = json!(true);
    std::fs::write(&config, all.to_string()).unwrap();
    let names = told().into_iter().map(|it| it.name);
    assert_eq!(
        names.collect::<Vec<_>>(),
        ["runtime.persistence", "plugins"]
    );
    if electricity().is_some() {
        assert!(desk.error_of(&document).contains(REFUSED));
    }
    // What it uses counts as for any other document.
    std::fs::write(
        &document,
        "effects: [{type: use, name: a, path: part.yml}]\n",
    )
    .unwrap();
    std::fs::write(library.join("part.yml"), format!("effects: [{EXTRACT}]\n")).unwrap();
    assert_eq!(told()[0].used[0].document, "part.yml");
    if electricity().is_some() {
        let error = desk.error_with(&document, &["--allow-capabilities", "fs-read"]);
        assert!(error.contains(REFUSED), "{error}");
    }
}

#[test]
fn another_model_can_be_one_that_electricity_runs() {
    let desk = Desk::new();
    let document = desk.document("a.yml", ONE_STEP);
    let page = desk.open();
    let choose = |provider: &str| {
        let model = NamedModel {
            provider: provider.to_string(),
            model: "gpt".to_string(),
        };
        let chosen = page.runs.choose_model(&document, None, Some(model));
        let unsupported = chosen.unwrap().unsupported;
        let before = page.runs.before_run(&document, None).unwrap();
        assert_eq!(unsupported, before.unsupported);
        unsupported
    };
    let adapter = only_in_cof(UnsupportedKind::Adapter, "litellm", &[]);
    let of_run = OnlyInCof {
        only_in_run: true,
        ..adapter.clone()
    };
    assert_eq!(choose("litellm"), [of_run]);
    assert_eq!(choose("ollama"), []);
    // The one that the document names stays the reason.
    std::fs::write(&document, format!("adapter: litellm\n{ONE_STEP}")).unwrap();
    assert_eq!(choose("ollama"), [adapter]);
}

/// A page that finds only this `cof`, which says *says* to everything. The computer that the test
/// runs on can have one, too.
#[cfg(unix)]
fn with_a_cof(desk: &Desk) -> (Page, impl Fn(&str)) {
    use std::os::unix::fs::PermissionsExt;
    let bin = desk.places.home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let page = desk.open_with(&[("PATH", bin.to_str().unwrap())]);
    let cof = bin.join("cof");
    let says = move |says: &str| {
        std::fs::write(&cof, format!("#!/bin/sh\necho '{says}'\n")).unwrap();
        std::fs::set_permissions(&cof, PermissionsExt::from_mode(0o755)).unwrap();
    };
    (page, says)
}

#[cfg(unix)]
#[test]
fn a_cof_can_run_documents_and_be_too_old_to_start_from_a_step() {
    let desk = Desk::new();
    let (page, says) = with_a_cof(&desk);
    for (version, new_enough, starts_from_a_step) in [
        ("0.2.1", false, false),
        ("0.3.0", true, false),
        ("0.4.0", true, true),
    ] {
        says(&format!("cof {version}"));
        let found = page.runs.engines().cof.unwrap();
        assert_eq!(found.version.as_deref(), Some(version));
        let can = (found.new_enough, found.starts_from_a_step);
        assert_eq!(can, (new_enough, starts_from_a_step), "{version}");
    }
}

#[cfg(unix)]
#[test]
fn a_yes_is_not_kept_for_a_run_that_no_cof_can_start() {
    let desk = Desk::new();
    let document = desk.document("pages.yml", PAGES);
    let (page, says) = with_a_cof(&desk);
    let model = NamedModel {
        provider: "ollama".to_string(),
        model: "qwen4".to_string(),
    };
    let chosen = page.runs.choose_model(&document, None, Some(model));
    chosen.unwrap();
    let asks = page.runs.before_run(&document, None).unwrap().asks;
    assert!(!asks.is_empty());
    let place = Path::new("~").join(".local").join("bin").join("cof");
    let place = place.display();
    for (it_says, refused) in [
        ("no", format!("cof doesn't say its version: {place}")),
        (
            "cof 0.2.1",
            format!("cof 0.2.1 is too old for the Studio: {place}"),
        ),
        // It says so in place of its help, too, which then has no `--model`.
        (
            "cof 0.4.0",
            "cof 0.4.0 can't be given a model for a run: a newer one can".to_string(),
        ),
    ] {
        says(it_says);
        let options = RunOptions {
            engine: Some(EngineName::Cof),
            allow: asks.clone(),
            ..RunOptions::default()
        };
        let error = page.runs.start(&document, None, &[], &options);
        assert_eq!(error.unwrap_err(), refused);
        let still = page.runs.before_run(&document, None).unwrap().asks;
        assert_eq!(still, asks, "after {it_says:?}");
    }
    assert!(desk.kept().is_empty());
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
        self.error_with(document, &[])
    }

    fn error_with(&self, document: &Path, options: &[&str]) -> String {
        let mut command = std::process::Command::new(electricity().unwrap());
        command.arg("run").arg(document).arg("--quiet").env_clear();
        command.args(options);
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

/// The files that aren't saved and that what starts reads for sure, and the others that it may read.
fn read_by(
    page: &Page,
    of: &StartOf,
    folder: &Path,
    unsaved: &[&str],
) -> (Vec<String>, Vec<String>) {
    let names: Vec<String> = unsaved.iter().map(|name| name.to_string()).collect();
    let found = page.runs.unsaved_used(of, folder, &names).unwrap();
    (found.used, found.may_read)
}

#[test]
fn the_files_that_a_document_reads_are_known_before_its_run() {
    let desk = Desk::new();
    let main = "\
prompts: {tone: {file: prompts/tone.md}}
effects:
  - {type: prompt, name: draft, template: {file: prompts/draft.md}}
  - type: if
    if: {expr: 'true'}
    then:
      - {type: use, name: greet, path: parts/greet.yml}
      - {type: use, name: inside, inline: 'effects: [{type: use, name: a, path: inner.yml}]'}
";
    let document = desk.document("main.yml", main);
    let folder = document.parent().unwrap();
    for (name, text) in [
        ("prompts/tone.md", "Kindly.\n"),
        ("prompts/draft.md", "Draft.\n"),
        ("prompts/other.md", "Other.\n"),
        (
            "parts/greet.yml",
            "effects: [{type: prompt, name: a, template: {file: hello.md}}]\n",
        ),
        ("parts/hello.md", "Hello.\n"),
        ("inner.yml", PLAIN),
        ("other.yml", PLAIN),
    ] {
        std::fs::create_dir_all(folder.join(name).parent().unwrap()).unwrap();
        std::fs::write(folder.join(name), text).unwrap();
    }
    let page = desk.open();
    let of = StartOf::Document("main.yml".to_string());
    let read = |unsaved: &[&str]| read_by(&page, &of, folder, unsaved);
    let only = |names: &[&str]| (names.iter().map(|it| it.to_string()).collect(), vec![]);
    let prompts = [
        "prompts/other.md",
        "prompts/draft.md",
        "prompts/tone.md",
        "parts/hello.md",
        "other.yml",
    ];
    let (mut found, more) = read(&prompts);
    found.sort();
    let expected = ["parts/hello.md", "prompts/draft.md", "prompts/tone.md"];
    assert_eq!((found, more), only(&expected));
    // A document is saved before anything that it names, for it can name something else by now.
    assert_eq!(read(&["parts/hello.md", "main.yml"]), only(&["main.yml"]));
    let part = ["parts/hello.md", "prompts/draft.md", "parts/greet.yml"];
    assert_eq!(read(&part), only(&["parts/greet.yml"]));
    assert_eq!(read(&["inner.yml"]), only(&["inner.yml"]));
    assert_eq!(read(&["other.yml"]), only(&[]));

    // What is on the disk can't be read, and the editor has it corrected.
    std::fs::write(folder.join("parts/greet.yml"), "effects: [").unwrap();
    assert_eq!(read(&["parts/greet.yml"]), only(&["parts/greet.yml"]));
    // A file that somebody has deleted meanwhile is asked about when it is saved.
    std::fs::remove_file(folder.join("prompts/draft.md")).unwrap();
    assert_eq!(read(&["prompts/draft.md"]).0, ["prompts/draft.md"]);
    // One that can't be read isn't started, and `before_run` says why.
    std::fs::write(&document, "effects: [").unwrap();
    assert_eq!(read(&["other.yml"]), only(&[]));
}

#[cfg(unix)]
#[test]
fn a_file_that_a_document_reads_by_a_link_is_known_by_its_own_name() {
    let desk = Desk::new();
    let text = "effects: [{type: prompt, name: a, template: {file: link.md}}]\n";
    let document = desk.document("main.yml", text);
    let folder = document.parent().unwrap();
    std::fs::write(folder.join("own.md"), "Say one.\n").unwrap();
    std::os::unix::fs::symlink("own.md", folder.join("link.md")).unwrap();
    let page = desk.open();
    let of = StartOf::Document("main.yml".to_string());
    let (used, _) = read_by(&page, &of, folder, &["own.md"]);
    assert_eq!(used, ["own.md"]);
}

#[test]
fn a_document_that_can_read_more_files_than_it_names_says_so() {
    let desk = Desk::new();
    let step = |step: &str| format!("effects: [{{{step}}}]\n");
    let from = "file: {from: input.file}, within: {from: input.folder}";
    let says_what = [
        (
            step("type: yield, name: a, template: '{file: a.md}'"),
            false,
        ),
        (
            step("type: tool, name: a, provider: json, params: {}"),
            false,
        ),
        (step("type: use, name: a, path: '{{input.part}}.yml'"), true),
        (step("type: use, name: a, inline: 'effects: ['"), true),
        (
            step(&format!("type: prompt, name: a, template: {{{from}}}")),
            true,
        ),
        (
            step("type: tool, name: a, provider: shell, params: {command: ls}"),
            true,
        ),
        (step("type: reflector, name: a, template: Plan it"), true),
        (
            step("type: tool, name: a, provider: mcp, params: {server: files, tool: read}"),
            true,
        ),
        (
            step("type: tool, name: a, provider: http, params: {url: 'http://127.0.0.1:9/'}"),
            false,
        ),
        (
            step("type: use, name: a, inline: '{{input.steps}}: 1', allow_tools: [mcp]"),
            true,
        ),
        (step("type: use, name: a, path: part.yml"), true),
    ];
    let part = step("type: tool, name: a, provider: fs, params: {op: read, path: a.md}");
    let folder = desk.document("part.yml", &part);
    let folder = folder.parent().unwrap();
    let page = desk.open();
    for (text, reads_more) in says_what {
        desk.document("main.yml", &text);
        let of = StartOf::Document("main.yml".to_string());
        let found = read_by(&page, &of, folder, &["a.md"]);
        let others = Vec::from_iter(reads_more.then(|| "a.md".to_string()));
        assert_eq!(found, (vec![], others), "{text}");
    }
}

#[test]
fn a_new_run_and_a_try_read_the_files_of_their_document() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let replies = "prime.a: [{text: one}]\nprime.b: [{text: two}]\n";
    let list = "  - {type: tool, name: ls, provider: shell, params: {command: ls}}\n";
    let document = desk.scripted("ask.yml", &with_replies(&format!("{ASK}{list}")), replies);
    let folder = document.parent().unwrap();
    std::fs::write(folder.join("ask.md"), "Say one.\n").unwrap();
    std::fs::write(folder.join("more.md"), "Say two.\n").unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let try_with = |prompt: Option<&str>| StartOf::Try {
        run: first.clone(),
        step: "prime.a".to_string(),
        changed: with(prompt, None),
    };
    let go_on = StartOf::GoOn(first.clone());
    let read = |of: &StartOf, unsaved: &[&str]| read_by(&page, of, folder, unsaved).0;
    let both = ["more.md", "ask.md"];
    let mut found = read(&go_on, &both);
    found.sort();
    assert_eq!(found, ["ask.md", "more.md"]);
    assert_eq!(read(&go_on, &["ask.md", "ask.yml"]), ["ask.yml"]);
    // The text that ran stands for the document, and another prompt for its file.
    assert_eq!(read(&try_with(None), &["ask.yml"]), [""; 0]);
    let mut found = read(&try_with(None), &both);
    found.sort();
    assert_eq!(found, ["ask.md", "more.md"]);
    assert_eq!(read(&try_with(Some("Say it.")), &both), ["more.md"]);
    // The new run comes to `ls`, which can read any file, and a try of another step doesn't.
    let others = |of: &StartOf| read_by(&page, of, folder, &["other.md"]).1;
    assert_eq!(others(&go_on), ["other.md"]);
    assert_eq!(others(&try_with(None)), [""; 0]);
    let list = StartOf::Try {
        run: first.clone(),
        step: "prime.ls".to_string(),
        changed: TryWith::default(),
    };
    let found = read_by(&page, &list, folder, &["other.md", "ask.yml"]);
    assert_eq!(found, (vec![], vec!["other.md".to_string()]));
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

    // Also one that only the document's own settings name.
    let sources = "runtime: {library: {sources: [{type: github, repo: somebody/own}]}}\n";
    let (_, own) = before("c.yml", &(sources.to_string() + &uses(&["own:part"])));
    assert!(own.not_fetched[0].contains("`cof library refresh own`"));
    assert_eq!(own.settings[0].path, "runtime.library.sources");
    assert_eq!(own.asks[1..], ["use:own:part"]);
    assert!(own.must_fetch);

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
    params: {command: sleep, args: ['90'], allowed_commands: [sleep]}
finally:
  - type: tool
    name: tidy
    provider: shell
    params: {command: sleep, args: ['90'], allowed_commands: [sleep]}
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
    // Both are written once the engine is gone, a moment after it has told of the end.
    let read_records = || oscilloscope_core::history::read_all_records(&desk.places.history);
    let started = Instant::now();
    while read_records().is_empty() {
        assert!(started.elapsed() < PATIENCE, "it never came to the history");
        std::thread::sleep(Duration::from_millis(20));
    }
    let records = read_records();
    assert_eq!(records.len(), 1);
    let entries = registry::read_finished_entries(&desk.places.registry);
    assert_eq!(entries.len(), 1);
    assert_eq!(Path::new(&entries[0].run_dir), folder);
    assert!(entries[0].launcher.starts_with("studio "));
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
    assert!(started.elapsed() < PATIENCE);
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
    // Its files say so first. The program is there for a moment longer, and can still be told.
    let started = Instant::now();
    while page.runs.stop(&id).is_ok() {
        assert!(started.elapsed() < PATIENCE, "its program never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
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

/// `cof` is only there where `STUDIO_TEST_COF` names it.
#[test]
fn a_refused_document_has_its_reason_before_the_run_in_the_run_and_in_the_list() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let (mut page, has_cof) = match desk.open_with_cof() {
        Some(page) => (page, true),
        None => (desk.open(), false),
    };
    page.runs.show_list(true);
    let mut engines = vec![EngineName::Electricity];
    engines.extend(has_cof.then_some(EngineName::Cof));
    let document = desk.document("a.yml", QUICK);
    assert_eq!(page.runs.before_run(&document, None).unwrap().error, None);
    let mut refused = Vec::new();
    for (step, place, reason) in [
        (
            "{type: promt, name: say, template: Hi}",
            "effects[0].type",
            "did you mean 'prompt'?",
        ),
        (
            "{type: tool, name: list, provider: shell, params: {comand: ls}}",
            "effects[0].params.comand",
            "the tool 'shell' has no parameter 'comand'",
        ),
    ] {
        std::fs::write(&document, format!("effects:\n  - {step}\n")).unwrap();
        let before = page.runs.before_run(&document, None).unwrap();
        let error = before.error.unwrap();
        assert!(error.message.contains(reason), "{error:?}");
        assert_eq!(error.document_path, place);
        assert_eq!(error.span.unwrap().start.line, 1);
        for engine in &engines {
            let options = RunOptions {
                engine: Some(*engine),
                allow: before.asks.clone(),
                ..RunOptions::default()
            };
            let id = page.runs.start(&document, None, &[], &options).unwrap();
            page.view = None;
            page.runs.open(&id).unwrap();
            page.wait("failure", |page| page.status() == Some(RunStatus::Failed));
            let view = page.view.as_ref().unwrap();
            let error = view.run.error.clone().unwrap();
            assert!(error.contains(reason), "{engine:?}: {error}");
            page.wait("line", |page| {
                let line = page.line(&id);
                line.is_some_and(|line| line.error.as_ref() == Some(&error))
            });
            refused.push((id, error));
        }
    }
    // The next time that the Studio is there, too.
    let mut page = desk.open();
    page.runs.show_list(true);
    page.wait("lines", |page| page.list.lines.len() == refused.len());
    for (id, error) in refused {
        let line = page.line(&id).unwrap().clone();
        assert_eq!(line.status, RunStatus::Failed);
        assert_eq!(line.error.as_ref(), Some(&error));
        page.view = None;
        page.runs.open(&id).unwrap();
        page.wait("run", |page| page.view.is_some());
        let run = &page.view.as_ref().unwrap().run;
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(run.error.as_ref(), Some(&error));
        assert!(!run.name.is_empty() && run.name == line.name, "{run:?}");
        assert!(run.ended.is_some() && run.time.is_some(), "{run:?}");
    }
}

#[test]
fn a_run_that_failed_in_a_used_document_names_it_as_it_is_seen_from_the_project() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.document("flows.yml", QUICK);
    let project = document.parent().unwrap();
    std::fs::create_dir(project.join("flows")).unwrap();
    let document = project.join("flows/a.yml");
    let uses = "effects: [{type: use, name: gate, path: gate.yml}]";
    std::fs::write(&document, uses).unwrap();
    let broken = "effects: [{type: promt, name: say, template: Hi}]";
    std::fs::write(project.join("flows/gate.yml"), broken).unwrap();
    let mut page = desk.open();
    let before = page.runs.before_run(&document, Some(project)).unwrap();
    // It is in the document that this one uses.
    let error = before.error.unwrap();
    assert!(
        error.needs_disk && error.message.contains("promt"),
        "{error:?}"
    );
    let home = desk.places.home.to_str().unwrap();
    assert!(!error.message.contains(home), "{error:?}");
    let options = RunOptions {
        allow: before.asks,
        ..RunOptions::default()
    };
    let id = page.runs.start(&document, Some(project), &[], &options);
    let id = id.unwrap();
    page.runs.show_list(true);
    page.runs.open(&id).unwrap();
    page.wait("failure", |page| page.status() == Some(RunStatus::Failed));
    let error = page.view.as_ref().unwrap().run.error.as_ref().unwrap();
    let named = "Orchestration flows/gate.yml validation failed";
    assert!(error.replace('\\', "/").contains(named), "{error}");
    assert!(!error.contains(home), "{error}");
    page.wait("line", |page| {
        let line = page.line(&id);
        line.is_some_and(|line| line.failed_in.as_deref() == Some("gate") && line.error.is_none())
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
        serde_json::from_str(&self.saved_text(id)).unwrap()
    }

    /// The same as it is in the file, once that is there and whole: the engine tells the end of a run
    /// before it has written it.
    fn saved_text(&self, id: &str) -> String {
        let folder = self.places.studio_state.join("runs").join(id);
        let started = Instant::now();
        loop {
            let text = std::fs::read_to_string(folder.join("state.json")).unwrap_or_default();
            if serde_json::from_str::<Value>(&text).is_ok() {
                return text;
            }
            assert!(started.elapsed() < PATIENCE, "{id} never saved its state");
            std::thread::sleep(Duration::from_millis(20));
        }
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
    assert_eq!((reused.steps, reused.tokens.as_str()), (4, "440 t"));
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
        model: model.map(|model| NamedModel {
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

    // The run goes on with the reply of the second one, and only after the step that it is of.
    let reply = GoOnWith::Try(ids[1].clone());
    let patch = "prime.bug.fix.iter_1.patch";
    let refused = page.runs.before_go_on(&first, patch, &reply);
    assert_eq!(refused.unwrap_err(), "This try is of another step");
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
    let text = desk.saved_text(&first);
    std::fs::write(
        &file,
        text.replace("\"seconds\": \"0\"", "\"seconds\": \"90\""),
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
    // In a new run every tool from there on runs again, as `docs/studio.md` says, and none is named.
    let before = page
        .runs
        .before_go_on(&first, "prime.work", &GoOnWith::Nothing)
        .unwrap();
    assert_eq!((before.notes, before.cannot), (vec![], None));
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
        assert!(started.elapsed() < PATIENCE, "they are never gone");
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

/// A group that can only start as a whole, and what comes after it.
const ROOM: &str = "\
effects:
  - {type: prompt, name: plan, template: Plan it}
  - type: dynamic
    name: room
    resume: restart
    effects:
      - {type: prompt, name: open, template: Open it}
      - {type: prompt, name: work, template: '{{prime.open.value}}'}
      - {type: prompt, name: leave, template: Leave it}
  - {type: prompt, name: sum, template: '{{prime.room.work.value}}'}
";

const ROOM_REPLIES: &str = "\
prime.plan: [{text: a plan, tokens_sent: 100, tokens_received: 10}]
prime.room.open: [{text: it is open, tokens_sent: 200, tokens_received: 20}]
prime.room.work: [{text: it is done, tokens_sent: 300, tokens_received: 30}]
prime.room.leave: [{text: it is left, tokens_sent: 400, tokens_received: 40}]
prime.sum: [{text: all, tokens_sent: 500, tokens_received: 50}]
";

#[test]
fn a_step_in_a_group_that_starts_as_a_whole_says_what_runs_again_and_what_that_took() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("room.yml", &with_replies(ROOM), ROOM_REPLIES);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let work = "prime.room.work";
    // Going on, all of it runs, and in a try what comes before the step.
    let nothing = GoOnWith::Nothing;
    let asked = page.runs.before_go_on(&first, work, &nothing).unwrap();
    let again = &asked.notes[0];
    assert_eq!(again.kind, StartNoteKind::Again);
    let start = "room starts again from its first step, because ";
    assert!(again.text.starts_with(start), "{again:?}");
    let took = |text: &str| {
        text.split(". The last time that took ")
            .nth(1)
            .map(str::to_string)
    };
    let all = took(&again.text).unwrap();
    assert!(
        all.starts_with("3 steps · ") && all.ends_with(" · 990 t"),
        "{all}"
    );
    let asked = page
        .runs
        .before_try(&first, work, &TryWith::default())
        .unwrap();
    let until = took(&asked.notes[0].text).unwrap();
    assert!(
        until.starts_with("2 steps · ") && until.ends_with(" · 550 t"),
        "{until}"
    );
    let refused = page
        .runs
        .try_step(&first, work, &TryWith::default(), &RunOptions::default());
    assert_eq!(refused.unwrap_err(), asked.notes[0].text);
    let id = page.try_step(&first, work, &TryWith::default());
    let tried = page.end_of_try(&id);
    assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
    assert_eq!(tried.came.reply.unwrap().text, "it is done");
    // The group itself, which the engine has nothing to say of.
    let asked = page
        .runs
        .before_try(&first, "prime.room", &TryWith::default());
    let asked = asked.unwrap();
    assert!(
        asked.notes[0]
            .text
            .starts_with("room runs again as a whole"),
        "{asked:?}"
    );
    let id = page.try_step(&first, "prime.room", &TryWith::default());
    assert_eq!(page.end_of_try(&id).status, TryStatus::Done);
}

/// Without what an engine before 0.4.0 didn't note.
fn as_from_an_older_engine(state: &mut Value) {
    match state {
        Value::Object(items) => {
            items.remove("writes");
            items.values_mut().for_each(as_from_an_older_engine);
        }
        Value::Array(items) => items.iter_mut().for_each(as_from_an_older_engine),
        _ => {}
    }
}

#[test]
fn a_run_of_an_older_engine_says_where_it_can_start() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let twice = "
effects:
  - type: dynamic
    name: words
    effects:
      - type: loop
        max_iterations: 2
        while: {mode: cel, expr: 'true'}
        body:
          - {type: yield, name: word, template: '{{prime.ask.value}} and'}
          - {type: prompt, name: ask, template: '{{prime.word.value}}'}
";
    let replies = "prime.words.ask: [{text: hello}, {text: again}]\n";
    let document = desk.scripted("twice.yml", &with_replies(twice), replies);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let nothing = TryWith::default();
    let asked = page.runs.before_try(&first, "prime.words.ask", &nothing);
    assert_eq!(asked.unwrap().cannot, None);
    let folder = desk.places.studio_state.join("runs").join(&first);
    let mut state = desk.saved(&first);
    as_from_an_older_engine(&mut state);
    std::fs::write(folder.join("state.json"), state.to_string()).unwrap();
    let asked = page.runs.before_try(&first, "prime.words.ask", &nothing);
    let cannot = asked.unwrap().cannot.unwrap();
    let expected = "This run is from an older version of the engine, which didn't note what its \
                    steps wrote over. Run the document once more, or start before this group";
    assert_eq!(cannot.text, expected);
    assert_eq!(cannot.start_at.as_deref(), Some("prime.words"));
    let options = RunOptions::default();
    let refused = page
        .runs
        .try_step(&first, "prime.words.ask", &nothing, &options);
    assert_eq!(refused.unwrap_err(), expected);
    let other = page
        .runs
        .before_go_on(&first, "prime.words", &GoOnWith::Nothing);
    assert_eq!(other.unwrap().cannot, None);
}

#[test]
fn a_try_that_fails_says_why_and_a_decision_and_a_loop_can_be_tried() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    for (row, kind) in [("prime.bug", "if"), ("prime.bug.fix", "loop")] {
        let step = page.runs.try_step_of(&first, row).unwrap();
        assert_eq!((&*step.kind, step.prompt), (kind, None));
        let asked = page.runs.before_try(&first, row, &TryWith::default());
        let notes = asked.unwrap().notes;
        let whole = notes.iter().find(|note| note.kind == StartNoteKind::Again);
        let whole = &whole.unwrap().text;
        assert!(whole.contains("runs again as a whole"), "{whole}");
        let id = page.try_step(&first, row, &TryWith::default());
        let tried = page.end_of_try(&id);
        assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
    }
    let broken = "prime.bug.fix.iter_1.review: [{error: {kind: invalid_request, message: No \
                  model with this name}}]\n";
    std::fs::write(document.with_file_name("replies.yaml"), broken).unwrap();
    let id = page.try_step(&first, REVIEW, &with(None, Some("small")));
    let tried = page.end_of_try(&id);
    assert_eq!(tried.status, TryStatus::Failed);
    let error = tried.came.error.unwrap();
    assert!(error.contains("No model with this name"), "{error}");
    assert_eq!(tried.came.question.unwrap().answer, None);
    // There is no reply to go on with.
    let with = GoOnWith::Try(id);
    let refused = page.runs.before_go_on(&first, REVIEW, &with);
    assert_eq!(refused.unwrap_err(), "This try has no reply to go on with");
}

/// Runs the test *name* once more, in a process whose `ps` shows only what has the folder in its
/// command line that it makes its own folders in. True in that process, which has to do the test.
fn sees_only_its_own_runs(name: &str) -> bool {
    const IS_THE_ONE: &str = "STUDIO_TEST_SEES_ONLY_ITS_OWN";
    if std::env::var_os(IS_THE_ONE).is_some() {
        return true;
    }
    let ps = "#!/bin/sh
PATH=${PATH#*:}
case \"$*\" in
  *-axo*) ps \"$@\" | grep -F -e \"$TMPDIR\" ;;
  *) exec ps \"$@\" ;;
esac
";
    let folder = tempfile::tempdir().unwrap();
    let bin = folder.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    // Another process writes it: a fork of another test can't hold it open then.
    let written = std::process::Command::new("/bin/sh")
        .args(["-c", "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh"])
        .args([ps.as_ref(), bin.join("ps").as_os_str()])
        .status();
    assert!(written.unwrap().success());
    let path = std::env::var_os("PATH").unwrap();
    let path = std::iter::once(bin).chain(std::env::split_paths(&path));
    let done = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(IS_THE_ONE, "1")
        .env("TMPDIR", folder.path())
        .env("PATH", std::env::join_paths(path).unwrap())
        .output()
        .unwrap();
    let said = [done.stdout, done.stderr].map(|it| String::from_utf8_lossy(&it).into_owned());
    assert!(done.status.success(), "{}{}", said[0], said[1]);
    assert!(said[0].contains("1 passed"), "no test {name}: {}", said[0]);
    false
}

#[test]
fn a_step_of_a_run_that_still_goes_is_tried_and_a_try_is_in_no_list() {
    if electricity().is_none() {
        return;
    }
    // osi's own look at the processes is on this time. It would read every run that goes on this
    // computer, and the longer that takes, the sooner the ones of this test are over.
    if !sees_only_its_own_runs("a_step_of_a_run_that_still_goes_is_tried_and_a_try_is_in_no_list") {
        return;
    }
    let desk = Desk::new();
    let text = with_replies(
        "effects:\n  - {type: prompt, name: a, template: Say one}\n  - type: tool\n    name: b\n    \
         provider: shell\n    params: {command: sleep, args: ['600'], allowed_commands: [sleep]}\n",
    );
    let document = desk.scripted("goes.yml", &text, "prime.a: [{text: one}]\n");
    let mut page = desk.open_with(&[("OSI_PROCESS_SCAN", "1")]);
    let first = page.start(&document);
    page.runs.open(&first).unwrap();
    page.wait("reply", |page| {
        let steps = page.view.iter().flat_map(|view| &view.steps);
        let ended = steps.filter(|step| step.ended.is_some());
        ended.count() > 0
    });
    let two = with(Some("Say two"), None);
    // The engine writes its state a moment after it has told of the step.
    let started = Instant::now();
    let cannot = || {
        page.runs
            .before_try(&first, "prime.a", &two)
            .unwrap()
            .cannot
    };
    while let Some(cannot) = cannot() {
        assert!(started.elapsed() < PATIENCE, "{cannot:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let id = page.try_step(&first, "prime.a", &two);
    let tried = page.end_of_try(&id);
    assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
    let does = "b does this again: sleep 600".to_string();
    let notes = before_a_try(&page, &first, "prime.b");
    assert_eq!(notes, [(StartNoteKind::Does, does)]);
    let slow = page.try_step(&first, "prime.b", &TryWith::default());
    page.wait("a try that goes", |page| page.tries.contains_key(&slow));
    let running = || {
        let folder = desk.places.studio_state.join("runs").join(&first);
        folder
            .join("tries")
            .join(&slow)
            .join("state.live.json")
            .exists()
    };
    let started = Instant::now();
    while !running() {
        assert!(started.elapsed() < PATIENCE);
        std::thread::sleep(Duration::from_millis(20));
    }
    page.runs.show_list(true);
    page.wait("line", |page| page.line(&first).is_some());
    let listed: Vec<_> = page.list.lines.iter().map(|line| &line.id).collect();
    assert_eq!(listed, [&first]);
    assert_eq!(page.runs.going(), [&*first]);
    // Quitting asks about it. The one that is done isn't told.
    assert_eq!(page.runs.going_tries(), [&*slow]);
    page.runs.stop_try(&slow).unwrap();
    assert_eq!(page.end_of_try(&slow).status, TryStatus::Stopped);
    assert!(page.runs.going_tries().is_empty());
    page.runs.stop(&first).unwrap();
    page.wait("end", |page| page.status() == Some(RunStatus::Stopped));
}

#[test]
fn a_run_goes_on_with_a_value_that_is_not_a_text() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let sums = "
effects:
  - {type: tool, name: all, provider: cel, params: {expr: '{\"sum\": 1 + 1, \"of\": [1, 1]}'}}
  - {type: yield, name: said, template: 'It is {{prime.all.value.sum}}'}
";
    let document = desk.document("sums.yml", sums);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(desk.saved(&first)["prime"]["said"]["value"], "It is 2");
    let value = GoOnWith::Value("{\"sum\": 5, \"of\": []}\n".to_string());
    let second = page.go_on(&first, "prime.all", &value);
    page.run_to_its_end(&second);
    let after = desk.saved(&second);
    assert_eq!(after["prime"]["all"]["value"], json!({"sum": 5, "of": []}));
    assert_eq!(after["prime"]["said"]["value"], "It is 5");
}

#[test]
fn a_try_whose_step_fails_has_failed_also_where_the_run_goes_on() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let text = "effects:\n  - {type: prompt, name: a, template: Say one, on_error: continue}\n";
    let document = desk.scripted("may.yml", &with_replies(text), "prime.a: [{text: one}]\n");
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let broken = "prime.a: [{error: {kind: invalid_request, message: No such model}}]\n";
    std::fs::write(document.with_file_name("replies.yaml"), broken).unwrap();
    let id = page.try_step(&first, "prime.a", &TryWith::default());
    let tried = page.end_of_try(&id);
    assert_eq!(tried.status, TryStatus::Failed, "{tried:?}");
    assert!(tried.came.error.unwrap().contains("No such model"));
}

/// `cof` is only there where `STUDIO_TEST_COF` names it.
#[test]
fn a_run_goes_on_and_a_step_is_tried_with_cof() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let Some(mut page) = desk.open_with_cof() else {
        return;
    };
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let options = |allow: Vec<String>| RunOptions {
        engine: Some(EngineName::Cof),
        allow,
        ..RunOptions::default()
    };
    let new = with(Some("Another\n{{prime.patch.value}}"), Some("small"));
    let asked = page.runs.before_try(&first, REVIEW, &new).unwrap().asks;
    let id = page
        .runs
        .try_step(&first, REVIEW, &new, &options(asked))
        .unwrap();
    let tried = page.end_of_try(&id);
    assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
    assert_eq!(tried.came.model.as_deref(), Some("small"));
    let reply = GoOnWith::Value("Approved".to_string());
    let asked = page.runs.before_go_on(&first, REVIEW, &reply).unwrap().asks;
    let second = page
        .runs
        .go_on(&first, REVIEW, &reply, &options(asked))
        .unwrap();
    page.run_to_its_end(&second);
    let run = &page.view.as_ref().unwrap().run;
    assert_eq!((&*run.engine, run.status), ("cof", RunStatus::Ended));
    let from = run.from.as_ref().unwrap();
    assert!(from.is_edited);
    assert!(from.reused.line.starts_with("4 steps · "), "{from:?}");
    let fix = &desk.saved(&second)["prime"]["bug"]["fix"];
    assert_eq!(
        (&fix["iter_1"]["review"]["value"], &fix["iter_2"]),
        (&json!("Approved"), &Value::Null)
    );
}

#[cfg(unix)]
#[test]
fn an_engine_that_cannot_start_from_a_step_is_named_with_its_version() {
    use std::os::unix::fs::PermissionsExt;
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let old = desk.places.home.join("electricity");
    std::fs::write(&old, "#!/bin/sh\necho 'electricity 0.3.0 (preview)'\n").unwrap();
    std::fs::set_permissions(&old, PermissionsExt::from_mode(0o755)).unwrap();
    let settings = SettingsFile::in_home(&desk.places.home);
    settings.save_electricity(&old).unwrap();
    let asked = page.runs.before_try(&first, REVIEW, &TryWith::default());
    let options = RunOptions {
        allow: asked.unwrap().asks,
        ..RunOptions::default()
    };
    let refused = page
        .runs
        .try_step(&first, REVIEW, &TryWith::default(), &options);
    let expected = "electricity 0.3.0 can't start from a step of an earlier run: that needs 0.4.0";
    assert_eq!(refused.unwrap_err(), expected);
}

#[test]
fn a_run_is_kept_as_long_as_a_try_of_it_goes() {
    if electricity().is_none() {
        return;
    }
    let text = "
effects:
  - type: tool
    name: work
    provider: shell
    params: {command: sleep, args: ['{{input.seconds}}'], allowed_commands: [sleep]}
interface: {inputs: {seconds: {type: string, default: '0'}}}
";
    let desk = Desk::new();
    let (slow, quick) = (
        desk.document("slow.yml", text),
        desk.document("quick.yml", QUICK),
    );
    let mut page = desk.open();
    let settings = Settings {
        keep_runs: 1,
        ..Settings::default()
    };
    let file = SettingsFile::in_home(&desk.places.home);
    file.save_settings(settings).unwrap();
    let first = page.start(&slow);
    page.run_to_its_end(&first);
    let state = desk
        .places
        .studio_state
        .join("runs")
        .join(&first)
        .join("state.json");
    let longer = desk.saved_text(&first);
    let longer = longer.replace("\"seconds\": \"0\"", "\"seconds\": \"20\"");
    std::fs::write(&state, longer).unwrap();
    let id = page.try_step(&first, "prime.work", &TryWith::default());
    let one_more = |page: &mut Page| {
        // The names of the folders go by the second.
        std::thread::sleep(Duration::from_millis(1100));
        let run = page.start(&quick);
        page.run_to_its_end(&run);
    };
    one_more(&mut page);
    one_more(&mut page);
    assert!(desk.kept().contains(&first), "{:?}", desk.kept());
    page.runs.stop_try(&id).unwrap();
    assert_eq!(page.end_of_try(&id).status, TryStatus::Stopped);
    one_more(&mut page);
    let started = Instant::now();
    while desk.kept().contains(&first) {
        assert!(started.elapsed() < PATIENCE, "{:?}", desk.kept());
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn what_was_tried_is_kept_in_the_text_that_is_open() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let folder = document.parent().unwrap().to_path_buf();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let old = "Ask for one change, or approve it.";
    let new = "Ask for one change: # or\n  approve it.";
    let prompt = format!("{new}\n{{{{prime.patch.value}}}}\n");
    let prompt = with(Some(&prompt), None);
    let keep =
        |with: &TryWith, open: &[OpenText]| page.runs.keep(&first, REVIEW, with, &folder, open);
    let written = |text: &str| text.replace(old, &new.replace('\n', "\n              "));
    let file = |text: String| KeptFile {
        path: "fix.yml".to_string(),
        text,
    };
    let there = with_replies(FIX);
    let kept = keep(&prompt, &[]).unwrap();
    assert_eq!(
        (kept.files, kept.notes),
        (vec![file(written(&there))], vec![])
    );
    // The editor has a newer text, in which the step is at another place.
    let newer = there.replace(
        "effects:\n  -",
        "effects:\n  # First.\n  - {type: yield, name: z, template: z}\n  -",
    );
    let open = |text: &str| {
        [OpenText {
            path: "fix.yml".to_string(),
            text: text.to_string(),
        }]
    };
    let kept = keep(&prompt, &open(&newer)).unwrap();
    assert_eq!(
        (kept.files, kept.notes),
        (vec![file(written(&newer))], vec![])
    );
    // Its prompt isn't the one that ran: the person decides.
    let other = there.replace(old, "Look at it.");
    let kept = keep(&prompt, &open(&other)).unwrap();
    assert_eq!(kept.files, [file(written(&there))]);
    let expected = "The prompt of bug › fix › pass 2 › review in fix.yml has changed since this \
                    run. Yours takes its place";
    assert_eq!(kept.notes, [expected]);
    // It says the new one already.
    let kept = keep(&prompt, &open(&written(&there))).unwrap();
    assert_eq!((kept.files.len(), kept.notes.len()), (0, 0));
    let gone = there.replace("name: review", "name: look");
    let gone = keep(&prompt, &open(&gone)).unwrap_err();
    assert_eq!(
        gone,
        "fix.yml doesn't have the step bug › fix › pass 2 › review any more"
    );
    // The model, too, and only that.
    let kept = keep(&with(None, Some("small")), &[]).unwrap();
    let model = "name: review\n            provider: scripted\n            model: small\n";
    assert_eq!(kept.files, [file(there.replace("name: review\n", model))]);
    let elsewhere = tempfile::tempdir().unwrap();
    let refused = page
        .runs
        .keep(&first, REVIEW, &prompt, elsewhere.path(), &[]);
    let expected = "fix.yml isn't in the open folder. Open the folder it is in";
    assert_eq!(refused.unwrap_err(), expected);
    assert_eq!(std::fs::read_to_string(&document).unwrap(), there);
}

#[test]
fn a_prompt_from_a_file_is_kept_there_and_one_of_a_used_document_is_not() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let text = with_replies(
        "effects:\n  - {type: prompt, name: a, template: {file: prompts/ask.md}}\n  - {type: use, \
         name: child, path: child.yml}\n",
    );
    let replies = "prime.a: [{text: one}]\nprime.child.b: [{text: two}]\n";
    let document = desk.scripted("ask.yml", &text, replies);
    let folder = document.parent().unwrap().to_path_buf();
    std::fs::create_dir(folder.join("prompts")).unwrap();
    std::fs::write(folder.join("prompts/ask.md"), "Say one.\r\n").unwrap();
    let child = "effects:\n  - {type: prompt, name: b, template: Say two}\n";
    std::fs::write(folder.join("child.yml"), child).unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    let new = with(Some("Say three.\r\n"), Some("small"));
    let kept = page
        .runs
        .keep(&first, "prime.a", &new, &folder, &[])
        .unwrap();
    let model = text.replace("name: a, ", "name: a, provider: scripted, model: small, ");
    let file = |path: &str, text: &str| KeptFile {
        path: path.to_string(),
        text: text.to_string(),
    };
    assert_eq!(
        kept.files,
        [
            file("ask.yml", &model),
            file("prompts/ask.md", "Say three.\n")
        ]
    );
    let mut rows = page
        .view
        .as_ref()
        .unwrap()
        .steps
        .iter()
        .map(|step| &*step.id);
    let inside = rows
        .rfind(|row| row.starts_with("prime.child."))
        .unwrap()
        .to_string();
    let refused = page
        .runs
        .keep(&first, &inside, &new, &folder, &[])
        .unwrap_err();
    let expected = "This step is in child.yml, which the document uses. Change it there";
    assert_eq!(refused, expected);
    let step = page.runs.try_step_of(&first, &inside).unwrap();
    assert_eq!(step.no_prompt.as_deref(), Some(expected));
}

#[test]
fn a_changed_text_of_a_library_document_is_the_persons_own_and_is_never_kept_there() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let folder = desk.has_libraries();
    std::fs::write(folder.join("replies.yaml"), "prime.a: [{text: one}]\n").unwrap();
    let text = "effects:\n  - {type: prompt, name: a, template: Say one}\n  - {type: tool, name: \
                ls, provider: shell, params: {command: ls}}\n";
    let library = desk
        .places
        .home
        .join(".cache/circuitry/library/hub/abc/said.yml");
    std::fs::write(&library, with_replies(text)).unwrap();
    let mut page = desk.open();
    let first = page.start(&library);
    page.run_to_its_end(&first);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    // The yes to the library's document is for its bytes. This text isn't in any library.
    let new = with(Some("Say two"), None);
    let asked = page.runs.before_try(&first, "prime.a", &new).unwrap();
    assert_eq!(asked.asks, ["shell:shell"]);
    assert!(asked.run.library.is_empty() && asked.run.allowed.is_empty());
    let refused = page
        .runs
        .try_step(&first, "prime.a", &new, &RunOptions::default());
    assert_eq!(
        refused.unwrap_err(),
        "Nobody has allowed it yet to use shell"
    );
    let refused = page
        .runs
        .keep(&first, "prime.a", &new, &folder, &[])
        .unwrap_err();
    assert!(
        refused.contains("is from a library") && refused.contains("cof eject"),
        "{refused}"
    );
    // Not even where that folder is open.
    let hub = library.parent().unwrap();
    assert!(page.runs.keep(&first, "prime.a", &new, hub, &[]).is_err());
}

/// Waits until the engine has written that *step* has begun, a moment after it has told of it.
fn wait_until_begun(live_state: &Path, step: &str) {
    let started = Instant::now();
    let has_begun = || {
        let state = std::fs::read(live_state).unwrap_or_default();
        let state: Value = serde_json::from_slice(&state).unwrap_or_default();
        let begun = state.pointer(&format!("{step}/meta/created_at"));
        begun.is_some_and(Value::is_string)
    };
    while !has_begun() {
        assert!(started.elapsed() < PATIENCE, "{step} never begins");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The notes before a try of *step* with everything as it ran.
fn before_a_try(page: &Page, run: &str, step: &str) -> Vec<(StartNoteKind, String)> {
    let asked = page.runs.before_try(run, step, &TryWith::default());
    let asked = asked.unwrap();
    assert_eq!(asked.cannot, None);
    let notes = asked.notes.into_iter();
    notes.map(|note| (note.kind, note.text)).collect()
}

const ASK: &str = "\
effects:
  - {type: prompt, name: a, template: {file: ask.md}}
  - {type: tool, name: count, provider: cel, params: {expr: '1 + 1'}}
  - {type: prompt, name: b, template: {file: more.md}}
";

#[test]
fn a_changed_file_with_a_prompt_is_said_before_a_new_run_and_before_a_try() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let replies = "prime.a: [{text: one}]\nprime.b: [{text: two}]\n";
    let document = desk.scripted("ask.yml", &with_replies(ASK), replies);
    let file = document.with_file_name("ask.md");
    std::fs::write(&file, "Say one.\n").unwrap();
    std::fs::write(document.with_file_name("more.md"), "Say two.\n").unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let nothing = GoOnWith::Nothing;
    let before = page.runs.before_go_on(&first, "prime.b", &nothing).unwrap();
    assert_eq!(before.notes, []);
    assert_eq!(before_a_try(&page, &first, "prime.b"), []);

    std::fs::write(&file, "Say one, please.\n").unwrap();
    let changed = |new: &str| {
        let text = format!(
            "A file with a prompt of ask.yml has changed since this run. The {new} takes what is \
             there now"
        );
        (StartNoteKind::Changed, text)
    };
    let before = page.runs.before_go_on(&first, "prime.b", &nothing).unwrap();
    let notes = before.notes.iter().map(|it| (it.kind, it.text.clone()));
    assert_eq!(notes.collect::<Vec<_>>(), [changed("new run")]);
    let none = RunOptions::default();
    let refused = page.runs.go_on(&first, "prime.b", &nothing, &none);
    assert_eq!(refused.unwrap_err(), changed("new run").1);
    // A yes is to this change, and not to the next one.
    std::fs::write(&file, "Say one, now.\n").unwrap();
    let old = RunOptions {
        allow: before.asks,
        ..RunOptions::default()
    };
    assert!(page.runs.go_on(&first, "prime.b", &nothing, &old).is_err());
    let second = page.go_on(&first, "prime.b", &nothing);
    page.run_to_its_end(&second);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    if let Some(mut page) = desk.open_with_cof() {
        let asked = page.runs.before_go_on(&first, "prime.b", &nothing);
        let options = RunOptions {
            engine: Some(EngineName::Cof),
            allow: asked.unwrap().asks,
            ..RunOptions::default()
        };
        let third = page.runs.go_on(&first, "prime.b", &nothing, &options);
        page.run_to_its_end(&third.unwrap());
        assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    }

    // A step that nothing is different in, and one with another model.
    let count = before_a_try(&page, &first, "prime.count");
    assert_eq!(count[0], changed("try"));
    let model = with(None, Some("small"));
    let refused = page.runs.try_step(&first, "prime.a", &model, &none);
    assert_eq!(refused.unwrap_err(), changed("try").1);
    for (step, with) in [("prime.count", TryWith::default()), ("prime.a", model)] {
        let id = page.try_step(&first, step, &with);
        let tried = page.end_of_try(&id);
        assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
    }
    // Both the text and a file.
    std::fs::write(&document, with_replies(ASK) + "# later\n").unwrap();
    let both = page.runs.before_go_on(&first, "prime.b", &nothing).unwrap();
    let both: Vec<_> = both.notes.into_iter().map(|it| it.text).collect();
    assert!(both[0].starts_with("ask.yml has changed since"), "{both:?}");
    assert_eq!(both[1..], [changed("new run").1]);
}

#[test]
fn a_try_that_reads_no_file_any_more_is_not_asked_about_one() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let text = "effects:\n  - {type: prompt, name: a, template: {file: ask.md}}\n";
    let document = desk.scripted("ask.yml", &with_replies(text), "prime.a: [{text: one}]\n");
    let file = document.with_file_name("ask.md");
    std::fs::write(&file, "Say one.\n").unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    std::fs::write(&file, "Say one, please.\n").unwrap();
    assert_eq!(before_a_try(&page, &first, "prime.a").len(), 1);
    let own = with(Some("Say two."), None);
    let asked = page.runs.before_try(&first, "prime.a", &own).unwrap();
    assert_eq!(asked.notes, []);
    let id = page.try_step(&first, "prime.a", &own);
    let tried = page.end_of_try(&id);
    assert_eq!(tried.status, TryStatus::Done, "{tried:?}");
}

#[test]
fn a_tool_that_did_not_finish_says_what_it_does_before_it_is_tried() {
    if electricity().is_none() {
        return;
    }
    let text = "
effects:
  - type: dynamic
    name: room
    effects:
      - type: tool
        name: work
        provider: shell
        params: {command: sh, args: [-c, sleep 20, 'notes-{{_timestamp}}'], allowed_commands: [sh]}
finally:
  - type: tool
    name: tidy
    provider: shell
    params: {command: sleep, args: ['20'], allowed_commands: [sleep]}
";
    let desk = Desk::new();
    let document = desk.document("slow.yml", text);
    let mut page = desk.open();
    let first = page.start(&document);
    page.runs.open(&first).unwrap();
    let folder = desk.places.studio_state.join("runs").join(&first);
    let live = folder.join("state.live.json");
    wait_until_begun(&live, "/prime/room/work");
    page.runs.stop(&first).unwrap();
    wait_until_begun(&live, "/prime/tidy");
    page.runs.stop(&first).unwrap();
    page.run_to_its_end(&first);
    // Told twice, the engine ends without its last state.
    let state: Value = serde_json::from_slice(&std::fs::read(&live).unwrap()).unwrap();
    for step in ["/prime/room/work", "/prime/tidy"] {
        let meta = &state.pointer(step).unwrap()["meta"];
        assert!(meta["created_at"].is_string() && meta["completed_at"].is_null());
    }
    let name = format!("notes-{}", state["_timestamp"].as_str().unwrap());
    let does = (
        StartNoteKind::Does,
        format!("room › work does this again: sh -c 'sleep 20' {name}"),
    );
    let over = format!(
        "work runs again and uses the same name as the earlier run: {name}. What is there can be \
         written over"
    );
    let over = (StartNoteKind::WritesOver, over);
    let tidy = "tidy has begun since, at the end of the earlier run, and it runs at the end of a \
                try too: sleep 20";
    let notes = before_a_try(&page, &first, "prime.room.work");
    let tidy = (StartNoteKind::Cleaned, tidy.to_string());
    assert_eq!(notes, [tidy.clone(), does.clone(), over.clone()]);
    let refused = page.runs.try_step(
        &first,
        "prime.room.work",
        &TryWith::default(),
        &RunOptions::default(),
    );
    assert_eq!(refused.unwrap_err(), notes[0].1);
    // Its group, of which no step ended, has no cost to tell.
    let whole = "room runs again as a whole".to_string();
    let tools = "room can run these tools: work · shell".to_string();
    let expected = [
        tidy,
        (StartNoteKind::Again, whole),
        (StartNoteKind::Does, tools),
        does,
        over,
    ];
    assert_eq!(before_a_try(&page, &first, "prime.room"), expected);
}

#[test]
fn a_group_says_which_tools_it_can_run_also_in_a_branch_that_never_ran() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let shell = |name: &str| {
        format!(
            "{{type: tool, name: {name}, provider: shell, params: {{command: rm, args: [x.txt], \
             allowed_commands: [rm]}}}}"
        )
    };
    let text = format!(
        "effects:
  - type: if
    name: fine
    if: {{mode: cel, expr: 'false'}}
    then:
      - {}
      - {{type: use, name: more, path: child.yml}}
      - {{type: use, name: next, path: '{{{{input.which}}}}'}}
  - {{type: use, name: child, path: child.yml, outputs: {{said: '{{{{prime.said.value}}}}'}}}}
  - {{type: use, name: kept, path: child.yml}}
  - type: dynamic
    name: room
    resume: restart
    effects:
      - type: if
        name: old
        if: {{mode: cel, expr: 'false'}}
        then: [{}]
      - {{type: yield, name: open, template: open}}
      - type: if
        name: late
        if: {{mode: cel, expr: 'false'}}
        then: [{}]
",
        shell("wipe"),
        shell("clear"),
        shell("shut"),
    );
    let child = format!(
        "effects:
  - {{type: yield, name: said, template: hello}}
  - type: if
    name: asks
    if: {{mode: cel, expr: 'false'}}
    then: [{}]
",
        shell("drop")
    );
    let document = desk.document("groups.yml", &text);
    std::fs::write(document.with_file_name("child.yml"), child).unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    let again = |name: &str| {
        let text = format!("{name} runs again as a whole");
        (StartNoteKind::Again, text)
    };
    let does = |text: &str| (StartNoteKind::Does, text.to_string());
    let notes = before_a_try(&page, &first, "prime.fine");
    let expected = [
        again("fine"),
        does("fine can run these tools: wipe · shell, drop · shell in child.yml"),
        does("fine can run {{input.which}}, and nobody knows yet what that does"),
    ];
    assert_eq!(notes, expected);
    let refused = page.runs.try_step(
        &first,
        "prime.fine",
        &TryWith::default(),
        &RunOptions::default(),
    );
    assert_eq!(refused.unwrap_err(), expected[0].1);
    let id = page.try_step(&first, "prime.fine", &TryWith::default());
    assert_eq!(page.end_of_try(&id).status, TryStatus::Done);

    let notes = before_a_try(&page, &first, "prime.child");
    assert_eq!(notes[0].0, StartNoteKind::Again);
    let tools = does("child can run these tools: drop · shell in child.yml");
    assert_eq!(notes[1..], [tools]);

    // One in a used document, which has a text of its own.
    let notes = before_a_try(&page, &first, "prime.kept.asks");
    let tools = "kept › asks is in kept, which can run these tools: drop · shell in child.yml";
    assert_eq!(notes, [again("kept › asks"), does(tools)]);
    assert_eq!(before_a_try(&page, &first, "prime.kept.said"), []);

    // Up to the step, and not what comes after it.
    let notes = before_a_try(&page, &first, "prime.room.open");
    assert!(
        notes[0].1.starts_with("room starts again from"),
        "{notes:?}"
    );
    assert_eq!(
        notes[1..],
        [does("room can run these tools: clear · shell")]
    );
}

#[test]
fn a_closed_try_stays_closed_when_the_studio_ends_before_its_engine() {
    if electricity().is_none() {
        return;
    }
    // Asked to stop once, it still tidies up.
    let text = "
effects:
  - {type: yield, name: said, template: hello}
finally:
  - type: tool
    name: tidy
    provider: shell
    params: {command: sleep, args: ['{{input.seconds}}'], allowed_commands: [sleep]}
interface: {inputs: {seconds: {type: string, default: '0'}}}
";
    let desk = Desk::new();
    let document = desk.document("slow.yml", text);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let folder = desk.places.studio_state.join("runs").join(&first);
    let state = desk.saved_text(&first);
    let longer = state.replace("\"seconds\": \"0\"", "\"seconds\": \"90\"");
    assert_ne!(longer, state);
    std::fs::write(folder.join("state.json"), longer).unwrap();
    let id = page.try_step(&first, "prime.said", &TryWith::default());
    let live = folder.join("tries").join(&id).join("state.live.json");
    wait_until_begun(&live, "/prime/tidy");
    page.runs.close_try(&id).unwrap();
    drop(page);
    let page = desk.open();
    assert!(live.exists(), "its engine still goes");
    assert_eq!(page.runs.tries(&first), []);
    // The next Studio can end it, and then nothing of it is left.
    let _ = page.runs.stop_try(&id);
    let started = Instant::now();
    while live.exists() {
        assert!(started.elapsed() < PATIENCE);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_prompt_file_that_is_not_what_ran_is_replaced_only_after_a_note() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let text = "effects:\n  - {type: prompt, name: a, template: {file: ask.md}}\n";
    let document = desk.scripted("ask.yml", &with_replies(text), "prime.a: [{text: one}]\n");
    let folder = document.parent().unwrap();
    let file = folder.join("ask.md");
    std::fs::write(&file, "Say one.\n").unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let new = with(Some("Say two.\n"), None);
    let keep = |open: &str| {
        let open = [OpenText {
            path: "ask.md".to_string(),
            text: open.to_string(),
        }];
        let kept = page.runs.keep(&first, "prime.a", &new, folder, &open);
        let kept = kept.unwrap();
        (kept.files.len(), kept.notes)
    };
    assert_eq!(keep("Say one.\n"), (1, vec![]));
    let unsaved = "ask.md has changes that aren't saved. Yours takes the place of all of it";
    assert_eq!(keep("Say one, and why.\n"), (1, vec![unsaved.to_string()]));
    std::fs::write(&file, "Say one, and why.\n").unwrap();
    let changed = "ask.md can have changed since this run: a file with a prompt of ask.yml has. \
                   Yours takes the place of all of it";
    assert_eq!(keep("Say one, and why.\n"), (1, vec![changed.to_string()]));
    // It says the new one already.
    assert_eq!(keep("Say two.\n"), (0, vec![]));
}

/// The notes before a run goes on at *step* anew. Without a yes to them it is refused.
fn before_going_on(page: &Page, run: &str, step: &str) -> Vec<(StartNoteKind, String)> {
    let nothing = GoOnWith::Nothing;
    let asked = page.runs.before_go_on(run, step, &nothing).unwrap();
    assert_eq!(asked.cannot, None);
    let refused = page.runs.go_on(run, step, &nothing, &RunOptions::default());
    assert_eq!(refused.unwrap_err(), asked.notes[0].text);
    let notes = asked.notes.into_iter();
    notes.map(|note| (note.kind, note.text)).collect()
}

/// A tool that runs *command* with *args*.
fn shell(name: &str, command: &str, args: &str) -> String {
    format!(
        "{{type: tool, name: {name}, provider: shell, params: {{command: {command}, args: [{args}], \
         allowed_commands: [{command}]}}}}"
    )
}

fn cleaned(text: &str) -> (StartNoteKind, String) {
    (StartNoteKind::Cleaned, text.to_string())
}

#[test]
fn a_run_that_goes_on_from_a_pass_says_what_was_cleaned_up_since() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.scripted("fix.yml", &with_replies(FIX), FIX_REPLIES);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let notes = before_going_on(&page, &first, "prime.bug.fix.iter_1");
    let clean_up = "clean_up has run since, at the end of the earlier run: rm -rf scratch";
    assert_eq!(notes[0], cleaned(clean_up));
    assert_eq!(notes[1].0, StartNoteKind::WritesOver);
    assert_eq!(notes, before_going_on(&page, &first, REVIEW));
}

#[test]
fn a_step_of_the_same_name_in_both_branches_of_a_finally_is_said_once() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let either = format!(
        "{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{}], else: [{}]}}",
        shell("clean_up", "echo", "then"),
        shell("clean_up", "echo", "else"),
    );
    let text = format!(
        "effects:\n  - {{type: use, name: kept, path: child.yml}}\nfinally:\n  - {either}\n"
    );
    let child = format!(
        "effects:\n  - {{type: yield, name: said, template: hello}}\nfinally:\n  - {either}\n"
    );
    let document = desk.document("twice.yml", &text);
    std::fs::write(document.with_file_name("child.yml"), child).unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let said = [
        cleaned("kept › clean_up has run since, at the end of kept: echo then"),
        cleaned("clean_up has run since, at the end of the earlier run: echo then"),
    ];
    assert_eq!(before_going_on(&page, &first, "prime.kept.said"), said);
}

#[test]
fn a_step_in_a_used_document_says_what_is_cleaned_up_around_it_and_in_that_document() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let text = format!(
        "effects:
  - {{type: tool, name: list, provider: cel, params: {{expr: \"['a', 'b']\"}}}}
  - type: loop
    name: twice
    each: {{in: prime.list.value, as: it}}
    body:
      - type: dynamic
        name: room
        effects: [{{type: use, name: kept, path: child.yml}}]
        finally: [{}]
  - type: dynamic
    name: other
    effects: [{{type: yield, name: a, template: a}}]
    finally: [{}]
finally: [{}, {{type: use, name: sweep, path: sweep.yml}}]
",
        shell("close", "rm", "-rf, room"),
        shell("not_around", "rm", "-rf, other"),
        shell("clean_up", "rm", "-rf, scratch"),
    );
    let child = format!(
        "effects:
  - {{type: yield, name: said, template: hello}}
  - type: if
    if: {{mode: cel, expr: 'true'}}
    then:
      - type: dynamic
        name: deep
        effects: [{{type: use, name: more, path: grandchild.yml}}]
        finally: [{}]
finally:
  - {}
  - type: if
    name: late
    if: {{mode: cel, expr: 'false'}}
    then: [{}, {{type: use, name: big, path: sweep.yml}}]
",
        shell("shut", "rm", "-rf, deep"),
        shell("tidy", "touch", "tidy.txt"),
        shell("wipe", "rm", "-rf, late"),
    );
    let grandchild = format!(
        "effects: [{{type: yield, name: word, template: hello}}]\nfinally: [{}]\n",
        shell("last", "rm", "-rf, last"),
    );
    let sweep = format!("effects: [{}]\n", shell("broom", "rm", "-rf, dust"));
    let document = desk.document("outer.yml", &text);
    let folder = document.parent().unwrap();
    for (name, text) in [
        ("child.yml", child),
        ("grandchild.yml", grandchild),
        ("sweep.yml", sweep),
    ] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);

    let too = "and it runs at the end of a try too";
    let kept = "twice › pass 1 › room › kept";
    let of_kept = [
        cleaned(&format!(
            "{kept} › tidy has run since, at the end of {kept}, {too}: touch tidy.txt"
        )),
        cleaned(&format!(
            "{kept} › late has run since, at the end of {kept}, {too}"
        )),
        (
            StartNoteKind::Does,
            format!(
                "{kept} › late › wipe runs at the end of a try, as at the end of any run: shell"
            ),
        ),
        (
            StartNoteKind::Does,
            format!(
                "{kept} › late › big runs at the end of a try, as at the end of any run, and nobody \
                 knows yet what that does"
            ),
        ),
    ];
    let end = "at the end of the earlier run";
    let of_outer = [
        cleaned(&format!("close has run since, {end}, {too}: rm -rf room")),
        cleaned(&format!(
            "clean_up has run since, {end}, {too}: rm -rf scratch"
        )),
        cleaned(&format!("sweep has run since, {end}, {too}: rm -rf dust")),
    ];
    let said = "prime.twice.iter_0.room.kept.said";
    let notes = before_a_try(&page, &first, said);
    assert_eq!(notes, [&of_kept[..], &of_outer].concat());
    // One that is deeper, in a document that the used one uses. What ends first comes first.
    let word = "prime.twice.iter_0.room.kept.deep.more.word";
    let deep = format!("{kept} › deep");
    let of_deep = [
        cleaned(&format!(
            "{deep} › more › last has run since, at the end of {deep} › more, {too}: rm -rf last"
        )),
        cleaned(&format!(
            "{deep} › shut has run since, at the end of {deep}, {too}: rm -rf deep"
        )),
    ];
    let notes = before_a_try(&page, &first, word);
    assert_eq!(notes, [&of_deep[..], &of_kept, &of_outer].concat());
    // A new run is told what is gone, and not what it does at its end.
    let notes = before_going_on(&page, &first, said);
    let gone = [&of_kept[..2], &of_outer].concat().into_iter();
    let gone = gone.map(|(kind, text)| (kind, text.replace(&format!(", {too}"), "")));
    assert_eq!(notes, Vec::from_iter(gone));

    // That is what a try does.
    let tidied = folder.join("tidy.txt");
    std::fs::remove_file(&tidied).unwrap();
    let refused = page
        .runs
        .try_step(&first, said, &TryWith::default(), &RunOptions::default());
    assert_eq!(refused.unwrap_err(), of_kept[0].1);
    assert!(!tidied.exists());
    let id = page.try_step(&first, said, &TryWith::default());
    assert_eq!(page.end_of_try(&id).status, TryStatus::Done);
    assert!(tidied.exists());
}

#[test]
fn a_step_that_a_model_wrote_says_what_is_cleaned_up_around_it_and_in_its_plan() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let text = format!(
        "effects:
  - type: reflector
    name: plan
    plan_from_step: propose
    allow_tools: [shell]
    effects: [{{type: prompt, name: propose, template: Plan it}}]
finally: [{}]
",
        shell("clean_up", "rm", "-rf, scratch"),
    );
    let replies = "\
prime.plan.inner.propose:
  - text: |
      effects: [{type: yield, name: look, template: seen}]
      finally: [{type: tool, name: tidy, provider: shell, params: {command: echo, args: [tidy]}}]
";
    let document = desk.scripted("plan.yml", &with_replies(&text), replies);
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    let clean_up = "clean_up has run since, at the end of the earlier run, and it runs at the end \
                    of a try too: rm -rf scratch";
    let tidy = "plan › pass 1 › tidy has run since, at the end of plan › pass 1, and it runs at \
                the end of a try too: echo tidy";
    let notes = before_a_try(&page, &first, "prime.plan.generated.iter_0.look");
    assert_eq!(notes, [cleaned(tidy), cleaned(clean_up)]);
    let notes = before_a_try(&page, &first, "prime.plan.inner.propose");
    assert_eq!(notes, [cleaned(clean_up)]);
}

#[test]
fn a_loop_without_a_name_that_starts_again_says_its_tools_and_what_it_took() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let steps = format!(
        "- {{type: prompt, name: plan, template: Plan it}}
- {{type: tool, name: list, provider: cel, params: {{expr: \"['a', 'b']\"}}}}
- {}
- type: loop
  flow: tree
  each: {{in: prime.list.value, as: it}}
  body:
    - {}
    - {{type: prompt, name: work, template: Work}}
    - {}
- {}
",
        shell("before", "echo", "before"),
        shell("open", "touch", "'open-{{_timestamp}}'"),
        shell("leave", "echo", "leave"),
        shell("after", "echo", "after"),
    );
    let in_a_room = format!(
        "effects:\n- type: dynamic\n  name: room\n  effects:\n  {}\n",
        steps
            .trim_end()
            .replace('\n', "\n  ")
            .replace("prime.list", "prime.room.list")
    );
    for (name, text, path, of) in [
        ("bare.yml", format!("effects:\n{steps}"), "prime", "prime"),
        ("room.yml", in_a_room, "prime.room", "room"),
    ] {
        let replies = format!(
            "{path}.plan: [{{text: a plan, tokens_sent: 1000, tokens_received: 1}}]\n\
             {path}.work: [{{text: one, tokens_sent: 200, tokens_received: 20}}, \
             {{text: one, tokens_sent: 200, tokens_received: 20}}]\n"
        );
        let document = desk.scripted(name, &with_replies(&text), &replies);
        let mut page = desk.open();
        let first = page.start(&document);
        page.run_to_its_end(&first);
        assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
        let words = |step: &str| match of {
            "prime" => step.to_string(),
            of => format!("{of} › {step}"),
        };
        let notes = before_a_try(&page, &first, &format!("{path}.work"));
        let again = &notes[0].1;
        let start = format!("the loop without a name in {of} starts again from its first step, ");
        assert!(again.starts_with(&start), "{notes:?}");
        // Without the plan, which is reused.
        assert!(again.contains(". The last time that took "), "{again}");
        assert!(again.ends_with(" · 220 t"), "{again}");
        // A new run that goes on there: `after` isn't in the loop. The state has only the last pass.
        let going_on = before_going_on(&page, &first, &format!("{path}.work"));
        let again = &going_on[0].1;
        assert!(again.starts_with(&start), "{going_on:?}");
        assert!(
            again.contains("The last time that took 3 steps · "),
            "{again}"
        );
        assert!(again.ends_with(" · 220 t"), "{again}");
        let stamp = desk.saved(&first)["_timestamp"]
            .as_str()
            .unwrap()
            .to_string();
        let expected = [
            (
                StartNoteKind::Does,
                format!(
                    "the loop without a name in {of} can run these tools: open · shell, leave · \
                     shell"
                ),
            ),
            (
                StartNoteKind::Does,
                format!("{} does this again: echo leave", words("leave")),
            ),
            (
                StartNoteKind::Does,
                format!("{} does this again: touch open-{stamp}", words("open")),
            ),
            (
                StartNoteKind::WritesOver,
                format!(
                    "open runs again and uses the same name as the earlier run: open-{stamp}. What \
                     is there can be written over"
                ),
            ),
        ];
        assert_eq!(notes[1..], expected, "{name}");
        let id = page.try_step(&first, &format!("{path}.work"), &TryWith::default());
        assert_eq!(page.end_of_try(&id).status, TryStatus::Done);
    }
}

#[test]
fn what_the_pass_before_had_left_runs_again() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let work = "{type: prompt, name: work, template: Work}";
    let open = shell("open", "touch", "'open-{{_timestamp}}'");
    for (name, step, body) in [
        ("bare.yml", "prime.work", format!("[{work}, {open}]")),
        (
            "room.yml",
            "prime.room.work",
            format!("[{{type: dynamic, name: room, resume: restart, effects: [{work}, {open}]}}]"),
        ),
    ] {
        let text = format!(
            "effects:
- {{type: tool, name: list, provider: cel, params: {{expr: \"['a', 'b']\"}}}}
- {{type: loop, each: {{in: prime.list.value, as: it}}, body: {body}}}
"
        );
        let reply = "{text: one, tokens_sent: 200, tokens_received: 20}";
        let replies = format!("{step}: [{reply}, {reply}]\n");
        let document = desk.scripted(name, &with_replies(&text), &replies);
        let mut page = desk.open();
        let first = page.start(&document);
        page.run_to_its_end(&first);
        assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);

        let asked = page.runs.before_go_on(&first, step, &GoOnWith::Nothing);
        let asked = asked.unwrap();
        // Only `list`.
        let reused = asked.reused.unwrap();
        assert_eq!((reused.steps, reused.tokens.as_str()), (1, "0 t"), "{name}");
        let saved = desk.saved(&first);
        let over = format!(
            "open runs again and uses the same name as the earlier run: open-{}. What is there can \
             be written over",
            saved["_timestamp"].as_str().unwrap()
        );
        let is_told = asked.notes.iter().any(|note| note.text == over);
        assert!(is_told, "{name}: {:?}", asked.notes);
        if name == "room.yml" {
            let again = asked
                .notes
                .iter()
                .find(|note| note.text.starts_with("room starts"));
            let again = &again.unwrap().text;
            assert!(
                again.contains(". The last time that took 2 steps · "),
                "{again}"
            );
            assert!(again.ends_with(" · 220 t"), "{again}");
        }
    }
}

fn named(name: &str) -> NamedModel {
    let (provider, model) = name.split_once(' ').unwrap();
    NamedModel {
        provider: provider.to_string(),
        model: model.to_string(),
    }
}

const ONE_STEP: &str = "effects: [{type: prompt, name: say, template: Hello}]\n";
const SAID: &str = "prime.say: [{text: Hi, tokens_sent: 3, tokens_received: 1}]\n";

impl Desk {
    /// A document in a folder with *own* settings, with general ones that know the adapters `one`,
    /// `two` and `three`: other names of one that says what is written.
    fn with_adapters(&self, text: &str, general: Value, own: Option<Value>) -> PathBuf {
        let document = self.scripted("say.yml", text, SAID);
        let replies = document.with_file_name("replies.yaml");
        let alias = json!({"adapter": "scripted", "replies_file": replies});
        let mut settings = json!({"runtime": {"adapters": {
            "one": alias, "two": alias, "three": alias,
        }}});
        let more = general.as_object().unwrap().clone();
        settings.as_object_mut().unwrap().extend(more);
        let config = self.places.home.join(".config/circuitry/config.json");
        std::fs::write(config, settings.to_string()).unwrap();
        if let Some(own) = own {
            let file = document.with_file_name("circuitry.config.json");
            std::fs::write(file, own.to_string()).unwrap();
        }
        document
    }

    fn has_default(&self, model: Option<&str>) {
        let file = SettingsFile::in_home(&self.places.home);
        let settings = Settings {
            model: model.map(named),
            ..file.settings()
        };
        file.save_settings(settings).unwrap();
    }
}

/// In both engines, where `STUDIO_TEST_COF` names a cof.
#[test]
fn what_is_said_of_the_model_before_a_run_is_what_the_run_has() {
    if electricity().is_none() {
        return;
    }
    let general = json!({"default_adapter": "one", "default_model": "general"});
    let own = json!({"default_adapter": "two", "default_model": "folders"});
    let of_adapter = json!({"default_adapter": "two"});
    let plain = ONE_STEP.to_string();
    let documents = format!("adapter: two\nmodel: documents\n{ONE_STEP}");
    let only_adapter = format!("adapter: two\n{ONE_STEP}");
    let variables = [("CIRCUITRY_ADAPTER", "two"), ("CIRCUITRY_MODEL", "mine")];
    let studio = Some("three studios");
    let choice = Some("three chosen");
    use ModelFrom::{Choice, Document, Environment, Folder, Settings, Studio};
    type Case<'a> = (
        &'a str,
        Option<&'a Value>,
        &'a [(&'a str, &'a str)],
        Option<&'a str>,
        Option<&'a str>,
        (&'a str, &'a str, ModelFrom),
    );
    let cases: [Case<'_>; 10] = [
        (&plain, None, &[], None, None, ("one", "general", Settings)),
        (
            &plain,
            None,
            &[],
            studio,
            None,
            ("three", "studios", Studio),
        ),
        (
            &plain,
            Some(&own),
            &[],
            studio,
            None,
            ("two", "folders", Folder),
        ),
        (
            &plain,
            Some(&of_adapter),
            &[],
            studio,
            None,
            ("two", "general", Settings),
        ),
        (
            &plain,
            None,
            &variables,
            studio,
            None,
            ("two", "mine", Environment),
        ),
        (
            &plain,
            Some(&own),
            &variables[1..],
            None,
            None,
            ("two", "mine", Environment),
        ),
        (
            &documents,
            Some(&own),
            &variables,
            studio,
            None,
            ("two", "documents", Document),
        ),
        (
            &only_adapter,
            None,
            &[],
            studio,
            None,
            ("two", "general", Settings),
        ),
        (
            &plain,
            None,
            &[],
            studio,
            choice,
            ("three", "chosen", Choice),
        ),
        (
            &documents,
            Some(&own),
            &variables,
            studio,
            choice,
            ("three", "chosen", Choice),
        ),
    ];
    let engines = [EngineName::Electricity, EngineName::Cof];
    for (nth, (text, own, variables, default, choice, expected)) in cases.into_iter().enumerate() {
        for engine in engines {
            let desk = Desk::new();
            let document = desk.with_adapters(text, general.clone(), own.cloned());
            let mut variables = variables.to_vec();
            variables.push(("CIRCUITRY_TRUST_PROJECT_CONFIG", "1"));
            let path = with_cof_in_the_path();
            match (&path, engine) {
                (None, EngineName::Cof) => continue,
                (Some(path), EngineName::Cof) => variables.push(("PATH", path)),
                _ => {}
            }
            let mut page = desk.open_with(&variables);
            desk.has_default(default);
            page.runs
                .choose_model(&document, None, choice.map(named))
                .unwrap();
            let before = page.runs.before_run(&document, None).unwrap();
            let model = &before.model;
            let said = (
                model.provider.as_deref().unwrap(),
                model.model.as_deref().unwrap(),
                model.from,
            );
            assert_eq!(said, expected, "case {nth}");
            let options = RunOptions {
                engine: Some(engine),
                allow: before.asks,
                ..RunOptions::default()
            };
            let id = page.runs.start(&document, None, &[], &options).unwrap();
            page.run_to_its_end(&id);
            assert_eq!(page.status(), Some(RunStatus::Ended), "case {nth}");
            let settings = &desk.saved(&id)["runtime"]["effective_settings"];
            let had = [&settings["adapter"], &settings["model"]];
            assert_eq!(had, [said.0, said.1], "case {nth}, {engine:?}");
            // And of the run itself: what its steps have asked.
            let head = &page.view.as_ref().unwrap().run;
            assert_eq!(head.model.as_deref(), Some(expected.1));
        }
    }
}

/// The Studio itself is somewhere else: only from the run's folder is there such a file.
#[test]
fn a_config_that_is_named_from_the_folder_of_the_run_is_found_there() {
    if electricity().is_none() {
        return;
    }
    let general = json!({"default_adapter": "two", "default_model": "general"});
    for (engine, default) in [
        (EngineName::Electricity, None),
        (EngineName::Electricity, Some("three studios")),
        (EngineName::Cof, None),
    ] {
        let desk = Desk::new();
        let document = desk.with_adapters(ONE_STEP, general.clone(), None);
        // It stands for the general settings, so it has the adapters, too.
        let config = desk.places.home.join(".config/circuitry/config.json");
        let mut named: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        named["default_adapter"] = json!("one");
        named["default_model"] = json!("beside");
        named["runtime"]["adapters"]["ollama"] = json!({"base_url": "http://127.0.0.1:1"});
        std::fs::write(document.with_file_name("own.json"), named.to_string()).unwrap();
        let mut variables = vec![("CIRCUITRY_CONFIG", "own.json")];
        let path = with_cof_in_the_path();
        match (&path, engine) {
            (None, EngineName::Cof) => continue,
            (Some(path), EngineName::Cof) => variables.push(("PATH", path)),
            _ => {}
        }
        let mut page = desk.open_with(&variables);
        desk.has_default(default);
        let expected = match default {
            Some(_) => ("three", "studios", ModelFrom::Studio),
            None => ("one", "beside", ModelFrom::Settings),
        };
        let before = page.runs.before_run(&document, None).unwrap();
        let of_list = page.runs.models(Some(&document), None).unwrap().otherwise;
        let now = page.runs.run_model(&document, None).unwrap();
        for model in [&before.model, &of_list.unwrap(), &now] {
            let (provider, name) = (model.provider.as_deref(), model.model.as_deref());
            let said = (provider.unwrap(), name.unwrap(), model.from);
            assert_eq!(said, expected);
        }
        let options = RunOptions {
            engine: Some(engine),
            ..RunOptions::default()
        };
        let id = page.runs.start(&document, None, &[], &options).unwrap();
        page.run_to_its_end(&id);
        let settings = &desk.saved(&id)["runtime"]["effective_settings"];
        let had = [&settings["adapter"], &settings["model"]];
        assert_eq!(had, [expected.0, expected.1], "{engine:?}");
    }
}

/// `PATH` with the `cof` that `STUDIO_TEST_COF` names, if it does.
fn with_cof_in_the_path() -> Option<String> {
    let cof = PathBuf::from(std::env::var_os("STUDIO_TEST_COF")?);
    let path = std::env::var_os("PATH").unwrap();
    let folders = std::iter::once(cof.parent().unwrap().to_path_buf());
    let path = std::env::join_paths(folders.chain(std::env::split_paths(&path))).unwrap();
    Some(path.into_string().unwrap())
}

#[test]
fn a_choice_is_there_at_the_next_start_also_for_going_on_and_for_a_try_until_it_is_taken_back() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let general = json!({"default_adapter": "one", "default_model": "general"});
    let second = "  - {type: prompt, name: own, template: Hi, provider: one, model: steps}\n";
    let text = format!("effects:\n  - {{type: prompt, name: say, template: Hello}}\n{second}");
    let document = desk.with_adapters(&text, general, None);
    let replies = format!("{SAID}prime.own: [{{text: Ho, tokens_sent: 3, tokens_received: 1}}]\n");
    std::fs::write(document.with_file_name("replies.yaml"), replies).unwrap();
    let page = desk.open();
    let model = Some(NamedModel {
        provider: " two ".to_string(),
        model: "chosen\n".to_string(),
    });
    let now = page
        .runs
        .choose_model(&document, None, model)
        .unwrap()
        .model;
    assert_eq!((now.from, now.own_steps), (ModelFrom::Choice, 1));
    let nothing = NamedModel {
        provider: "two".to_string(),
        model: " ".to_string(),
    };
    let refused = page.runs.choose_model(&document, None, Some(nothing));
    assert!(refused.is_err());
    drop(page);

    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    let had = |id: &str, step: &str| {
        let meta = &desk.saved(id)["prime"][step]["meta"];
        ["adapter", "model"].map(|name| meta[name].as_str().unwrap().to_string())
    };
    assert_eq!(had(&first, "say"), ["two", "chosen"]);
    // A step that names its own keeps it.
    assert_eq!(had(&first, "own"), ["one", "steps"]);
    let settings = desk.saved(&first)["runtime"]["effective_settings"].clone();
    assert_eq!(
        [&settings["adapter"], &settings["model"]],
        ["two", "chosen"]
    );
    let head = &page.view.as_ref().unwrap().run;
    assert_eq!(head.model.as_deref(), Some("2 models"));

    let other = Some(named("three other"));
    page.runs.choose_model(&document, None, other).unwrap();
    let new = page.go_on(&first, "prime.say", &GoOnWith::Nothing);
    page.run_to_its_end(&new);
    assert_eq!(had(&new, "say"), ["three", "other"]);
    let of_try = |page: &mut Page, step: &str| {
        let id = page.try_step(&first, step, &TryWith::default());
        let came = page.end_of_try(&id).came;
        [came.provider, came.model].map(Option::unwrap)
    };
    // A try is of the reply that is there, whatever was chosen since.
    assert_eq!(of_try(&mut page, "prime.say"), ["two", "chosen"]);
    assert_eq!(of_try(&mut page, "prime.own"), ["one", "steps"]);

    let back = page.runs.choose_model(&document, None, None).unwrap().model;
    assert_eq!(back.from, ModelFrom::Settings);
    let last = page.start(&document);
    page.run_to_its_end(&last);
    assert_eq!(had(&last, "say"), ["one", "general"]);
}

/// The step and the question right after it, which a model answers.
#[test]
fn a_try_asks_the_models_that_the_run_had_not_the_one_that_was_chosen_since() {
    if electricity().is_none() {
        return;
    }
    const ROUND: &str = "\
effects:
  - type: loop
    name: fix
    min_iterations: 1
    max_iterations: 3
    while: {mode: model, template: 'Once more? {{prime.review.value}}'}
    body:
      - {type: prompt, name: review, template: Look}
";
    let steps_own = ROUND.replace("template: Look", "template: Look, model: steps");
    let steps_adapter = ROUND.replace("template: Look", "template: Look, provider: two");
    let near = Some("near");
    // What the run has, what is tried, and what the step and the question have in both.
    for (text, general, picked, ran, tried) in [
        (ROUND, near, "", "one near", "one near"),
        (ROUND, near, "two picked", "one near", "two picked"),
        (&steps_own, near, "", "one steps", "one steps"),
        (&steps_adapter, near, "", "two near", "two near"),
        // Nobody has named one, so the adapter has its own.
        (ROUND, None, "", "one ", "one "),
    ] {
        let desk = Desk::new();
        let mut settings = json!({"default_adapter": "one"});
        if let Some(model) = general {
            settings["default_model"] = json!(model);
        }
        let document = desk.with_adapters(text, settings, None);
        let replies = "prime.fix: [{text: 'no'}]\nprime.fix.iter_0.review: [{text: Fine}]\n";
        std::fs::write(document.with_file_name("replies.yaml"), replies).unwrap();
        let mut page = desk.open();
        let first = page.start(&document);
        page.run_to_its_end(&first);
        assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
        let chosen = Some(named("three chosen"));
        page.runs.choose_model(&document, None, chosen).unwrap();

        let had = |state: &Value| {
            let of = |at: &str| {
                let meta = state.pointer(at).unwrap();
                ["adapter", "model"].map(|name| meta[name].as_str().unwrap().to_string())
            };
            ["/prime/fix/iter_0/review/meta", "/prime/fix/meta"].map(|at| of(at).join(" "))
        };
        let of_run = had(&desk.saved(&first));
        assert!(of_run[0].starts_with(ran), "{of_run:?}");
        assert!(of_run[1].starts_with("one "), "{of_run:?}");
        let with = TryWith {
            prompt: Some("Look again".to_string()),
            model: (!picked.is_empty()).then(|| named(picked)),
        };
        let id = page.try_step(&first, "prime.fix.iter_0.review", &with);
        let it = page.end_of_try(&id);
        assert_eq!(it.status, TryStatus::Done, "{it:?}");
        let folder = desk.places.studio_state.join("runs").join(&first);
        let state = std::fs::read(folder.join("tries").join(&id).join("state.json")).unwrap();
        let [step, question] = had(&serde_json::from_slice(&state).unwrap());
        assert!(step.starts_with(tried), "{step}, not {tried}");
        assert!(picked.is_empty() == (step == of_run[0]), "{step}");
        assert_eq!(question, of_run[1]);
        // The next run has what was chosen.
        let next = page.start(&document);
        page.run_to_its_end(&next);
        assert_eq!(had(&desk.saved(&next))[1], "three chosen");
    }
}

/// Claude Code has a model of its own where nobody names one.
#[cfg(unix)]
#[test]
fn a_try_leaves_the_model_to_the_adapter_that_chose_it_in_the_run() {
    use std::os::unix::fs::PermissionsExt;
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    let general = json!({"default_adapter": "claude_code"});
    let document = desk.with_adapters(ONE_STEP, general, None);
    let agent = desk.folder.path().join("claude");
    let asked = desk.folder.path().join("asked.txt");
    let says = json!({"type": "result", "subtype": "success", "is_error": false, "result": "Hi"});
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\necho '{says}'\n",
        asked.display()
    );
    std::fs::write(&agent, script).unwrap();
    std::fs::set_permissions(&agent, PermissionsExt::from_mode(0o755)).unwrap();
    let config = desk.places.home.join(".config/circuitry/config.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    settings["runtime"]["adapters"]["claude_code"] = json!({"binary": agent});
    std::fs::write(&config, settings.to_string()).unwrap();
    let mut page = desk.open();
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(page.status(), Some(RunStatus::Ended), "{:?}", page.view);
    let chosen = Some(named("claude_code opus"));
    page.runs.choose_model(&document, None, chosen).unwrap();
    let id = page.try_step(&first, "prime.say", &TryWith::default());
    let it = page.end_of_try(&id);
    assert_eq!(it.status, TryStatus::Done, "{it:?}");
    let asked = std::fs::read_to_string(asked).unwrap();
    assert_eq!(asked.lines().count(), 2, "{asked}");
    assert!(!asked.contains("--model"), "{asked}");
}

/// Here is what has an address on this computer, and `far` is what hasn't.
#[test]
fn the_first_time_that_the_prompts_leave_this_computer_it_is_said() {
    if electricity().is_none() {
        return;
    }
    let desk = Desk::new();
    // Another step has the document's model also while the first one is tried with its own.
    let two_steps = ONE_STEP.replace("}]", "}, {type: prompt, name: more, template: Go on}]");
    let document = desk.with_adapters(&two_steps, json!({}), None);
    let more = "prime.more: [{text: More, tokens_sent: 3, tokens_received: 1}]\n";
    let replies = document.with_file_name("replies.yaml");
    std::fs::write(replies, format!("{SAID}{more}")).unwrap();
    let config = desk.places.home.join(".config/circuitry/config.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    let adapters = &mut settings["runtime"]["adapters"];
    adapters["one"]["base_url"] = json!("http://localhost:1/v1");
    adapters["two"]["base_url"] = json!("https://models.example.com/v1");
    settings["default_adapter"] = json!("one");
    settings["default_model"] = json!("near");
    std::fs::write(&config, settings.to_string()).unwrap();
    let mut page = desk.open();
    let leaves = |page: &Page| page.runs.before_run(&document, None).unwrap().model.leaves;
    let far = Some("Its prompts go to models.example.com, through two");
    // Nobody knows of a run here.
    desk.has_default(Some("two far"));
    assert_eq!(leaves(&page), None);
    desk.has_default(None);
    let first = page.start(&document);
    page.run_to_its_end(&first);
    assert_eq!(leaves(&page), None);
    // Also where it is the Studio's default that has changed, and before a run goes on.
    desk.has_default(Some("two far"));
    assert_eq!(leaves(&page).as_deref(), far);
    let before = page
        .runs
        .before_go_on(&first, "prime.say", &GoOnWith::Nothing);
    assert_eq!(before.unwrap().run.model.leaves.as_deref(), far);
    // A try has the model that ran, which is here.
    let of_try = |page: &Page| {
        let before = page
            .runs
            .before_try(&first, "prime.say", &TryWith::default());
        before.unwrap().run.model.leaves
    };
    assert_eq!(of_try(&page), None);
    // Unless another one is picked for it, which is somewhere else.
    let picked = |name: &str| {
        let (provider, model) = name.split_once(' ').unwrap();
        let with = TryWith {
            prompt: None,
            model: Some(NamedModel {
                provider: provider.to_string(),
                model: model.to_string(),
            }),
        };
        let before = page.runs.before_try(&first, "prime.say", &with);
        before.unwrap().run.model.leaves
    };
    assert_eq!(picked("two far").as_deref(), far);
    assert_eq!(picked("one another"), None);
    // Or its adapter is somewhere else by now.
    let near = settings["runtime"]["adapters"]["one"].clone();
    settings["runtime"]["adapters"]["one"] = settings["runtime"]["adapters"]["two"].clone();
    std::fs::write(&config, settings.to_string()).unwrap();
    let far_too = "Its prompts go to models.example.com, through one";
    assert_eq!(of_try(&page).as_deref(), Some(far_too));
    // A try is no run of the document: the next one says it again.
    let id = page.try_step(&first, "prime.say", &TryWith::default());
    assert_eq!(page.end_of_try(&id).status, TryStatus::Done);
    assert_eq!(leaves(&page).as_deref(), far);
    settings["runtime"]["adapters"]["one"] = near;
    std::fs::write(&config, settings.to_string()).unwrap();
    // A run from before the Studio remembered it says it by its own files.
    let known = desk.places.studio_state.join("documents.json");
    std::fs::remove_file(known).unwrap();
    assert_eq!(leaves(&page).as_deref(), far);

    let second = page.start(&document);
    page.run_to_its_end(&second);
    assert_eq!(leaves(&page), None);
}

#[cfg(unix)]
#[test]
fn an_electricity_that_takes_no_model_is_named_and_nothing_starts() {
    use std::os::unix::fs::PermissionsExt;
    let desk = Desk::new();
    let document = desk.document("say.yml", ONE_STEP);
    let page = desk.open();
    let old = desk.folder.path().join("electricity");
    std::fs::write(&old, "#!/bin/sh\necho 'electricity 0.4.1 --adapter'\n").unwrap();
    std::fs::set_permissions(&old, PermissionsExt::from_mode(0o755)).unwrap();
    let settings = SettingsFile::in_home(&desk.places.home);
    settings.save_electricity(&old).unwrap();
    let chosen = Some(named("ollama qwen4"));
    page.runs.choose_model(&document, None, chosen).unwrap();
    let options = RunOptions::default();
    let error = page.runs.start(&document, None, &[], &options).unwrap_err();
    let said = "electricity 0.4.1 can't be given a model for a run: a newer one can";
    assert_eq!(error, said);
    assert!(desk.kept().is_empty());
}
