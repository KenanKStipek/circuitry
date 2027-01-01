//! The questions of runs, found and answered as a person does it in the Studio. Most runs are played
//! by the test, through the library that both engines' files are made with. The ones that start a real
//! run need `STUDIO_TEST_ELECTRICITY=<its path>` or `STUDIO_TEST_COF=<its path>`, and do nothing
//! without it.

#[cfg(unix)]
mod ending;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

use electricity_ask::check_answer;
use electricity_ask::folder::{OpenQuestion, QuestionsOfRun, timestamp};
use electricity_value::{Dict, Value};
use studio_core::answer_form::{FieldDraft, refused};
use studio_core::places::Places;
use studio_core::questions::{AnswerSent, Became, QuestionLine, Questions};
use studio_core::run_list::{RunGroup, RunLine, RunList};
use studio_core::run_reader::Computer;
use studio_core::run_view::{RunStatus, RunView};
use studio_core::runs::{News, RunOptions, Runs};
use studio_core::settings::SettingsFile;
use studio_core::shell::Environment;

/// So long a test waits for what has to come.
const PATIENCE: Duration = Duration::from_secs(30);
const RUN: &str = "0a1b2c3d-run";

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

struct Page {
    runs: Runs,
    news: Receiver<News>,
    questions: Questions,
    list: RunList,
    view: Option<RunView>,
}

fn value(json: &str) -> Value {
    electricity_json::loads(json).unwrap()
}

fn dict(json: &str) -> Dict {
    value(json).as_dict().unwrap().clone()
}

/// What happens with these notes, and with "change" why.
const FORM: &str = r#"{"title": "Release notes", "fields": [
	{"name": "what", "question": "What now?", "type": "string", "required": true, "default": "stop",
	 "options": [{"value": "stop", "label": "Stop"}, {"value": "change", "label": "Change"}]},
	{"name": "why", "question": "Why?", "type": "string", "required": true, "when": "what == 'change'"}]}"#;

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
        let home = &self.places.home;
        let mut environment = Environment::default();
        let path = std::env::var_os("PATH").unwrap();
        let cof = program("STUDIO_TEST_COF");
        let cof = cof.iter().filter_map(|cof| cof.parent());
        let folders = cof.map(PathBuf::from).chain(std::env::split_paths(&path));
        // Where a test puts an engine of its own.
        let folders = std::iter::once(self.folder.path().join("bin")).chain(folders);
        let path = std::env::join_paths(folders).unwrap();
        for (name, value) in [
            ("HOME", home.as_os_str()),
            ("USERPROFILE", home.as_os_str()),
            ("OSI_PROCESS_SCAN", "0".as_ref()),
            ("PATH", &path),
        ] {
            environment.0.insert(name.into(), value.into());
        }
        let settings = SettingsFile::in_home(home);
        if let Some(electricity) = program("STUDIO_TEST_ELECTRICITY") {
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
            questions: Questions::default(),
            list: RunList::default(),
            view: None,
        }
    }

    /// A run without files of its own, which asks through *form* at `prime.approve`.
    fn asks(&self, form: &str) -> (QuestionsOfRun, OpenQuestion) {
        let about = r#"{"document": "docs/notes.yml", "name": "prime", "engine": "cof",
			"started_at": "2026-12-29T10:00:00.000000+00:00", "arguments": {}}"#;
        let mut about = dict(about);
        let works_in = self.places.home.to_string_lossy();
        about.insert("cwd".into(), Value::from(&*works_in));
        let mut run = QuestionsOfRun::new(RUN, about).within(self.places.questions.clone());
        let opened = run.ask(self.question(form)).unwrap();
        (run, opened)
    }

    fn question(&self, form: &str) -> Dict {
        let mut question = dict(r#"{"path": "prime.approve", "document": "docs/notes.yml"}"#);
        let now = timestamp(chrono::Utc::now());
        question.insert("asked_at".into(), Value::Str(now));
        question.insert("by_model".into(), Value::Bool(true));
        question.insert("form".into(), value(form));
        question
    }

    fn drafts(&self) -> Vec<PathBuf> {
        let kept = std::fs::read_dir(self.places.studio_state.join("answers"));
        let kept = kept.into_iter().flatten().flatten();
        kept.map(|entry| entry.path()).collect()
    }
}

fn program(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from)
}

fn wait_for<T>(what: &str, mut it: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(it) = it() {
            return it;
        }
        assert!(started.elapsed() < PATIENCE, "it never comes: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The next answer that is sent, as the run sees it.
fn next_answer(opened: &OpenQuestion) -> electricity_ask::folder::Sent {
    wait_for("an answer", || opened.answer())
}

impl Page {
    fn wait(&mut self, what: &str, is_it: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !is_it(self) {
            let left = PATIENCE.saturating_sub(started.elapsed());
            let news = self.news.recv_timeout(left);
            match news.unwrap_or_else(|_| panic!("it never comes: {what}")) {
                News::Questions(questions) => self.questions = questions,
                News::Runs(list) => self.list = list,
                News::RunsChange(change) => self.list.apply(&change),
                News::Run(view) => self.view = Some(view),
                News::RunChange(change) => self.view.as_mut().unwrap().apply(&change),
                News::Try(_) => {}
            }
        }
    }

    fn wait_for_a_question(&mut self) -> QuestionLine {
        self.wait("a question", |page| !page.questions.questions.is_empty());
        self.questions.questions[0].clone()
    }

    fn wait_for_no_question(&mut self) {
        self.wait("no question", |page| page.questions.questions.is_empty());
    }

    fn line(&self) -> Option<&RunLine> {
        self.list.lines.first()
    }

    fn status(&self) -> Option<RunStatus> {
        self.view.as_ref().map(|view| view.run.status)
    }
}

fn chosen(place: u32) -> FieldDraft {
    FieldDraft {
        chosen: vec![place],
        ..FieldDraft::default()
    }
}

fn typed(text: &str) -> FieldDraft {
    FieldDraft {
        text: text.to_string(),
        ..FieldDraft::default()
    }
}

#[test]
fn a_run_that_only_its_question_is_known_of_is_in_the_list_and_answered() {
    let desk = Desk::new();
    let (run, mut opened) = desk.asks(FORM);
    let mut page = desk.open();
    page.runs.show_list(true);
    let line = page.wait_for_a_question();
    assert_eq!(line.id, format!("{RUN}/1"));
    assert_eq!((line.run, line.document.as_str()), (None, "notes.yml"));
    assert_eq!(
        (line.title.as_str(), line.by_model),
        ("Release notes", true)
    );
    assert_eq!(line.countdown, None);
    page.wait("its run", |page| page.line().is_some());
    let listed = page.line().unwrap();
    assert_eq!((listed.status, listed.questions), (RunStatus::Waits, 1));
    assert_eq!(listed.group, RunGroup::Running);
    assert!(!listed.can_open && !listed.can_stop);
    assert_eq!(listed.name, line.run_name);

    let question = page.runs.question(&line.id).unwrap();
    assert_eq!(question.draft[0].chosen, [0]);
    assert_eq!(
        (question.looked.asked, question.is_begun),
        (vec![true, false], false)
    );
    // It isn't sent as long as something is missing.
    let draft = [chosen(1), typed("")];
    let AnswerSent::Wrong(looked) = page.runs.answer(&line.id, &draft).unwrap() else {
        panic!("it was sent");
    };
    assert_eq!(looked.problems[0].field, Some(1));
    assert!(opened.answer().is_none());

    let draft = [chosen(1), typed("too long")];
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| page.runs.answer(&line.id, &draft));
        let answer = next_answer(&opened);
        assert_eq!(answer.source, "studio");
        let value = check_answer(&value(FORM), &answer.given, None).unwrap();
        assert_eq!(
            value,
            self::value(r#"{"what": "change", "why": "too long"}"#)
        );
        opened.take();
        assert_eq!(sent.join().unwrap(), Ok(AnswerSent::Taken));
    });
    page.wait_for_no_question();
    page.wait("the run is gone from the list", |page| {
        page.line().is_none()
    });
    drop(run);
    assert!(page.runs.question(&line.id).is_err());
    assert_eq!(page.runs.what_became_of(&line.id), Became::Closed);
}

