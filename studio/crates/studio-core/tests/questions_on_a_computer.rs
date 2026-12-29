//! The questions of runs, found and answered as a person does it in the Studio. Most runs are played
//! by the test, through the library that both engines' files are made with. The ones that start a real
//! run need `STUDIO_TEST_ELECTRICITY=<its path>` or `STUDIO_TEST_COF=<its path>`, and do nothing
//! without it.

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
            ("PATH", &std::env::var_os("PATH").unwrap()),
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