#[test]
fn what_somebody_has_begun_is_there_again_until_the_question_is_gone() {
    let desk = Desk::new();
    let (_run, mut opened) = desk.asks(FORM);
    opened.write_clock(60_000, false).unwrap();
    let mut page = desk.open();
    let line = page.wait_for_a_question();
    let countdown = line.countdown.unwrap();
    assert_eq!(countdown.left, 60);
    assert!(countdown.ends_at.is_some());
    assert!(!opened.is_held());
    let draft = [chosen(1), typed("be")];
    let looked = page.runs.write_answer(&line.id, &draft).unwrap();
    assert_eq!((looked.asked, looked.problems), (vec![true, true], vec![]));
    assert!(opened.is_held());
    page.runs.put_off(&line.id);
    assert!(!opened.is_held());
    let kept = desk.drafts();
    assert_eq!(kept.len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&kept[0]), 0o600);
        assert_eq!(mode(kept[0].parent().unwrap()), 0o700);
    }
    // It stands now.
    opened.write_clock(50_000, true).unwrap();
    page.wait("it stands", |page| {
        let line = page.questions.questions[0].countdown.as_ref();
        line.is_some_and(|line| line.ends_at.is_none() && line.left == 50)
    });
    // The window closes and opens again.
    drop(page);
    let mut page = desk.open();
    page.wait_for_a_question();
    let question = page.runs.question(&line.id).unwrap();
    assert_eq!((question.draft, question.is_begun), (draft.to_vec(), true));
    // Another draft is being written just now, and one was never finished.
    let [now, left] = [".tmpNow", ".tmpLeft"].map(|name| kept[0].with_file_name(name));
    std::fs::write(&now, "{").unwrap();
    let left = std::fs::File::create(left).unwrap();
    left.set_modified(SystemTime::now() - Duration::from_secs(120))
        .unwrap();
    opened.take();
    page.wait_for_no_question();
    assert_eq!(desk.drafts(), [now]);
}

/// As the run does it when the time is over: `take_the_defaults` in `electricity-ask`.
#[test]
fn a_countdown_says_whether_the_defaults_count_or_the_step_fails() {
    let field = |more: &str| {
        format!(
            r#"{{"title": "T", "fields": [{{"name": "notes", "question": "?", "type": "string",
				"required": true{more}}}]}}"#
        )
    };
    let desk = Desk::new();
    std::fs::write(desk.places.home.join("notes.md"), "").unwrap();
    let file = |name: &str| field(&format!(r#", "format": "file", "default": "{name}""#));
    let forms = [
        (FORM.to_string(), false),
        (field(""), true),
        (field(r#", "default": "none""#), false),
        // From the folder that the run works in.
        (file("notes.md"), false),
        (file("missing.md"), true),
    ];
    for (form, fails) in forms {
        let (_run, mut opened) = desk.asks(&form);
        opened.write_clock(60_000, false).unwrap();
        let mut page = desk.open();
        let countdown = page.wait_for_a_question().countdown.unwrap();
        assert_eq!((countdown.left, countdown.fails), (60, fails), "{form}");
        opened.take();
    }
}

#[test]
fn an_answer_is_not_sent_while_the_run_has_not_looked_at_an_earlier_one() {
    let desk = Desk::new();
    let (_run, opened) = desk.asks(FORM);
    let mut page = desk.open();
    let line = page.wait_for_a_question();
    let answer = |place: u32| page.runs.answer(&line.id, &[chosen(place), typed("so")]);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| answer(0));
        next_answer(&opened);
        assert_eq!(answer(1), Ok(AnswerSent::AnotherWaits));
        assert_eq!(first.join().unwrap(), Ok(AnswerSent::Waits));
    });
    let sent = next_answer(&opened);
    assert_eq!(sent.given, value(r#"{"what": "stop"}"#));
}

#[test]
fn who_was_faster_is_said_and_a_refused_answer_of_somebody_else_is_no_answer() {
    let desk = Desk::new();
    let (_run, mut opened) = desk.asks(FORM);
    let mut page = desk.open();
    let line = page.wait_for_a_question();
    let draft = [chosen(0), typed("")];
    let answers = |what: &str| value(&format!(r#"{{"what": "{what}"}}"#));
    std::thread::scope(|scope| {
        // The run refuses what is there, and then it is the turn of the Studio's.
        assert!(opened.send(answers("nothing"), "osi").unwrap());
        let sent = scope.spawn(|| page.runs.answer(&line.id, &draft));
        std::thread::sleep(Duration::from_millis(200));
        let first = opened.answer().unwrap();
        assert_eq!(first.source, "osi");
        opened.refuse(&first, vec!["what: no".to_string()]).unwrap();
        let answer = next_answer(&opened);
        assert_eq!(answer.source, "studio");
        // The run can have another opinion than the Studio, and says at which field.
        opened
            .refuse(&answer, vec!["what: is closed".to_string()])
            .unwrap();
        let Ok(AnswerSent::Wrong(looked)) = sent.join().unwrap() else {
            panic!("it wasn't refused");
        };
        assert_eq!(looked.problems[0].field, Some(0));
        assert_eq!(looked.problems[0].message, "is closed");

        assert!(opened.send(answers("stop"), "osi").unwrap());
        let sent = scope.spawn(|| page.runs.answer(&line.id, &draft));
        std::thread::sleep(Duration::from_millis(200));
        opened.take();
        let faster = Became::Answered("in osi".to_string());
        assert_eq!(sent.join().unwrap(), Ok(AnswerSent::TooLate(faster)));
    });
}

#[cfg(unix)]
#[test]
fn a_folder_that_others_can_open_is_said_and_nothing_in_it_is_shown() {
    use std::os::unix::fs::PermissionsExt;
    let desk = Desk::new();
    let _asks = desk.asks(FORM);
    let open = PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&desk.places.questions, open).unwrap();
    let mut page = desk.open();
    page.wait("the trouble", |page| page.questions.trouble.is_some());
    assert!(page.questions.questions.is_empty());
    assert!(page.questions.trouble.unwrap().contains("chmod 700"));
}

/// A form with many fields and options, and a long text, as often as somebody types.
#[test]
fn a_big_form_is_looked_at_quickly() {
    let desk = Desk::new();
    let options: Vec<String> = (0..1000)
        .map(|n| format!(r#"{{"value": "v{n}", "label": "Option {n}"}}"#))
        .collect();
    let of_field = |n: usize| match n {
        0 => options.join(","),
        _ => options[..5].join(","),
    };
    let field = |n: usize| {
        let options = of_field(n);
        format!(
            r#"{{"name": "f{n}", "question": "?", "type": "array", "required": false,
				"when": "true", "options": [{options}]}}"#
        )
    };
    let fields: Vec<String> = (0..100).map(field).collect();
    let details = "a line\\n".repeat(28_000);
    let form = format!(
        r#"{{"title": "T", "details": "{details}", "fields": [{}]}}"#,
        fields.join(",")
    );
    let (_run, _opened) = desk.asks(&form);
    let mut page = desk.open();
    let line = page.wait_for_a_question();
    let mut draft = vec![chosen(4); 100];
    draft[0] = chosen(999);
    let started = Instant::now();
    for _ in 0..5 {
        page.runs.write_answer(&line.id, &draft).unwrap();
    }
    let each = started.elapsed() / 5;
    assert!(each < Duration::from_secs(1), "{each:?}");
}

const DOCUMENT: &str = r#"
version: "0.1.0"
prime: {}
effects:
  - type: tool
    name: approve
    provider: ask
    params:
      title: Release notes
      fields:
        what: {question: What now?, options: [publish, stop], default: stop}
        notes: {question: Which file?, format: file}
"#;

fn document(desk: &Desk) -> PathBuf {
    let project = desk.places.home.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("notes.md"), "").unwrap();
    let document = project.join("release.yml");
    std::fs::write(&document, DOCUMENT).unwrap();
    document
}

#[test]
fn a_run_of_the_studio_waits_and_goes_on_with_the_answer() {
    if program("STUDIO_TEST_ELECTRICITY").is_none() {
        return;
    }
    let desk = Desk::new();
    let document = document(&desk);
    let mut page = desk.open();
    let start = |page: &Page| {
        let options = RunOptions {
            allow: page.runs.before_run(&document, None).unwrap().asks,
            ..RunOptions::default()
        };
        page.runs.start(&document, None, &[], &options).unwrap()
    };
    let run = start(&page);
    page.runs.open(&run).unwrap();
    let line = page.wait_for_a_question();
    assert_eq!(line.run.as_ref(), Some(&run));
    assert_eq!(
        (line.step.as_str(), line.by_model),
        ("prime.approve", false)
    );
    page.wait("it waits", |page| page.status() == Some(RunStatus::Waits));
    // A path is one from the folder that the run works in.
    let draft = [chosen(0), typed("missing.md")];
    let looked = page.runs.write_answer(&line.id, &draft).unwrap();
    assert_eq!(looked.problems.len(), 1);
    let draft = [chosen(0), typed("notes.md")];
    assert_eq!(page.runs.answer(&line.id, &draft), Ok(AnswerSent::Taken));
    page.wait("its end", |page| page.status() == Some(RunStatus::Ended));
    page.wait_for_no_question();
    let here = Became::Answered("in the Studio".to_string());
    assert_eq!(page.runs.what_became_of(&line.id), here);

    let run = start(&page);
    let line = page.wait_for_a_question();
    page.runs.stop(&run).unwrap();
    page.wait_for_no_question();
    let sent = page.runs.answer(&line.id, &draft).unwrap();
    let over = Became::Over(RunStatus::Stopped);
    assert_eq!(sent, AnswerSent::TooLate(over));
}

#[test]
fn a_question_whose_time_was_over_was_answered_by_nobody() {
    if program("STUDIO_TEST_ELECTRICITY").is_none() {
        return;
    }
    let desk = Desk::new();
    let document = desk.places.home.join("notes.yml");
    let countdown =
        "    params: {countdown: 1s, question: Go on?, options: [go, stop], default: go}\n";
    let text = DOCUMENT.split("    params:").next().unwrap();
    std::fs::write(&document, format!("{text}{countdown}")).unwrap();
    let mut page = desk.open();
    let options = RunOptions {
        allow: page.runs.before_run(&document, None).unwrap().asks,
        ..RunOptions::default()
    };
    let run = page.runs.start(&document, None, &[], &options).unwrap();
    page.runs.open(&run).unwrap();
    let line = page.wait_for_a_question();
    page.wait("its end", |page| page.status() == Some(RunStatus::Ended));
    page.wait_for_no_question();
    assert_eq!(page.runs.what_became_of(&line.id), Became::TimeOver);
}

/// It is ended with the test.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_run_that_somebody_started_in_a_terminal_is_answered_here() {
    for variable in ["STUDIO_TEST_ELECTRICITY", "STUDIO_TEST_COF"] {
        let Some(engine) = program(variable) else {
            continue;
        };
        for has_files in [false, true] {
            let desk = Desk::new();
            let document = document(&desk);
            let folder = desk.folder.path().join("files");
            std::fs::create_dir(&folder).unwrap();
            let mut command = Command::new(&engine);
            command.args(["run", "release.yml", "--quiet"]);
            if has_files {
                command.arg("--live-state").arg(folder.join("live.json"));
                command.arg("--events").arg(folder.join("events.jsonl"));
            }
            command
                .current_dir(document.parent().unwrap())
                .env("HOME", &desk.places.home)
                .env("CIRCUITRY_QUESTIONS_DIR", &desk.places.questions)
                .env_remove("OPENAI_API_KEY")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut run = Started(command.spawn().unwrap());
            let mut page = desk.open();
            page.runs.show_list(true);
            let line = page.wait_for_a_question();
            assert_eq!(line.document, "release.yml");
            assert_eq!(line.run.is_some(), has_files, "{engine:?}");
            page.wait("its run", |page| {
                page.line().is_some_and(|it| it.status == RunStatus::Waits)
            });
            let listed = page.line().unwrap();
            assert_eq!((listed.questions, listed.can_open), (1, has_files));
            if let Some(run) = &line.run {
                assert_eq!(*run, listed.id);
                page.runs.open(run).unwrap();
                page.wait("its view", |page| page.status() == Some(RunStatus::Waits));
            }
            let draft = [chosen(0), typed("notes.md")];
            assert_eq!(page.runs.answer(&line.id, &draft), Ok(AnswerSent::Taken));
            let ended = wait_for("its end", || run.0.try_wait().unwrap());
            assert!(ended.success(), "{engine:?}");
            page.wait_for_no_question();
            if has_files {
                page.wait("its end", |page| page.status() == Some(RunStatus::Ended));
            }
        }
    }
}

#[test]
fn a_problem_of_a_form_is_said_with_its_field() {
    // As a run says it of an answer that it refuses.
    let form = value(FORM);
    let problems = check_answer(&form, &value(r#"{"what": "change"}"#), None).unwrap_err();
    let said = problems.iter().map(|problem| problem.sentence(""));
    let said = refused(&form, said.collect());
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].field, Some(1));
    assert_eq!(said[0].message, "needs an answer");
}

/// What a run has left that was killed while it asked through *form*, with a minute of its countdown.
/// Its document isn't there. Answers with the folder of its question.
fn put_aside(desk: &Desk, form: &str) -> PathBuf {
    let mut about = dict(
        r#"{"document": "notes.yml", "engine": "cof", "label": "Notes",
		"arguments": {"orchestration": "notes.yml"}}"#,
    );
    let works_in = desk.places.home.to_string_lossy();
    about.insert("cwd".into(), Value::from(&*works_in));
    // It asks somewhere else, so that nobody holds the lock of what is left.
    let elsewhere = desk.folder.path().join("asks");
    let mut run = QuestionsOfRun::new(RUN, about).within(elsewhere.clone());
    let opened = run.ask(desk.question(form)).unwrap();
    opened.write_clock(60_000, false).unwrap();
    std::fs::create_dir_all(&desk.places.questions).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let private = PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&desk.places.questions, private).unwrap();
    }
    let (from, to) = (elsewhere.join(RUN), desk.places.questions.join(RUN));
    std::fs::create_dir_all(to.join("1")).unwrap();
    for file in ["run.json", "1/question.json", "1/clock.json"] {
        std::fs::copy(from.join(file), to.join(file)).unwrap();
    }
    std::fs::write(to.join("state.json"), "{}").unwrap();
    to.join("1")
}

#[test]
fn a_run_that_was_put_aside_says_why_it_cannot_go_on_before_anybody_types_and_is_forgotten() {
    let desk = Desk::new();
    let question = put_aside(&desk, FORM);
    let mut page = desk.open();
    page.runs.show_list(true);
    let line = page.wait_for_a_question();
    let paused = line.paused.clone().unwrap();
    assert_eq!(paused.run_id, RUN);
    let why = paused.cannot_go_on.unwrap();
    assert!(why.starts_with("Its document has gone"), "{why}");
    // Nobody counts while the run isn't there.
    let countdown = line.countdown.clone().unwrap();
    assert_eq!((countdown.ends_at, countdown.left), (None, 60));
    page.wait("its run", |page| page.line().is_some());
    let listed = page.line().unwrap();
    assert_eq!(
        (listed.status, listed.group, listed.questions),
        (RunStatus::Paused, RunGroup::Paused, 1)
    );
    assert!(!listed.can_open && !listed.can_stop);
    let said = page.runs.question(&line.id).unwrap_err();
    assert_eq!(said, format!("This run can't go on: {why}"));
    let draft = [chosen(0), typed("")];
    assert_eq!(page.runs.answer(&line.id, &draft), Err(said));
    let files = std::fs::read_dir(&question).unwrap();
    let files = files.map(|file| file.unwrap().file_name());
    let mut files: Vec<_> = files.collect();
    files.sort();
    assert_eq!(files, ["clock.json", "question.json"]);
    page.runs.forget(RUN).unwrap();
    page.wait_for_no_question();
    page.wait("the run is gone", |page| page.line().is_none());
    assert!(!desk.places.questions.join(RUN).exists());
    assert!(page.runs.forget(RUN).is_err());
}

/// The engines read the person's own `.env`, so what is in it is there.
#[test]
fn a_run_that_was_put_aside_names_a_variable_that_is_not_set() {
    let desk = Desk::new();
    put_aside(&desk, FORM);
    std::fs::write(desk.places.home.join("notes.yml"), "effects: []\n").unwrap();
    let about = desk.places.questions.join(RUN).join("run.json");
    let text = std::fs::read_to_string(&about).unwrap();
    let text = text.replacen('{', r#"{"variables": ["PAY_TOKEN"], "#, 1);
    std::fs::write(&about, text).unwrap();
    let lacks = "It needs the environment variable PAY_TOKEN, which isn't set here.";
    let why_not = || {
        let paused = desk.open().wait_for_a_question().paused.unwrap();
        paused.cannot_go_on.unwrap_or_default()
    };
    assert_eq!(why_not(), lacks);
    let folder = desk.places.home.join(".config/circuitry");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(".env"), "PAY_TOKEN=abc\n").unwrap();
    // Whether an engine is there is another thing.
    assert!(!why_not().contains("PAY_TOKEN"));
}

#[test]
fn a_question_says_which_document_its_run_begins_again() {
    let desk = Desk::new();
    put_aside(&desk, FORM);
    let home = &desk.places.home;
    std::fs::write(home.join("notes.yml"), "effects: []\n").unwrap();
    std::fs::write(home.join("part.yml"), "effects: []\n").unwrap();
    let state = r#"{"prime": {"part": {"meta": {"created_at": "2099-01-01T00:00:00+00:00",
        "resolved_path": "part.yml", "orchestration_sha256": "of another text"}}}}"#;
    let state = state.replace(
        "part.yml",
        &home.join("part.yml").to_string_lossy().replace('\\', "/"),
    );
    let kept = desk.places.questions.join(RUN).join("state.json");
    std::fs::write(kept, state).unwrap();
    let paused = desk.open().wait_for_a_question().paused.unwrap();
    assert_eq!(paused.begins_again, ["part.yml"]);
}

#[cfg(unix)]
mod after_a_restart {
    use std::os::fd::AsRawFd;
    use std::path::Path;

    use studio_core::document::Step;
    use studio_core::run_view::StepStatus;
    use studio_core::runs::{GoOnWith, RunInput, TryWith};

    use super::*;
    use electricity_ask::folder::{WaitingRun, look_at_all_runs_in};
    use oscilloscope_core::engine::{CofEngine, ElectricityEngine, Engine, RunSpec};
    use oscilloscope_core::registry::{self, RegistryEntry};
    use studio_core::engine::EngineName;

    /// Every step that has run is a line in `steps.txt`.
    fn ship(desk: &Desk) -> PathBuf {
        let project = desk.places.home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let note = |name: &str, text: &str| {
            format!(
                "  - {{type: tool, name: {name}, provider: shell, params: {{command: sh, \
                 allowed_commands: [sh], args: [-c, 'echo {text} >> steps.txt']}}}}\n"
            )
        };
        let text = format!(
            "effects:\n{}  - {{type: tool, name: go, provider: ask, \
             params: {{question: Ship it?, options: [now, later]}}}}\n{}",
            note("first", "one"),
            note("last", "{{prime.go.value}}")
        );
        let document = project.join("ship.yml");
        std::fs::write(&document, text).unwrap();
        document
    }

    fn steps(document: &Path) -> String {
        std::fs::read_to_string(document.with_file_name("steps.txt")).unwrap()
    }

    fn engines() -> impl Iterator<Item = (EngineName, PathBuf)> {
        let electricity = program("STUDIO_TEST_ELECTRICITY");
        let electricity = electricity.map(|path| (EngineName::Electricity, path));
        let cof = program("STUDIO_TEST_COF").map(|path| (EngineName::Cof, path));
        electricity.into_iter().chain(cof)
    }

    fn asking(desk: &Desk) -> WaitingRun {
        wait_for("a run that asks", || {
            look_at_all_runs_in(&desk.places.questions).unwrap().pop()
        })
    }

    fn end(run: &WaitingRun, signal: i32) {
        let pid = run.data.get(&Value::from("pid")).unwrap();
        let pid: i32 = pid.as_int().unwrap().to_string().parse().unwrap();
        // SAFETY: it takes no pointer, and the engine is one that this test has started.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    }

    fn start(page: &Page, document: &Path, engine: EngineName) -> String {
        let options = RunOptions {
            allow: page.runs.before_run(document, None).unwrap().asks,
            engine: Some(engine),
            ..RunOptions::default()
        };
        page.runs.start(document, None, &[], &options).unwrap()
    }

    impl Page {
        fn status_of(&self, run: &str) -> Option<RunStatus> {
            let line = self.list.lines.iter().find(|line| line.id == run);
            line.map(|line| line.status)
        }

        fn wait_for_a_paused_question(&mut self) -> QuestionLine {
            self.wait("a question of a paused run", |page| {
                let mut lines = page.questions.questions.iter();
                lines.any(|line| line.paused.is_some())
            });
            self.questions.questions[0].clone()
        }
    }

    #[test]
    fn an_answer_starts_the_run_again_and_each_step_has_run_once() {
        for (engine, _) in engines() {
            for signal in [libc::SIGKILL, libc::SIGTERM] {
                let desk = Desk::new();
                let document = ship(&desk);
                let mut page = desk.open();
                let run = start(&page, &document, engine);
                page.runs.open(&run).unwrap();
                page.wait_for_a_question();
                end(&asking(&desk), signal);
                page.wait("it is paused", |page| {
                    page.status() == Some(RunStatus::Paused)
                });
                page.wait_for_a_paused_question();
                assert!(page.runs.going().is_empty());

                // The computer has started again, and the Studio with it.
                drop(page);
                let mut page = desk.open();
                page.runs.show_list(true);
                let line = page.wait_for_a_paused_question();
                assert_eq!(line.run.as_ref(), Some(&run));
                assert_eq!(line.paused.as_ref().unwrap().cannot_go_on, None);
                page.wait("its line", |page| page.status_of(&run).is_some());
                let listed = page.line().unwrap().clone();
                assert_eq!(
                    (listed.status, listed.group),
                    (RunStatus::Paused, RunGroup::Paused)
                );
                assert!(listed.can_open && !listed.can_stop);
                page.runs.open(&run).unwrap();
                page.wait("its view", |page| page.status() == Some(RunStatus::Paused));
                assert!(page.runs.document(&run).unwrap().is_some());
                assert_eq!(steps(&document), "one\n", "nobody has answered yet");

                page.runs.question(&line.id).unwrap();
                let sent = page.runs.answer(&line.id, &[chosen(1)]).unwrap();
                let AnswerSent::GoesOn(next) = sent else {
                    panic!("{engine:?}: {sent:?}");
                };
                assert_ne!(next, run);
                page.wait_for_no_question();
                page.wait("the earlier one went on", |page| {
                    page.status() == Some(RunStatus::WentOn)
                });
                page.wait("the end of the new one", |page| {
                    page.status_of(&next) == Some(RunStatus::Ended)
                        && page.status_of(&run) == Some(RunStatus::WentOn)
                });
                assert_eq!(steps(&document), "one\nlater\n", "{engine:?}, {signal}");
                let lines = page.list.lines.clone();
                let of = |id: &str| lines.iter().find(|line| line.id == id).unwrap();
                assert_eq!(of(&run).went_on_in.as_ref(), Some(&of(&next).name));
                page.runs.open(&next).unwrap();
                page.wait("its view", |page| {
                    let view = page.view.as_ref();
                    view.is_some_and(|view| view.run.id == next)
                });
                let view = &page.view.as_ref().unwrap().run;
                assert_eq!(view.goes_on_with.as_ref(), Some(&of(&run).name));
            }
        }
    }

    #[test]
    fn the_answer_is_kept_if_the_run_does_not_start() {
        let Some((engine, _)) = engines().next() else {
            return;
        };
        let desk = Desk::new();
        let document = ship(&desk);
        let mut page = desk.open();
        let run = start(&page, &document, engine);
        page.wait_for_a_question();
        let there = asking(&desk);
        end(&there, libc::SIGKILL);
        let line = page.wait_for_a_paused_question();
        // The engine finds out itself that this isn't a state.
        let state = there.folder.join("state.json");
        let before = std::fs::read(&state).unwrap();
        std::fs::write(&state, "[]").unwrap();
        let sent = page.runs.answer(&line.id, &[chosen(0)]).unwrap();
        let AnswerSent::NotStarted(why) = sent else {
            panic!("{sent:?}");
        };
        assert!(why.contains("isn't") || why.contains("is not"), "{why}");
        page.wait("it only has to go on", |page| {
            !page.questions.answered.is_empty()
        });
        assert!(page.questions.questions.is_empty());
        let answered = page.questions.answered[0].clone();
        assert_eq!(answered.run.as_ref(), Some(&run));
        // Nothing is left of what didn't start.
        let runs = std::fs::read_dir(desk.places.studio_state.join("runs"));
        assert_eq!(runs.unwrap().count(), 1);
        std::fs::write(&state, before).unwrap();
        let run_id = &answered.paused.run_id;
        let both = std::thread::scope(|scope| {
            let twice = [0, 1].map(|_| scope.spawn(|| page.runs.go_on_with(run_id)));
            twice.map(|run| run.join().unwrap())
        });
        let (Some(next), Some(why)) = (
            both.iter().find_map(|run| run.as_ref().ok()),
            both.iter().find_map(|run| run.as_ref().err()),
        ) else {
            panic!("{both:?}");
        };
        assert!(why.contains("goes on with this run already"), "{why}");
        page.runs.open(next).unwrap();
        page.wait("its end", |page| page.status() == Some(RunStatus::Ended));
        assert_eq!(steps(&document), "one\nnow\n");
    }

    /// An engine that writes its files as every engine does, and then finds that somebody else has taken
    /// the paused run over: once there is a file `go` beside its `found`.
    const LATE_ENGINE: &str = r#"#!/bin/sh
if [ "$1" != run ]; then echo "cof 0.4.1"; exit 0; fi
while [ $# -gt 0 ]; do
  case "$1" in --events) events=$2;; --live-state) state=$2;; esac
  shift
done
echo '{"v":1,"seq":0,"ts":"2026-12-30T10:00:00Z","ev":"run_start","run_id":"1a7e0000-run"}' > "$events"
echo '{"runtime":{"last_run":{"run_id":"1a7e0000-run"}}}' > "$state"
echo > "$HOME/found"
tries=0
until [ -e "$HOME/go" ] || [ $tries -ge 300 ]; do sleep 0.1; tries=$((tries + 1)); done
echo "Somebody else goes on with this run already." >&2
exit 1
"#;

    #[test]
    fn whoever_is_second_to_go_on_with_a_run_has_not_gone_on_with_it() {
        if program("STUDIO_TEST_COF").is_none() {
            return;
        }
        let desk = Desk::new();
        let document = ship(&desk);
        let mut page = desk.open();
        let run = start(&page, &document, EngineName::Cof);
        page.runs.show_list(true);
        page.wait_for_a_question();
        let there = asking(&desk);
        end(&there, libc::SIGKILL);
        let line = page.wait_for_a_paused_question();
        let bin = desk.folder.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        // Another process writes it: a fork of another test can't hold it open then.
        let written = Command::new("/bin/sh")
            .args(["-c", "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh"])
            .args([LATE_ENGINE.as_ref(), bin.join("cof").as_os_str()])
            .status();
        assert!(written.unwrap().success());

        // It writes to no files that anybody knows of.
        let mut about = there.data.clone();
        about.insert("arguments".into(), value("{}"));
        about.shift_remove(&Value::from("run_id"));
        let mut first = QuestionsOfRun::new("f1a57000-run", about);
        first = first.within(desk.places.questions.clone());
        let sent = std::thread::scope(|scope| {
            let sent = scope.spawn(|| page.runs.answer(&line.id, &[chosen(0)]));
            let home = &desk.places.home;
            wait_for("the engine", || home.join("found").exists().then_some(()));
            first.take_over(&asking(&desk)).unwrap();
            std::fs::write(home.join("go"), "").unwrap();
            sent.join().unwrap().unwrap()
        });
        let AnswerSent::NotStarted(why) = sent else {
            panic!("{sent:?}");
        };
        assert!(why.contains("goes on with this run already"), "{why}");
        let _asked = first.ask(desk.question(FORM)).unwrap();
        // The earlier run names the other one, and nothing is left of what didn't start.
        page.wait("it went on", |page| {
            page.status_of(&run) == Some(RunStatus::WentOn)
                && page.status_of("f1a57000-run").is_some()
        });
        let lines = page.list.lines.iter();
        let ids: Vec<&str> = lines.map(|line| line.id.as_str()).collect();
        assert_eq!(ids.len(), 2, "{ids:?}");
        let of = |id: &str| page.list.lines.iter().find(|line| line.id == id).unwrap();
        assert_eq!(of(&run).went_on_in.as_ref(), Some(&of("f1a57000-run").name));
    }

    /// As `cof answer` does it, with the arguments that the run had. Whoever goes on empties the
    /// events of the run before its own first line is there, and the Studio can look just then.
    #[test]
    fn a_run_that_goes_on_in_a_terminal_in_the_same_files_stays_in_its_place() {
        let engines =
            engines().flat_map(|(engine, path)| [false, true].map(|it| (engine, path.clone(), it)));
        for (engine, path, is_slow) in engines {
            let desk = Desk::new();
            let document = ship(&desk);
            let mut page = desk.open();
            let run = start(&page, &document, engine);
            page.runs.show_list(true);
            page.runs.open(&run).unwrap();
            page.wait_for_a_question();
            let there = asking(&desk);
            end(&there, libc::SIGKILL);
            page.wait_for_a_paused_question();
            let answer = there.questions[0].folder.join("answer.json");
            let sent =
                r#"{"v": 1, "answer": "now", "from": "terminal", "at": "2026-12-29T10:00:00Z"}"#;
            std::fs::write(answer, sent).unwrap();
            if is_slow {
                let folder = desk.places.studio_state.join("runs").join(&run);
                std::fs::File::create(folder.join("events.jsonl")).unwrap();
                std::thread::sleep(Duration::from_millis(1500));
            }
            let run_id = there.folder.file_name().unwrap();
            let mut command = Command::new(&path);
            command
                .args(["run".as_ref(), "--resume".as_ref(), run_id])
                .env("HOME", &desk.places.home)
                .env("CIRCUITRY_QUESTIONS_DIR", &desk.places.questions)
                .env_remove("OPENAI_API_KEY")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut again = Started(command.spawn().unwrap());
            assert!(wait_for("its end", || again.0.try_wait().unwrap()).success());
            page.wait("its end", |page| {
                page.status() == Some(RunStatus::Ended)
                    && page.status_of(&run) == Some(RunStatus::Ended)
            });
            assert_eq!(steps(&document), "one\nnow\n");
            assert_eq!(page.list.lines.len(), 1, "{:?}", page.list.lines);
        }
    }

    /// electricity takes the run over before it empties the file of the events, and `cof` after it.
    #[test]
    fn a_run_is_waited_for_that_has_taken_over_and_written_nothing_yet() {
        for (engine, _) in engines() {
            let desk = Desk::new();
            let document = ship(&desk);
            let mut page = desk.open();
            let run = start(&page, &document, engine);
            page.runs.show_list(true);
            page.wait_for_a_question();
            let there = asking(&desk);
            end(&there, libc::SIGKILL);
            page.wait_for_a_paused_question();
            let folder = desk.places.studio_state.join("runs").join(&run);
            let events = folder.join("events.jsonl");
            let begun = std::fs::read_to_string(&events).unwrap();
            let mut begun: serde_json::Value =
                serde_json::from_str(begun.lines().next().unwrap()).unwrap();

            // It has the arguments of the run before, and so the same files.
            let mut about = there.data.clone();
            about.shift_remove(&Value::from("run_id"));
            let mut next = QuestionsOfRun::new("f1a57000-run", about);
            next = next.within(desk.places.questions.clone());
            next.take_over(&asking(&desk)).unwrap();
            std::fs::File::create(&events).unwrap();
            // The Studio looks into the folder of the questions once in a second.
            std::thread::sleep(Duration::from_millis(2500));
            begun["run_id"] = "f1a57000-run".into();
            begun["pid"] = std::process::id().into();
            let ended = serde_json::json!({"ev": "run_end", "ts": begun["ts"], "ok": true});
            std::fs::write(&events, format!("{begun}\n{ended}\n")).unwrap();
            page.wait("its end", |page| {
                page.status_of(&run) == Some(RunStatus::Ended)
            });
            assert_eq!(page.list.lines.len(), 1, "{:?}", page.list.lines);
        }
    }

    /// A process that dies has no command line any more before it gives back the lock on its questions.
    /// A run that this Studio hasn't started itself is looked at in just that moment.
    #[test]
    fn a_run_that_dies_while_it_waits_is_paused_and_not_lost() {
        for ((engine, _), is_stopped) in engines().flat_map(|it| [(it.clone(), false), (it, true)])
        {
            let desk = Desk::new();
            let document = ship(&desk);
            let mut page = desk.open();
            let run = start(&page, &document, engine);
            page.wait_for_a_question();
            drop(page);
            let there = asking(&desk);
            end(&there, libc::SIGKILL);
            wait_for("its end", || asking(&desk).is_paused.then_some(()));
            let note = desk
                .places
                .studio_state
                .join("runs")
                .join(&run)
                .join("run.json");
            if is_stopped {
                let text = std::fs::read_to_string(&note).unwrap();
                let mut text: serde_json::Value = serde_json::from_str(&text).unwrap();
                text["stop_asked"] = true.into();
                std::fs::write(&note, text.to_string()).unwrap();
            }

            let mut lock = std::fs::OpenOptions::new();
            let lock = lock.read(true).write(true).open(there.folder.join("lock"));
            let lock = lock.unwrap();
            // SAFETY: a plain `flock` on a descriptor that is open.
            assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
            let mut page = desk.open();
            page.runs.show_list(true);
            // The Studio looks after its runs once in a second.
            std::thread::sleep(Duration::from_millis(1500));
            drop(lock);
            let ends = if is_stopped {
                RunStatus::Stopped
            } else {
                RunStatus::Paused
            };
            page.wait("what has become of it", |page| {
                page.status_of(&run) == Some(ends)
            });
            // What somebody has stopped isn't meant to go on.
            wait_for("what is left of it", || {
                let left = look_at_all_runs_in(&desk.places.questions).unwrap();
                (left.len() == usize::from(!is_stopped)).then_some(())
            });
        }
    }

    /// osi starts a run and goes on with one with the commands of its own engines.
    #[test]
    fn a_run_goes_on_from_osi_to_the_studio_and_the_other_way_round() {
        for (engine, path) in engines() {
            for signal in [libc::SIGKILL, libc::SIGTERM] {
                let desk = Desk::new();
                let document = ship(&desk);
                let osi = Osi::new(&desk, engine, &path, &document);
                let mut started = osi.start(|engine, spec| engine.command(spec).unwrap());
                let mut page = desk.open();
                page.runs.show_list(true);
                page.wait_for_a_question();
                end(&asking(&desk), signal);
                started.0.wait().unwrap();
                let line = page.wait_for_a_paused_question();
                let osis = line.run.clone().unwrap();
                page.wait("its line", |page| {
                    page.status_of(&osis) == Some(RunStatus::Paused)
                });
                let sent = page.runs.answer(&line.id, &[chosen(1)]).unwrap();
                let AnswerSent::GoesOn(next) = sent else {
                    panic!("{engine:?}: {sent:?}");
                };
                page.wait("its end", |page| {
                    page.status_of(&next) == Some(RunStatus::Ended)
                        && page.status_of(&osis).is_none()
                });
                assert_eq!(steps(&document), "one\nlater\n", "{engine:?}, {signal}");

                std::fs::remove_file(document.with_file_name("steps.txt")).unwrap();
                let run = start(&page, &document, engine);
                page.wait_for_a_question();
                let there = asking(&desk);
                end(&there, signal);
                let line = page.wait_for_a_paused_question();
                assert_eq!(line.run.as_ref(), Some(&run));
                let left = electricity_ask::folder::leave_answer(
                    &there.questions[0],
                    Value::from("now"),
                    "osi",
                );
                assert_eq!(left, Ok(electricity_ask::folder::Outcome::Waits));
                let run_id = there.folder.file_name().unwrap().to_string_lossy();
                // The Studio can be closed meanwhile.
                let mut page = (signal == libc::SIGKILL).then_some(page);
                let mut next = osi.start(|engine, spec| engine.go_on_command(&run_id, spec));
                assert!(wait_for("its end", || next.0.try_wait().unwrap()).success());
                let page = page.get_or_insert_with(|| desk.open());
                page.runs.show_list(true);
                page.wait("it went on", |page| {
                    page.status_of(&run) == Some(RunStatus::WentOn)
                });
                let mut lines = page.list.lines.iter();
                let line = lines.find(|line| line.id == run).unwrap();
                assert!(line.went_on_in.is_some());
                assert_eq!(steps(&document), "one\nnow\n", "{engine:?}, {signal}");
            }
        }
    }

    struct Osi<'a> {
        desk: &'a Desk,
        engine: Box<dyn Engine>,
        document: &'a Path,
    }

    impl<'a> Osi<'a> {
        fn new(desk: &'a Desk, engine: EngineName, path: &Path, document: &'a Path) -> Self {
            let binary = path.to_string_lossy();
            let engine: Box<dyn Engine> = match engine {
                EngineName::Electricity => Box::new(ElectricityEngine::detect(binary, None)),
                EngineName::Cof => Box::new(CofEngine::detect(binary, None)),
            };
            Osi {
                desk,
                engine,
                document,
            }
        }

        fn start(&self, command: impl FnOnce(&dyn Engine, &RunSpec) -> Command) -> Started {
            std::fs::write(self.document.with_file_name("config.json"), "{}").unwrap();
            let spec = RunSpec {
                orchestration: self.document.to_path_buf(),
                config: Some(self.document.with_file_name("config.json")),
                sets: Vec::new(),
                run_dir: tempfile::tempdir_in(self.desk.folder.path())
                    .unwrap()
                    .keep(),
                label: None,
                profile: None,
                state: None,
            };
            let mut command = command(&*self.engine, &spec);
            command
                .current_dir(self.document.parent().unwrap())
                .env("HOME", &self.desk.places.home)
                .env("CIRCUITRY_QUESTIONS_DIR", &self.desk.places.questions)
                .env_remove("OPENAI_API_KEY")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let child = Started(command.spawn().unwrap());
            let text = |path: PathBuf| path.to_string_lossy().into_owned();
            let run_id = || {
                let events = std::fs::read_to_string(spec.events_path()).ok()?;
                let first: serde_json::Value = serde_json::from_str(events.lines().next()?).ok()?;
                Some(first["run_id"].as_str()?.to_string())
            };
            let entry = RegistryEntry {
                run_id: wait_for("its id", run_id),
                orchestration: text(self.document.to_path_buf()),
                config: None,
                engine: self.engine.name().to_string(),
                pid: child.0.id(),
                launcher: "osi".to_string(),
                run_dir: text(spec.run_dir.clone()),
                events: text(spec.events_path()),
                live_state: text(spec.live_state_path()),
                started_at: timestamp(chrono::Utc::now()),
                end: None,
            };
            registry::write_entry(&self.desk.places.registry, &entry).unwrap();
            child
        }
    }

    /// `release.yml` uses `parts/person.yml` for each of two people, that one uses `sure.yml`, which
    /// asks and says only its answer, and the last question is in a library of the person's own.
    fn release(desk: &Desk) -> PathBuf {
        let project = desk.places.home.join("project");
        for folder in ["parts", "library"] {
            std::fs::create_dir_all(project.join(folder)).unwrap();
        }
        let ask = "{type: tool, name: NAME, provider: ask, params: {question: 'For {{input.who}}?', \
                   options: [now, later]}}";
        let library = serde_json::json!([{
            "type": "folder", "name": "mine", "path": project.join("library")
        }]);
        for (name, text) in [
            (
                "release.yml",
                format!(
                    "runtime: {{library: {{sources: {library}}}}}\n\
                     effects:\n\
                     - type: loop\n  \
                       name: each\n  \
                       each: {{in: input.people, as: person}}\n  \
                       body:\n  \
                       - {{type: use, name: part, path: parts/person.yml, inputs: {{who: '{{{{person}}}}'}}}}\n\
                     - {{type: use, name: last, ref: 'mine:end', inputs: {{who: all}}}}\n"
                ),
            ),
            (
                "parts/person.yml",
                "effects:\n\
                 - {type: yield, name: hello, template: 'Hello {{input.who}}'}\n\
                 - {type: use, name: gate, path: sure.yml, inputs: {who: '{{input.who}}'}}\n"
                    .to_string(),
            ),
            (
                "parts/sure.yml",
                format!(
                    "interface: {{outputs: {{value: '{{{{prime.sure.value}}}}'}}}}\n\
                     effects:\n\
                     - {}\n\
                     - type: if\n  \
                       name: when\n  \
                       if: {{mode: cel, expr: \"state.prime.sure.value == 'now'\"}}\n  \
                       then: [{{type: yield, name: sent, template: '{{{{prime.sure.value}}}}'}}]\n  \
                       else: [{{type: yield, name: kept, template: '{{{{input.who}}}}'}}]\n",
                    ask.replace("NAME", "sure")
                ),
            ),
            (
                "library/end.yml",
                format!(
                    "interface: {{outputs: {{value: '{{{{prime.all.value}}}}'}}}}\n\
                     effects:\n\
                     - {}\n\
                     - type: if\n  \
                       name: fine\n  \
                       if: {{mode: cel, expr: \"state.prime.all.value == 'now'\"}}\n  \
                       then: [{{type: yield, name: ship, template: a}}]\n  \
                       else: [{{type: yield, name: hold, template: b}}]\n",
                    ask.replace("NAME", "all")
                ),
            ),
        ] {
            std::fs::write(project.join(name), text).unwrap();
        }
        project.join("release.yml")
    }

    /// Each step in the drawing of the open run: its name, and its status in the last pass.
    fn drawn(page: &Page, run: &str) -> Vec<(String, Option<StepStatus>)> {
        fn all(steps: &[Step], view: &RunView, found: &mut Vec<(String, Option<StepStatus>)>) {
            for step in steps {
                let mut rows = view.steps.iter().rev();
                let row = rows.find(|row| row.step.as_ref() == Some(&step.document_path));
                let name = step.name.as_ref().unwrap().text.clone();
                found.push((name, row.map(|row| row.status)));
                all(&step.steps, view, found);
            }
        }
        let document = page.runs.document(run).unwrap().unwrap();
        let mut found = Vec::new();
        all(
            &document.outline.steps,
            page.view.as_ref().unwrap(),
            &mut found,
        );
        found
    }

    #[test]
    fn the_steps_of_used_documents_are_known_when_one_asks_after_a_restart_and_at_the_end() {
        use StepStatus::{Asks, Done, Skipped, Waiting};
        let with = |all: &[(&str, StepStatus)]| {
            let all = all.iter().map(|(name, it)| (name.to_string(), Some(*it)));
            all.collect::<Vec<_>>()
        };
        for (engine, _) in engines() {
            let desk = Desk::new();
            let document = release(&desk);
            let mut page = desk.open();
            let options = RunOptions {
                allow: page.runs.before_run(&document, None).unwrap().asks,
                engine: Some(engine),
                ..RunOptions::default()
            };
            let people = RunInput {
                name: "people".to_string(),
                value: r#"["Ann", "Bob"]"#.to_string(),
            };
            let run = page.runs.start(&document, None, &[people], &options);
            let run = run.unwrap();
            page.runs.open(&run).unwrap();
            let asks_at = |step: &'static str| {
                move |page: &Page| {
                    let view = page.view.as_ref();
                    let mut rows = view.into_iter().flat_map(|view| &view.steps);
                    let asks = rows.any(|row| row.id == step && row.status == Asks);
                    let mut lines = page.questions.questions.iter();
                    asks && lines.any(|line| line.step == step && line.paused.is_none())
                }
            };
            page.wait("Ann's", asks_at("prime.each.iter_0.part.gate.sure"));
            let ann = page.questions.questions[0].id.clone();
            let sent = page.runs.answer(&ann, &[chosen(0)]);
            assert_eq!(sent, Ok(AnswerSent::Taken));
            page.wait("Bob's", asks_at("prime.each.iter_1.part.gate.sure"));
            let asked = drawn(&page, &run);
            let waits = [("last", Waiting), ("all", Waiting), ("fine", Waiting)];
            assert_eq!(asked[8..11], with(&waits), "{engine:?}");
            let read = page.runs.step(&run, "prime.each.iter_1.part.hello");
            let read = read.unwrap().unwrap().reads;
            assert_eq!((&*read[0].reference, &*read[0].short), ("input.who", "Bob"));

            end(&asking(&desk), libc::SIGKILL);
            drop(page);
            let mut page = desk.open();
            let line = page.wait_for_a_paused_question();
            page.runs.open(&run).unwrap();
            page.wait("its view", |page| page.status() == Some(RunStatus::Paused));
            assert_eq!(drawn(&page, &run), asked, "{engine:?}");
            let sent = page.runs.answer(&line.id, &[chosen(1)]).unwrap();
            let AnswerSent::GoesOn(run) = sent else {
                panic!("{engine:?}: {sent:?}");
            };
            page.runs.open(&run).unwrap();
            page.wait("the last", asks_at("prime.last.all"));
            let last = page.questions.questions[0].id.clone();
            let sent = page.runs.answer(&last, &[chosen(0)]);
            assert_eq!(sent, Ok(AnswerSent::Taken));
            page.wait("its end", |page| page.status() == Some(RunStatus::Ended));
            // Only the earlier run knows what came of Ann's answer.
            let at_the_end = |page: &Page| {
                let mut drawn = drawn(page, &run);
                assert_eq!(drawn.remove(6), ("sent".to_string(), None));
                drawn
            };
            let ended = [
                ("each", Done),
                ("part", Done),
                ("hello", Done),
                ("gate", Done),
                ("sure", Done),
                ("when", Done),
                ("kept", Done),
                ("last", Done),
                ("all", Done),
                ("fine", Done),
                ("ship", Done),
                ("hold", Skipped),
            ];
            // What was left out is known once the engine has written its state, a moment after it has
            // told of the end.
            page.wait("the steps at the end", |page| {
                at_the_end(page) == with(&ended)
            });

            // A run starts from one only as long as the state has it, and else it is said where.
            let from = |step: &str| {
                let going_on = page.runs.before_go_on(&run, step, &GoOnWith::Nothing);
                let a_try = page.runs.before_try(&run, step, &TryWith::default());
                let (going_on, a_try) = (going_on.unwrap().cannot, a_try.unwrap().cannot);
                assert_eq!(going_on, a_try, "{engine:?}: {step}");
                going_on
            };
            assert_eq!(from("prime.each.iter_1.part.hello"), None, "{engine:?}");
            let cannot = from("prime.last.all").unwrap();
            assert_eq!(cannot.start_at.as_deref(), Some("prime.last"));
            assert!(cannot.text.contains("Start at last"), "{cannot:?}");

            // It is the run of these texts, whatever becomes of the files. Of a run that somebody
            // else started nobody has the texts.
            let its = desk.places.studio_state.join("runs").join(&run);
            // The engine tells the end of a run before it has written its state.
            wait_for("its state", || {
                let state = std::fs::read_to_string(its.join("state.json")).ok()?;
                serde_json::from_str::<serde_json::Value>(&state).ok()
            });
            let elsewhere = desk.folder.path().join("elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            for name in ["state.json", "events.jsonl"] {
                std::fs::copy(its.join(name), elsewhere.join(name)).unwrap();
            }
            drop(page);
            for becomes in ["another", "gone"] {
                for name in ["parts/person.yml", "parts/sure.yml", "library/end.yml"] {
                    let file = document.with_file_name(name);
                    let text = "effects: [{type: yield, name: new, template: x}]";
                    match becomes {
                        "gone" => std::fs::remove_file(file).unwrap(),
                        _ => std::fs::write(file, text).unwrap(),
                    }
                }
                let mut page = desk.open();
                page.runs.open(&run).unwrap();
                page.wait("its view", |page| page.view.is_some());
                assert_eq!(at_the_end(&page), with(&ended), "{engine:?}, {becomes}");
                let drawn = page.runs.document(&run).unwrap().unwrap();
                assert_eq!(drawn.left_out, [""; 0], "{engine:?}, {becomes}");

                let other = page.runs.choose_files(&elsewhere).unwrap();
                page.view = None;
                page.runs.open(&other).unwrap();
                page.wait("the other view", |page| page.view.is_some());
                let drawn = page.runs.document(&other).unwrap().unwrap();
                assert_eq!(
                    drawn.left_out,
                    ["mine:end", "parts/person.yml"],
                    "{becomes}"
                );
                let last = &drawn.outline.steps[1];
                assert!(last.uses.is_some() && last.steps.is_empty(), "{last:?}");
            }
        }
    }

    /// The page then shows it at the nearest step that the drawing has.
    #[test]
    fn a_question_in_a_text_that_no_document_has_is_one_of_the_run_all_the_same() {
        for (engine, _) in engines() {
            let desk = Desk::new();
            let document = desk.places.home.join("inline.yml");
            let inside = "effects: [{type: tool, name: sure, provider: ask, \
                          params: {question: Now?, options: [now, later]}}]";
            let text = format!("effects:\n- {{type: use, name: part, inline: {inside:?}}}\n");
            std::fs::write(&document, text).unwrap();
            let mut page = desk.open();
            let run = start(&page, &document, engine);
            page.runs.open(&run).unwrap();
            let row = |page: &Page, id: &str| {
                let view = page.view.as_ref()?;
                view.steps.iter().find(|row| row.id == id).cloned()
            };
            page.wait("its question", |page| {
                let row = row(page, "prime.part.sure");
                let id = row.and_then(|row| row.question?.id);
                id.is_some_and(|id| page.questions.questions.iter().any(|it| it.id == id))
            });
            let asks = row(&page, "prime.part.sure").unwrap();
            assert_eq!((asks.status, asks.step), (StepStatus::Asks, None));
            let around = row(&page, "prime.part").unwrap();
            assert_eq!(around.step.as_deref(), Some("effects[0]"));
            let id = asks.question.unwrap().id.unwrap();
            let sent = page.runs.answer(&id, &[chosen(0)]);
            assert_eq!(sent, Ok(AnswerSent::Taken));
            page.wait("its end", |page| page.status() == Some(RunStatus::Ended));
        }
    }
}
