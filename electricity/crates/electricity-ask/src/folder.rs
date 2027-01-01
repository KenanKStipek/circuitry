//! The questions that wait for a person, as files that other programs answer
//! (`ask/folder.py`, which says what the files are and why they are written as
//! they are). Whatever one of the two writes, the other reads. Nothing is ever removed
//! that isn't of this format.
//!
//! A run asks through [`QuestionsOfRun`]. Whoever shows a question reads it with
//! [`waiting_runs`] and answers it with [`send`]. While a question is open, the state of
//! the run is there as well ([`KeptState`]), so one that has died can go on
//! ([`all_runs`]): the new run takes the folder over. A question that has its answer is put
//! away under a name with a dot, and removed once that state has the end of its step: a run
//! that dies in between has the answer still. A run that goes on uses an earlier question,
//! and its answer, only for a step that goes on itself ([`QuestionsOfRun::step_begins`]).
//! Until then nobody sees the question.

use crate::kept_state::{Beside, KeptState};
use crate::texts::one_line;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use electricity_json::WriteMode;
use electricity_platform::errors::strerror;
use electricity_platform::private_files::{
    Access, access, create_dir, private, replace, try_lock, try_share_lock, without_waiting,
};
use electricity_value::pycompat::is_py_printable;
use electricity_value::{CanBePutAside, Dict, IntValue, Value};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

/// Of the files here. A reader leaves those of a newer version alone.
pub const VERSION: i64 = 1;
/// How far ahead whoever is typing holds the countdown.
pub const HOLD: Duration = Duration::from_secs(5 * 60);
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// After that, a file that isn't whole stays so: whoever wrote it has died.
const WRITTEN_WITHIN: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);
/// How long the run that goes on with a paused one waits for its lock. Whoever lists the runs has
/// it for a moment, to see whether the run is there.
const LOOKED_AT: Duration = Duration::from_secs(1);
const MAX_FROM: usize = 40;

/// All that a run's folder has besides those of its questions. `run.json` goes last:
/// as long as it is there, somebody else removes what one that has died has left.
const FILES_OF_RUN: &[&str] = &["lock", STATE, "run.json"];
/// What another run goes on from.
pub(crate) const STATE: &str = "state.json";
/// A power cut leaves the others whole, or as they were.
const NOT_NEEDED_AFTER_A_RESTART: &[&str] = &["refused.json", "clock.json", "hold.json"];
/// For so long, whoever has sent an answer may still look what has become of it.
const IS_READ_WITHIN: Duration = Duration::from_secs(60);

/// Of an answer that says that nobody waits for one.
const OF_THE_RUN: &str = "run";
const WAS_CLOSED: &str = "the run doesn't wait for this answer any more";

/// Why the folder for questions can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderError(pub String);

impl std::fmt::Display for FolderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FolderError {}

/// Somebody else has taken the folder of a paused run over.
pub fn goes_on_already() -> FolderError {
    FolderError("Somebody else goes on with this run already.".to_string())
}

fn unusable(why: impl std::fmt::Display) -> FolderError {
    FolderError(format!("The folder for questions can't be used: {why}"))
}

fn unusable_at(folder: &Path) -> impl Fn(std::io::Error) -> FolderError {
    move |err| unusable(format!("{}: {}", strerror(&err), folder.display()))
}

/// Where the folders of all runs are.
///
/// # Errors
///
/// If the user has no folder of their own.
pub fn questions_dir() -> Result<PathBuf, FolderError> {
    let home = electricity_platform::paths::home().map(PathBuf::from);
    questions_dir_of(home.as_deref(), |name| std::env::var_os(name))
}

/// As [`questions_dir`], for a user with this *home* folder and these variables.
///
/// # Errors
///
/// As [`questions_dir`].
pub fn questions_dir_of(
    home: Option<&Path>,
    variable: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, FolderError> {
    let set = |name: &str| variable(name).filter(|value| !value.is_empty());
    if let Some(given) = set("CIRCUITRY_QUESTIONS_DIR") {
        let given = PathBuf::from(given);
        return std::path::absolute(&given).map_err(unusable_at(&given));
    }
    let state = set("XDG_STATE_HOME").map(PathBuf::from);
    let base = match state.filter(|path| path.is_absolute()) {
        Some(state) => state,
        None => home
            .map(|home| home.join(".local").join("state"))
            .ok_or_else(|| unusable("you have no home folder."))?,
    };
    Ok(base.join("circuitry").join("questions"))
}

pub fn timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Micros, false)
}

/// An `Err` unless *folder* is the user's own, and closed to others.
fn check_private(folder: &Path) -> Result<(), FolderError> {
    let found = folder.metadata().map_err(unusable_at(folder))?;
    let shown = folder.display();
    if !found.is_dir() {
        return Err(unusable(format!("{shown} isn't a folder.")));
    }
    match access(folder).map_err(unusable_at(folder))? {
        Access::OnlyTheUser => Ok(()),
        Access::OfAnotherUser => Err(unusable(format!(
            "{shown} belongs to another user. Set CIRCUITRY_QUESTIONS_DIR to a folder of your own."
        ))),
        Access::OpenToOthers => Err(unusable(format!(
            "Other users can open {shown}. Run: chmod 700 '{shown}'"
        ))),
    }
}

pub(crate) fn unlink(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// Whether it is one itself, and no link to one.
fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|found| found.is_dir())
}

fn name_of(path: &Path) -> &str {
    let name = path.file_name().and_then(|name| name.to_str());
    name.unwrap_or_default()
}

/// The number of a question, if *name* is that of its folder.
fn number_of(name: &str) -> Option<u64> {
    let is_one = !name.starts_with('0') && name.bytes().all(|byte| byte.is_ascii_digit());
    name.parse().ok().filter(|_| is_one)
}

/// The files with these *names* go, and those that were never finished, which have
/// the name that [`UnderAnotherName`] gives. The folder goes only if there was nothing
/// else in it.
fn remove(folder: &Path, names: &[&str]) {
    if !is_folder(folder) {
        return;
    }
    let is_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    for child in children(folder) {
        let random = name_of(&child).strip_prefix('.').unwrap_or_default();
        if random.len() == 16 && random.bytes().all(is_hex) {
            unlink(&child);
        }
    }
    for name in names {
        unlink(&folder.join(name));
    }
    let _ = std::fs::remove_dir(folder);
}

/// All that the folder of a *question* has, in the order in which it goes. As long as
/// somebody can see it, `question.json` goes first: without it, nobody waits for an answer.
/// Once it is put away, the answer does: one that is there without its question has come
/// too late, then, and isn't the one that counts ([`came_too_late`]).
fn files_of(question: &Path) -> [&'static str; 5] {
    let (first, second) = if is_put_away(name_of(question)) {
        ("answer.json", "question.json")
    } else {
        ("question.json", "answer.json")
    };
    [first, second, "refused.json", "clock.json", "hold.json"]
}

/// It is put away first. If the run is killed in between, or somebody answers just then,
/// nothing is left that looks like an open question and has only half of its files. What
/// somebody else has put there stays where it was.
pub(crate) fn remove_question(folder: &Path) {
    if !is_folder(folder) {
        return;
    }
    let away = put_away(folder);
    remove(&away, &files_of(&away));
    if away != folder && is_folder(&away) {
        let _ = std::fs::rename(&away, folder);
    }
}

/// In one step: nobody sees the question any more, or puts an answer into it. Gives the
/// place where it is then.
fn put_away(question: &Path) -> PathBuf {
    if is_put_away(name_of(question)) {
        return question.to_path_buf();
    }
    let away = question.with_file_name(format!(".{}", name_of(question)));
    match replace(question, &away) {
        Ok(()) => away,
        Err(_) => question.to_path_buf(),
    }
}

/// Whether *name* is that of a question which has its answer, or which nobody asks any
/// more.
fn is_put_away(name: &str) -> bool {
    name.strip_prefix('.').and_then(number_of).is_some()
}

/// For the folder of a run that has ended. It stays as long as somebody may look there
/// what has become of their answer: they remove it then.
fn remove_run(folder: &Path) {
    if !is_folder(folder) {
        return;
    }
    let mut asked = children(folder);
    asked.retain(|child| number_of(name_of(child)).is_some() || is_put_away(name_of(child)));
    let mut shown = asked.iter().filter(|it| !is_put_away(name_of(it)));
    if shown.any(|question| may_be_read(question)) {
        return;
    }
    for question in asked {
        remove_question(&question);
    }
    remove(folder, FILES_OF_RUN);
}

fn may_be_read(question: &Path) -> bool {
    let is_new = |name| {
        let changed = question.join(name).symlink_metadata()?.modified()?;
        std::io::Result::Ok(age_of(changed) < IS_READ_WITHIN)
    };
    let mut names = ["answer.json", "refused.json"].into_iter();
    is_folder(question) && names.any(|name| is_new(name).unwrap_or(false))
}

/// How far *at* is from now, whichever clock is ahead.
fn age_of(at: SystemTime) -> Duration {
    let since = SystemTime::now().duration_since(at);
    since.unwrap_or_else(|err| err.duration())
}

/// Fails with `AlreadyExists` if there is one, and leaves none that isn't whole. If
/// *lasts*, it is on the disk before it gets its name.
fn new_file(path: &Path, data: &[u8], lasts: bool) -> std::io::Result<()> {
    let mut file = private(OpenOptions::new().write(true).create_new(true)).open(path)?;
    let mut write = || {
        file.write_all(data)?;
        if lasts { file.sync_data() } else { Ok(()) }
    };
    write().inspect_err(|_| unlink(path))
}

/// A file that goes as soon as it has another name.
struct UnderAnotherName {
    path: PathBuf,
    text: String,
}

impl UnderAnotherName {
    fn write(folder: &Path, text: String, lasts: bool) -> std::io::Result<Self> {
        let random = std::hash::RandomState::new().build_hasher().finish();
        let path = folder.join(format!(".{random:016x}"));
        new_file(&path, text.as_bytes(), lasts)?;
        Ok(UnderAnotherName { path, text })
    }
}

impl Drop for UnderAnotherName {
    fn drop(&mut self) {
        unlink(&self.path);
    }
}

fn text_of_file(data: Dict) -> std::io::Result<String> {
    electricity_json::dumps(&Value::Dict(data), WriteMode::COMPACT)
        .map_err(|err| std::io::Error::other(err.to_string()))
}

fn put(folder: &Path, name: &str, data: Dict) -> std::io::Result<()> {
    put_text(folder, name, text_of_file(data)?)
}

/// In place in one step: a reader sees all of it, or what was there before.
pub(crate) fn put_text(folder: &Path, name: &str, text: String) -> std::io::Result<()> {
    let lasts = !NOT_NEEDED_AFTER_A_RESTART.contains(&name);
    let written = UnderAnotherName::write(folder, text, lasts)?;
    replace(&written.path, &folder.join(name))
}

/// Whether it is there now: false if another one was there before.
fn put_first(folder: &Path, name: &str, data: Dict) -> std::io::Result<bool> {
    let written = UnderAnotherName::write(folder, text_of_file(data)?, true)?;
    let to = folder.join(name);
    let is_there = |err: &std::io::Error| err.kind() == ErrorKind::AlreadyExists;
    match std::fs::hard_link(&written.path, &to) {
        Ok(()) => Ok(true),
        Err(err) if is_there(&err) => Ok(false),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(err),
        // A disk without hard links. Others may see half of this one.
        Err(_) => match new_file(&to, written.text.as_bytes(), true) {
            Ok(()) => Ok(true),
            Err(err) if is_there(&err) => Ok(false),
            Err(err) => Err(err),
        },
    }
}

enum Found {
    Nothing,
    /// It is there, and has nothing that can be read. *changed* is when it was
    /// last written, if that may still go on.
    Unread {
        why: String,
        changed: Option<SystemTime>,
    },
    File(Dict),
}

impl Found {
    fn unread(why: impl Into<String>) -> Self {
        Found::Unread {
            why: why.into(),
            changed: None,
        }
    }

    fn file(self) -> Option<Dict> {
        match self {
            Found::File(file) => Some(file),
            _ => None,
        }
    }
}

fn read(path: &Path) -> Found {
    let mut file = match without_waiting(OpenOptions::new().read(true)).open(path) {
        Ok(file) => file,
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Found::Nothing;
        }
        Err(_) if path.is_symlink() => return Found::unread("it is a link"),
        Err(err) => return Found::unread(format!("it can't be read: {}", strerror(&err))),
    };
    let found = match file.metadata() {
        Ok(found) if found.is_file() => found,
        // Windows opens the link itself.
        Ok(found) if found.is_symlink() => return Found::unread("it is a link"),
        _ => return Found::unread("it isn't a file"),
    };
    if found.len() > MAX_FILE_BYTES {
        return Found::unread("it is longer than 64 MiB");
    }
    let mut text = String::new();
    let data = match file.read_to_string(&mut text) {
        Ok(_) => electricity_json::loads(&text).ok(),
        Err(_) => None,
    };
    match &data {
        Some(Value::Dict(file)) => Found::File(file.clone()),
        Some(_) => Found::unread("it isn't a JSON object"),
        None => Found::Unread {
            why: "it isn't JSON".to_string(),
            changed: found.modified().ok(),
        },
    }
}

fn get<'a>(file: &'a Dict, key: &str) -> Option<&'a Value> {
    file.get(&Value::from(key))
}

pub(crate) fn int_of(file: &Dict, key: &str) -> Option<i64> {
    small_int(get(file, key)?)
}

pub(crate) fn small_int(value: &Value) -> Option<i64> {
    match value.as_int()? {
        IntValue::Small(number) => Some(*number),
        IntValue::Big(_) => None,
    }
}

fn text_of(file: &Dict, key: &str) -> String {
    let text = get(file, key).and_then(Value::as_str);
    text.unwrap_or_default().to_string()
}

fn dict<const N: usize>(entries: [(&str, Value); N]) -> Dict {
    let entries = entries.map(|(key, value)| (Value::from(key), value));
    Dict::from_iter(entries)
}

/// The number of a question in the folder of its run. It stays the same when another run
/// goes on with it, whose own id is in front of it then.
fn number_in(question_id: &str) -> &str {
    question_id.rsplit('/').next().unwrap_or(question_id)
}

/// The run's own hold on its folder, as long as this process lives.
fn lock(path: &Path) -> Result<File, FolderError> {
    let held = try_to_lock(path).map_err(unusable_at(path))?;
    held.ok_or_else(|| unusable(format!("another program holds {}.", path.display())))
}

/// None if another program holds it.
fn try_to_lock(path: &Path) -> std::io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    let options = options.read(true).write(true).create(true).truncate(false);
    let file = private(options).open(path)?;
    Ok(try_lock(&file)?.then_some(file))
}

/// Why the *folder* of a paused run isn't taken: a full disk, for example, is nobody who
/// was faster.
fn not_taken(folder: &Path, err: std::io::Error) -> FolderError {
    match has_gone(folder, &err) {
        true => goes_on_already(),
        false => unusable_at(folder)(err),
    }
}

fn lock_of_paused(folder: &Path) -> Result<File, FolderError> {
    let since = Instant::now();
    loop {
        let held = try_to_lock(&folder.join("lock")).map_err(|err| not_taken(folder, err))?;
        match held {
            Some(held) => return Ok(held),
            None if since.elapsed() >= LOOKED_AT => return Err(goes_on_already()),
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn is_held(path: &Path) -> bool {
    let mut options = OpenOptions::new();
    match without_waiting(options.read(true).write(true)).open(path) {
        Err(_) => false,
        // A disk without locks: it isn't known to be gone.
        Ok(file) => !try_share_lock(&file).unwrap_or(false),
    }
}

fn children(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten();
    entries.flatten().map(|entry| entry.path()).collect()
}

// --- The run -----------------------------------------------------------

/// The folder of one run, which is made for its first question.
#[derive(Debug)]
pub struct QuestionsOfRun {
    pub run_id: String,
    /// Where it is made, if not in [`questions_dir`].
    parent: Option<PathBuf>,
    /// What `run.json` has, besides what is known here.
    about: Dict,
    made: Option<(PathBuf, File)>,
    count: u64,
    /// The state of the run, which is there as long as a question is open.
    kept: Option<Rc<KeptState>>,
    /// The questions of the run that this one goes on with, by the paths of their steps.
    earlier: Vec<(String, WaitingQuestion)>,
    /// Those of the steps that have gone on since.
    of_its_step: Vec<(String, WaitingQuestion)>,
}

impl QuestionsOfRun {
    pub fn new(run_id: impl Into<String>, about: Dict) -> Self {
        QuestionsOfRun {
            run_id: run_id.into(),
            parent: None,
            about,
            made: None,
            count: 0,
            kept: None,
            earlier: Vec::new(),
            of_its_step: Vec::new(),
        }
    }

    /// So that the run can go on after a restart.
    pub fn with_state(mut self, kept: Option<Rc<KeptState>>) -> Self {
        self.kept = kept;
        self
    }

    /// Goes on with *paused*: its folder is that of this run from now on, with the
    /// questions in it.
    ///
    /// # Errors
    ///
    /// If somebody was faster, or why the folder can't be used.
    pub fn take_over(&mut self, paused: &WaitingRun) -> Result<(), FolderError> {
        let folder = &paused.folder;
        let own = folder.with_file_name(&self.run_id);
        let failed = |err| not_taken(folder, err);
        let mut held = lock_of_paused(folder)?;
        if !paused.can_go_on() {
            return Err(goes_on_already());
        }
        let mut about = self.run_json();
        // Before the folder has its new name: this says whose it is until then.
        about.insert(Value::from("continues"), Value::from(name_of(folder)));
        put(folder, "run.json", about).map_err(failed)?;
        if cfg!(windows) {
            // No folder in which a file is open is renamed there.
            drop(held);
            replace(folder, &own).map_err(failed)?;
            held = lock_of_paused(&own)?;
        } else {
            std::fs::rename(folder, &own).map_err(failed)?;
        }
        // Also those that are closed, and only there for whoever has sent an answer.
        let numbers = children(&own);
        let numbers = numbers.iter().filter_map(|child| {
            let name = name_of(child);
            number_of(name.strip_prefix('.').unwrap_or(name))
        });
        self.count = numbers.max().unwrap_or(0);
        self.earlier = self.left_in(&own).map_err(unusable_at(&own))?;
        if let Some(kept) = &self.kept {
            kept.keep_until_the_end(&own);
        }
        self.made = Some((own, held));
        Ok(())
    }

    /// The questions that wait for their steps to begin, by the paths of these. The passes of
    /// a loop without a name can have several at one path. One that was answered, and whose
    /// step has ended, goes: the run before this one has died before it could remove it. So
    /// does what isn't a whole question: that run has died while it made or removed it.
    fn left_in(&self, own: &Path) -> std::io::Result<Vec<(String, WaitingQuestion)>> {
        let mut left: Vec<(String, WaitingQuestion)> = Vec::new();
        let kept = self.kept.as_ref();
        for question in questions_in(own, true).into_iter().chain(answered_in(own)) {
            let path = text_of(&question.data, "path");
            if question.is_answered() && kept.is_some_and(|it| it.has_the_end_of(&question)) {
                remove_question(&question.folder);
            } else {
                left.push((path, put_back(question)?));
            }
        }
        for child in children(own) {
            let name = name_of(&child);
            let is_of_a_question = number_of(name.strip_prefix('.').unwrap_or(name)).is_some();
            if is_of_a_question && left.iter().all(|(_, whole)| whole.folder != child) {
                remove_question(&child);
            }
        }
        Ok(left)
    }

    /// The step at *path* begins. Only if it *goes_on* where the run before this one left
    /// it, the question that it had open then counts for it. *asked* is the id of that, if
    /// the state had it already. Gives those that count for no step any more: whoever has
    /// answered them has seen something else.
    pub fn step_begins(
        &mut self,
        path: &str,
        goes_on: bool,
        asked: Option<&str>,
    ) -> Vec<WaitingQuestion> {
        let mut here = Vec::new();
        for left in [&mut self.earlier, &mut self.of_its_step] {
            let (own, others) = std::mem::take(left)
                .into_iter()
                .partition(|(other, _)| other == path);
            *left = others;
            let own: Vec<(String, WaitingQuestion)> = own;
            here.extend(own.into_iter().map(|(_, question)| question));
        }
        let is_the_one = |question: &WaitingQuestion| {
            asked.is_none_or(|asked| number_in(&text_of(&question.data, "id")) == number_in(asked))
        };
        let mut own = (0..here.len()).filter(|at| goes_on && is_the_one(&here[*at]));
        if let (Some(at), None) = (own.next(), own.next()) {
            let question = here.remove(at);
            self.of_its_step.push((path.to_string(), question));
        }
        here
    }

    /// The step at *path* has its answer from elsewhere.
    pub fn needs_no_person(&mut self, path: &str) {
        self.of_its_step.retain(|(other, question)| {
            if other == path {
                remove_question(&question.folder);
            }
            other != path
        });
    }

    /// Whether somebody has answered the question at *path* while no run was there.
    pub fn has_answer(&self, path: &str, form: &Value) -> bool {
        let earlier = self.of_its_step.iter().find(|(other, _)| other == path);
        earlier.is_some_and(|(_, earlier)| {
            earlier.is_answered() && get(&earlier.data, "form") == Some(form)
        })
    }

    /// In the folder *parent* instead of [`questions_dir`].
    pub fn within(mut self, parent: PathBuf) -> Self {
        self.parent = Some(parent);
        self
    }

    /// For a question that is about to be asked: the state of the run is beside it, as
    /// far as that is possible, until what this gives is dropped.
    ///
    /// # Errors
    ///
    /// Why the folder can't be used.
    pub(crate) fn keep_state(&mut self) -> Result<Option<Beside>, FolderError> {
        let run = self.its_folder()?;
        Ok(self.kept.as_ref().map(|kept| kept.open_question(&run)))
    }

    fn its_folder(&mut self) -> Result<PathBuf, FolderError> {
        match &self.made {
            Some((run, _)) => Ok(run.clone()),
            None => self.make(),
        }
    }

    /// *question* is what `question.json` has, besides its version and id.
    ///
    /// # Errors
    ///
    /// Why the folder can't be used.
    pub fn ask(&mut self, question: Dict) -> Result<OpenQuestion, FolderError> {
        let run = self.its_folder()?;
        let mut question = question;
        let opened = match self.ask_again(&mut question) {
            Ok(None) => {
                self.count += 1;
                let folder = run.join(self.count.to_string());
                create_dir(&folder).and_then(|()| self.open(folder, question, None))
            }
            Ok(Some(opened)) => Ok(opened),
            Err(err) => Err(err),
        };
        opened.map_err(unusable_at(&run))
    }

    fn open(
        &self,
        folder: PathBuf,
        question: Dict,
        remaining: Option<Duration>,
    ) -> std::io::Result<OpenQuestion> {
        let id = format!("{}/{}", self.run_id, name_of(&folder));
        let mut data = dict([
            ("v", Value::from(VERSION)),
            ("id", Value::from(id.as_str())),
        ]);
        data.extend(question);
        put(&folder, "question.json", data.clone())?;
        Ok(OpenQuestion {
            folder,
            id,
            data,
            remaining,
            outliving: None,
            is_open: true,
        })
    }

    /// The question that the run before this one had open at the same step, if that goes on.
    /// If the form is another one now, that one goes, and its answer is only filled in.
    fn ask_again(&mut self, question: &mut Dict) -> std::io::Result<Option<OpenQuestion>> {
        let path = text_of(question, "path");
        let mut own = self.of_its_step.iter();
        let Some(at) = own.position(|(other, _)| *other == path) else {
            return Ok(None);
        };
        let (_, earlier) = self.of_its_step.remove(at);
        let folder = &earlier.folder;
        let mut filled_in = get(&earlier.data, "filled_in").cloned();
        let is_the_same = get(question, "form") == get(&earlier.data, "form");
        if !is_the_same {
            if let Found::File(sent) = read(&folder.join("answer.json")) {
                filled_in = get(&sent, "answer").cloned();
            }
        }
        if let Some(filled_in) = filled_in.filter(|it| !it.is_none()) {
            question.insert(Value::from("filled_in"), filled_in);
        }
        if !is_the_same {
            // In one step: nobody answers it any more, and no answer to it is one to this.
            remove_question(&put_away(folder));
            return Ok(None);
        }
        if let Some(asked_at) = get(&earlier.data, "asked_at") {
            question.insert(Value::from("asked_at"), asked_at.clone());
        }
        let left = earlier.remaining().map(|(left, _)| left);
        for name in ["hold.json", "refused.json"] {
            unlink(&folder.join(name));
        }
        let question = std::mem::take(question);
        self.open(folder.clone(), question, left).map(Some)
    }

    fn run_json(&self) -> Dict {
        let mut about = dict([
            ("v", Value::from(VERSION)),
            ("run_id", Value::from(self.run_id.as_str())),
        ]);
        about.extend(self.about.clone());
        about.insert(
            Value::from("pid"),
            Value::from(i64::from(std::process::id())),
        );
        about
    }

    fn make(&mut self) -> Result<PathBuf, FolderError> {
        let parent = self.parent.clone().map_or_else(questions_dir, Ok)?;
        let around = parent.parent().unwrap_or(&parent);
        std::fs::create_dir_all(around).map_err(unusable_at(&parent))?;
        match create_dir(&parent) {
            Err(err) if err.kind() != ErrorKind::AlreadyExists => {
                return Err(unusable_at(&parent)(err));
            }
            _ => check_private(&parent)?,
        }
        waiting_runs_in(&parent)?; // Which removes what others have left.
        let folder = parent.join(&self.run_id);
        create_dir(&folder).map_err(unusable_at(&parent))?;
        let about = self.run_json();
        let made = lock(&folder.join("lock")).and_then(|lock| {
            // After the lock: a run that has this file, and doesn't hold its lock, is gone.
            put(&folder, "run.json", about).map_err(unusable_at(&parent))?;
            Ok(lock)
        });
        match made {
            Ok(lock) => {
                self.made = Some((folder.clone(), lock));
                Ok(folder)
            }
            Err(err) => {
                remove_run(&folder);
                Err(err)
            }
        }
    }
}

/// The folder goes, unless somebody has yet to read why their answer wasn't
/// taken: they remove it.
impl Drop for QuestionsOfRun {
    fn drop(&mut self) {
        if let Some((folder, lock)) = self.made.take() {
            // Before the lock: without its state, nobody takes the run for a paused one.
            if let Some(kept) = &self.kept {
                kept.close();
            }
            for (_, question) in self.earlier.iter().chain(&self.of_its_step) {
                remove_question(&question.folder);
            }
            // In this order: whoever has read it removes it, and then looks for the lock.
            drop(lock);
            remove_run(&folder);
        }
    }
}

/// An answer that somebody has sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub given: Value,
    pub source: String,
    pub at: String,
    /// Why it can't be read.
    pub unread: Option<String>,
}

impl Sent {
    fn new(given: Value, source: &str) -> Self {
        Sent {
            given,
            source: source.to_string(),
            at: timestamp(Utc::now()),
            unread: None,
        }
    }

    fn unread(why: String) -> Self {
        Sent {
            given: Value::None,
            source: String::new(),
            at: String::new(),
            unread: Some(why),
        }
    }

    fn as_file(&self) -> Dict {
        dict([
            ("v", Value::from(VERSION)),
            ("answer", self.given.clone()),
            ("from", Value::from(self.source.as_str())),
            ("at", Value::from(self.at.as_str())),
        ])
    }

    fn is_in(&self, file: &Dict) -> bool {
        let has = |key: &str, text: &str| get(file, key).and_then(Value::as_str) == Some(text);
        has("from", &self.source) && has("at", &self.at)
    }
}

/// A question of this run. If it is dropped, nobody waits for it any more:
/// whoever has sent an answer in this moment reads that it wasn't taken.
#[derive(Debug)]
pub struct OpenQuestion {
    pub folder: PathBuf,
    pub id: String,
    /// What `question.json` has.
    pub data: Dict,
    /// What the run before this one had left of the countdown.
    pub remaining: Option<Duration>,
    /// Until it closes: whoever has it knows that a shutdown puts the run aside.
    pub outliving: Option<CanBePutAside>,
    is_open: bool,
}

impl OpenQuestion {
    /// False if somebody has removed its folder.
    pub fn is_there(&self) -> bool {
        self.folder.join("question.json").exists()
    }

    /// The answer that is there. It has to be taken or refused.
    pub fn answer(&self) -> Option<Sent> {
        let file = match read(&self.folder.join("answer.json")) {
            Found::Nothing => return None,
            Found::File(file) => file,
            Found::Unread { why, changed } => {
                let is_being_written = changed.is_some_and(|at| age_of(at) < WRITTEN_WITHIN);
                return (!is_being_written).then(|| Sent::unread(why));
            }
        };
        let source = text_of(&file, "from");
        let version = get(&file, "v").cloned().unwrap_or(Value::None);
        let unread = if version != Value::from(VERSION) {
            let version = electricity_json::dumps(&version, WriteMode::COMPACT);
            let version = version.unwrap_or_default();
            Some(format!(
                "it is of version {version}, and this run reads version {VERSION}"
            ))
        } else if get(&file, "answer").is_none() {
            Some("it has no 'answer'".to_string())
        } else if source.is_empty()
            || source.chars().count() > MAX_FROM
            || !source.chars().all(is_py_printable)
        {
            Some("its 'from' has to say where it comes from".to_string())
        } else {
            None
        };
        Some(Sent {
            given: get(&file, "answer").cloned().unwrap_or(Value::None),
            source,
            at: text_of(&file, "at"),
            unread,
        })
    }

    /// An answer of the run's own, from its terminal or its countdown. False if
    /// there is one already.
    ///
    /// # Errors
    ///
    /// If the file can't be written.
    pub fn send(&self, answer: Value, source: &str) -> std::io::Result<bool> {
        put_first(
            &self.folder,
            "answer.json",
            Sent::new(answer, source).as_file(),
        )
    }

    /// The question stays open.
    ///
    /// # Errors
    ///
    /// If the file can't be written.
    pub fn refuse(&self, sent: &Sent, errors: Vec<String>) -> std::io::Result<()> {
        let mut file = sent.as_file();
        let errors = errors.into_iter().map(Value::Str).collect();
        file.insert(Value::from("errors"), Value::List(errors));
        put(&self.folder, "refused.json", file)?;
        unlink(&self.folder.join("answer.json"));
        Ok(())
    }

    /// The question goes, and with it the answer, which counts.
    pub fn take(&mut self) {
        remove_question(&self.put_away().folder);
    }

    /// Nobody sees the question any more, and it has its answer still: for
    /// [`Beside::goes_with_its_end`].
    pub(crate) fn put_away(&mut self) -> WaitingQuestion {
        self.outliving = None;
        self.is_open = false;
        WaitingQuestion {
            folder: put_away(&self.folder),
            data: self.data.clone(),
            is_paused: false,
        }
    }

    fn close(&mut self) -> std::io::Result<()> {
        self.outliving = None;
        if self.send(Value::None, OF_THE_RUN)? {
            self.take();
            return Ok(());
        }
        let nobody = || Sent {
            unread: None,
            ..Sent::unread(String::new())
        };
        let sent = self.answer().unwrap_or_else(nobody);
        // First: whoever reads why their answer wasn't taken removes what is left of a
        // question that has gone, and nothing of one that is still open.
        unlink(&self.folder.join("question.json"));
        self.refuse(&sent, vec![WAS_CLOSED.to_string()])?;
        self.is_open = false;
        Ok(())
    }

    /// What a file here that can't be written means.
    pub(crate) fn unusable(&self, err: std::io::Error) -> FolderError {
        unusable_at(&self.folder)(err)
    }

    /// # Errors
    ///
    /// If the file can't be written.
    pub fn write_clock(&self, remaining_ms: i64, stands: bool) -> std::io::Result<()> {
        let clock = dict([
            ("remaining_ms", Value::from(remaining_ms)),
            ("at", Value::Str(timestamp(Utc::now()))),
            ("stands", Value::Bool(stands)),
        ]);
        put(&self.folder, "clock.json", clock)
    }

    /// If somebody is typing an answer.
    pub fn is_held(&self) -> bool {
        let found = read(&self.folder.join("hold.json")).file();
        let Some(until) = found.and_then(|file| moment(&file, "until")) else {
            return false;
        };
        let ahead = until - Utc::now();
        // One further ahead is of a clock that was set back.
        let most = TimeDelta::from_std(HOLD).unwrap_or_default() + TimeDelta::minutes(1);
        TimeDelta::zero() < ahead && ahead <= most
    }
}

impl Drop for OpenQuestion {
    fn drop(&mut self) {
        if self.is_open && self.close().is_err() {
            self.take();
        }
    }
}

fn moment(file: &Dict, key: &str) -> Option<DateTime<Utc>> {
    let at = DateTime::parse_from_rfc3339(get(file, key)?.as_str()?).ok()?;
    Some(at.to_utc())
}

// --- Whoever answers ---------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingQuestion {
    pub folder: PathBuf,
    /// What `question.json` has.
    pub data: Dict,
    /// Whether its run isn't there, so that nobody takes an answer yet.
    pub is_paused: bool,
}

impl WaitingQuestion {
    pub fn is_answered(&self) -> bool {
        self.folder.join("answer.json").symlink_metadata().is_ok()
    }

    pub fn is_of_a_newer_version(&self) -> bool {
        !is_known(&self.data)
    }

    /// How long the countdown still takes, and if it stands, as it does while no run is
    /// there. None without one.
    pub fn remaining(&self) -> Option<(Duration, bool)> {
        let clock = self.clock()?;
        let stands = clock.stands || self.is_paused;
        let passed = match stands {
            true => 0,
            false => (Utc::now() - clock.at).num_milliseconds().max(0),
        };
        let left = clock.remaining_ms.saturating_sub(passed);
        let left = u64::try_from(left).unwrap_or(0);
        Some((Duration::from_millis(left), stands))
    }

    /// What its run wrote last of the countdown.
    pub fn clock(&self) -> Option<Clock> {
        let clock = read(&self.folder.join("clock.json")).file()?;
        Some(Clock {
            remaining_ms: int_of(&clock, "remaining_ms")?,
            at: moment(&clock, "at")?,
            stands: get(&clock, "stands").and_then(Value::as_bool) == Some(true),
        })
    }

    /// Where the answer comes from that its run looks at just now, if there is one.
    pub fn answered_from(&self) -> Option<String> {
        let answer = read(&self.folder.join("answer.json")).file()?;
        Some(one_line(get(&answer, "from")?.as_str()?))
    }
}

/// The countdown as it was at a moment. It stays the same until something about it is
/// different: [`WaitingQuestion::remaining`] works out what is left now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub remaining_ms: i64,
    pub at: DateTime<Utc>,
    pub stands: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingRun {
    pub folder: PathBuf,
    /// What `run.json` has.
    pub data: Dict,
    pub questions: Vec<WaitingQuestion>,
    /// Whether it isn't there, and can go on.
    pub is_paused: bool,
}

impl WaitingRun {
    pub fn is_there(&self) -> bool {
        is_held(&self.folder.join("lock"))
    }

    /// If it isn't there any more: whether another one can go on with what it has left, as
    /// its files are now.
    fn can_go_on(&self) -> bool {
        let about = read(&self.folder.join("run.json")).file();
        about.is_some_and(|about| can_go_on(&self.folder, &about))
    }
}

fn is_known(data: &Dict) -> bool {
    int_of(data, "v") == Some(VERSION)
}

/// Whether a run that isn't there any more has left all that another one needs. One that
/// a step of a run had started goes with that run.
fn can_go_on(folder: &Path, about: &Dict) -> bool {
    is_known(about)
        && get(about, "within").is_none()
        && folder.join(STATE).is_file()
        // A run that has gone on already mustn't do again what it did since.
        && (get(about, "continues").is_some()
            || !questions_in(folder, true).is_empty()
            || !answered_in(folder).is_empty())
}

fn questions_in(run: &Path, is_paused: bool) -> Vec<WaitingQuestion> {
    let mut numbered: Vec<(u64, PathBuf)> = children(run)
        .into_iter()
        .filter(|child| is_folder(child))
        .filter_map(|child| Some((number_of(name_of(&child))?, child)))
        .collect();
    numbered.sort();
    let question = |(_, folder): (u64, PathBuf)| {
        let data = read(&folder.join("question.json")).file()?;
        Some(WaitingQuestion {
            folder,
            data,
            is_paused,
        })
    };
    numbered.into_iter().filter_map(question).collect()
}

/// The questions that were put away with their answers, and not removed: the run has died
/// before it had saved the end of their steps, or just then.
fn answered_in(run: &Path) -> Vec<WaitingQuestion> {
    let question = |folder: PathBuf| {
        if !is_put_away(name_of(&folder)) || !is_folder(&folder) {
            return None;
        }
        let data = read(&folder.join("question.json")).file()?;
        let sent = read(&folder.join("answer.json")).file()?;
        let is_paused = true;
        (text_of(&sent, "from") != OF_THE_RUN).then_some(WaitingQuestion {
            folder,
            data,
            is_paused,
        })
    };
    children(run).into_iter().filter_map(question).collect()
}

fn put_back(mut question: WaitingQuestion) -> std::io::Result<WaitingQuestion> {
    if let Some(number) = name_of(&question.folder).strip_prefix('.') {
        let folder = question.folder.with_file_name(number);
        replace(&question.folder, &folder)?;
        question.folder = folder;
    }
    Ok(question)
}

/// The runs that are there and have a question open, the oldest first. The folder of
/// one that isn't there any more is removed, unless it can go on or is of another
/// version. What isn't the folder of a run is left alone.
///
/// # Errors
///
/// Why the folder can't be used.
pub fn waiting_runs() -> Result<Vec<WaitingRun>, FolderError> {
    waiting_runs_in(&questions_dir()?)
}

/// As [`waiting_runs`], in the folder *parent*.
///
/// # Errors
///
/// Why the folder can't be used.
pub fn waiting_runs_in(parent: &Path) -> Result<Vec<WaitingRun>, FolderError> {
    let mut runs = all_runs_in(parent)?;
    runs.retain(|run| !run.is_paused);
    Ok(runs)
}

/// These, and the paused ones: they have died while a question was open, or after they had
/// gone on once, and can go on.
///
/// # Errors
///
/// Why the folder can't be used.
pub fn all_runs() -> Result<Vec<WaitingRun>, FolderError> {
    all_runs_in(&questions_dir()?)
}

/// As [`all_runs`], in the folder *parent*.
///
/// # Errors
///
/// Why the folder can't be used.
pub fn all_runs_in(parent: &Path) -> Result<Vec<WaitingRun>, FolderError> {
    runs_in(parent, remove_run)
}

/// As [`all_runs_in`], for whoever only shows them: nothing is removed.
///
/// # Errors
///
/// Why the folder can't be used.
pub fn look_at_all_runs_in(parent: &Path) -> Result<Vec<WaitingRun>, FolderError> {
    runs_in(parent, |_| {})
}

/// Whether the run *run_id* has the lock on its folder, as it has until it is gone. On a disk without
/// locks that isn't known, and then it is so.
pub fn has_its_lock(parent: &Path, run_id: &str) -> bool {
    is_held(&parent.join(run_id).join("lock"))
}

/// What the run has said of itself that goes on with the run *run_id*, or has begun to:
/// its `run.json`, as long as it is there.
pub fn went_on_in(parent: &Path, run_id: &str) -> Option<Dict> {
    let old = Value::from(run_id);
    children(parent).into_iter().find_map(|folder| {
        let about = is_folder(&folder).then(|| read(&folder.join("run.json")).file())??;
        let is_it = get(&about, "continues") == Some(&old)
            && get(&about, "run_id") == Some(&Value::from(name_of(&folder)));
        is_it.then_some(about)
    })
}

/// As [`waiting_runs_in`], for whoever only shows them: nothing is removed.
///
/// # Errors
///
/// Why the folder can't be used.
pub fn look_at_runs_in(parent: &Path) -> Result<Vec<WaitingRun>, FolderError> {
    let mut runs = look_at_all_runs_in(parent)?;
    runs.retain(|run| !run.is_paused);
    Ok(runs)
}

fn runs_in(parent: &Path, has_gone: impl Fn(&Path)) -> Result<Vec<WaitingRun>, FolderError> {
    if !parent.try_exists().map_err(unusable_at(parent))? {
        return Ok(Vec::new());
    }
    check_private(parent)?;
    let mut runs = Vec::new();
    for folder in children(parent) {
        let about = is_folder(&folder).then(|| read(&folder.join("run.json")).file());
        let Some(mut data) = about.flatten() else {
            continue;
        };
        let own = Value::from(name_of(&folder));
        let asks_as = format!("{}/", text_of(&data, "run_id"));
        if !["run_id", "continues"]
            .map(|key| get(&data, key))
            .contains(&Some(&own))
        {
            continue;
        }
        // Its new name, if another run has died while it took the folder over.
        data.insert(Value::from("run_id"), own);
        let mut run = WaitingRun {
            is_paused: !is_held(&folder.join("lock")),
            folder,
            data,
            questions: Vec::new(),
        };
        if run.is_paused && !can_go_on(&run.folder, &run.data) {
            if is_known(&run.data) && !run.is_there() {
                has_gone(&run.folder);
            }
            continue;
        }
        run.questions = questions_in(&run.folder, run.is_paused);
        if !run.is_paused && get(&run.data, "continues").is_some() {
            // The others are of the run before it. It isn't known yet if a step asks them again.
            let is_asked_now = |it: &WaitingQuestion| text_of(&it.data, "id").starts_with(&asks_as);
            run.questions.retain(is_asked_now);
        }
        if run.is_paused || !run.questions.is_empty() {
            runs.push(run);
        }
    }
    runs.sort_by_key(|run| (text_of(&run.data, "started_at"), run.folder.clone()));
    Ok(runs)
}

/// What became of an answer that was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Taken,
    Refused(Vec<String>),
    /// Somebody else was faster.
    Another,
    /// The run has ended without taking it.
    Gone,
    /// The run hasn't looked at it yet.
    Waits,
}

/// Whether a file couldn't be written because the *folder* isn't there any more.
/// macOS says "Invalid argument" of one that goes at the same moment.
fn has_gone(folder: &Path, err: &std::io::Error) -> bool {
    let is_not_there = |err: &std::io::Error| err.kind() == ErrorKind::NotFound;
    is_not_there(err)
        || err.kind() == ErrorKind::NotADirectory
        || std::fs::symlink_metadata(folder).is_err_and(|err| is_not_there(&err))
}

/// Whether the answer in the way is one that its run has refused: it says so first
/// and then clears the answer away, and the question is open again.
fn has_been_refused(folder: &Path) -> bool {
    let there = match read(&folder.join("answer.json")) {
        Found::Nothing => return true,
        found => found.file(),
    };
    let refused = read(&folder.join("refused.json")).file();
    let (Some(there), Some(refused)) = (there, refused) else {
        return false;
    };
    ["from", "at"].map(|key| get(&there, key)) == ["from", "at"].map(|key| get(&refused, key))
}

/// Whether *sent* is the answer that a question refused when it closed. If not, somebody
/// else has yet to read there why theirs wasn't taken.
fn was_the_last(folder: &Path, sent: &Sent) -> bool {
    // In this order: the other one is in `refused.json` before it isn't in `answer.json`.
    let is_alone = match read(&folder.join("answer.json")) {
        Found::Nothing => true,
        Found::File(there) => sent.is_in(&there),
        Found::Unread { .. } => false,
    };
    let refused = read(&folder.join("refused.json")).file();
    is_alone && refused.is_some_and(|refused| sent.is_in(&refused))
}

/// Whether another answer had been taken when *sent* got there, which was never seen in
/// *folder*: the system had found that before it was put away, and so *sent* is in there,
/// without the question.
fn came_too_late(folder: &Path, sent: &Sent, wait: impl FnOnce()) -> bool {
    let away = folder.with_file_name(format!(".{}", name_of(folder)));
    let (answer, asked) = (away.join("answer.json"), away.join("question.json"));
    let is_there = |file: &Path| file.symlink_metadata().is_ok();
    let is_left_over = || is_there(&answer) && !is_there(&asked);
    if !is_left_over() {
        return false;
    }
    // A run of 0.5.0 or earlier removes the one that counts right after its question, so that
    // can look so for a moment. It isn't opened until that is over, as in `cof`.
    wait();
    let is_late = is_left_over() && read(&answer).file().is_some_and(|it| sent.is_in(&it));
    if is_late {
        remove_question(&away);
    }
    is_late
}

/// Answers *question*, and waits, at most as long as *wait*, until its run has
/// looked at the answer. It blocks the thread.
///
/// # Errors
///
/// If the answer can't be written.
pub fn send(
    run: &WaitingRun,
    question: &WaitingQuestion,
    answer: Value,
    source: &str,
    wait: Duration,
) -> Result<Outcome, FolderError> {
    if question.is_of_a_newer_version() || !is_known(&run.data) {
        return Err(of_a_newer_version());
    }
    let sent = Sent::new(answer, source);
    let deadline = Instant::now() + wait;
    loop {
        match put_first(&question.folder, "answer.json", sent.as_file()) {
            Ok(true) => break,
            Ok(false) if has_been_refused(&question.folder) && Instant::now() < deadline => {
                if !run.is_there() {
                    return Ok(Outcome::Gone);
                }
                std::thread::sleep(POLL);
            }
            Ok(false) => return Ok(Outcome::Another),
            Err(err) if has_gone(&question.folder, &err) => {
                return Ok(match run.is_there() {
                    true => Outcome::Another,
                    false => Outcome::Gone,
                });
            }
            Err(err) => return Err(unusable_at(&question.folder)(err)),
        }
    }
    let is_in =
        |name: &str| Some(read(&question.folder.join(name)).file()?).filter(|it| sent.is_in(it));
    let mut is_in_time = false;
    loop {
        let was_there = run.is_there();
        // In this order: a refused answer is in `refused.json` before it isn't in
        // `answer.json` any more, and a question that has gone has taken it. One that
        // closes goes before it refuses the answer that is there.
        let is_waiting = is_in("answer.json").is_some();
        is_in_time |= is_waiting;
        let refused = is_in("refused.json");
        let is_open = question.folder.join("question.json").exists();
        if let Some(refused) = refused {
            if !is_open && was_the_last(&question.folder, &sent) {
                remove_question(&question.folder);
                // One that was killed may have another question, and goes on with that.
                if !run.is_there() && !run.can_go_on() {
                    remove_run(&run.folder);
                }
            }
            let errors = get(&refused, "errors").and_then(Value::as_list);
            let errors = errors.unwrap_or_default().iter();
            let errors = errors.filter_map(|error| Some(error.as_str()?.to_string()));
            return Ok(Outcome::Refused(errors.collect()));
        }
        if !is_waiting {
            let wait = || std::thread::sleep(POLL);
            return Ok(match is_open {
                // Another one was refused since, and its reasons are there.
                true => Outcome::Refused(Vec::new()),
                false if !is_in_time && came_too_late(&question.folder, &sent, wait) => {
                    Outcome::Another
                }
                false => Outcome::Taken,
            });
        }
        if !was_there {
            return Ok(Outcome::Gone);
        }
        if Instant::now() >= deadline {
            return Ok(Outcome::Waits);
        }
        std::thread::sleep(POLL);
    }
}

fn of_a_newer_version() -> FolderError {
    let newer = "This question is of a newer version of Circuitry. Answer it with that one.";
    FolderError(newer.to_string())
}

/// Puts the *answer* beside a question whose run isn't there: [`Outcome::Waits`], if nobody
/// was faster. The run that goes on with it uses the answer.
///
/// # Errors
///
/// If the answer can't be written.
pub fn leave_answer(
    question: &WaitingQuestion,
    answer: Value,
    source: &str,
) -> Result<Outcome, FolderError> {
    if question.is_of_a_newer_version() {
        return Err(of_a_newer_version());
    }
    let sent = Sent::new(answer, source).as_file();
    match put_first(&question.folder, "answer.json", sent) {
        Ok(true) => Ok(Outcome::Waits),
        Ok(false) => Ok(Outcome::Another),
        Err(err) if has_gone(&question.folder, &err) => Ok(Outcome::Gone),
        Err(err) => Err(unusable_at(&question.folder)(err)),
    }
}

/// Removes a paused *run*, with its questions.
///
/// # Errors
///
/// If somebody goes on with it, or why the folder can't be used.
pub fn forget(run: &WaitingRun) -> Result<(), FolderError> {
    let held = lock_of_paused(&run.folder)?;
    unlink(&run.folder.join(STATE));
    for child in children(&run.folder) {
        let name = name_of(&child);
        if number_of(name.strip_prefix('.').unwrap_or(name)).is_some() {
            remove_question(&child);
        }
    }
    drop(held);
    remove_run(&run.folder);
    Ok(())
}

/// The countdown of the question in *folder* stands from now on: with each key that
/// somebody types.
pub fn hold(folder: &Path, by: &str) {
    let until = Utc::now() + HOLD;
    let file = dict([
        ("by", Value::from(by)),
        ("until", Value::Str(timestamp(until))),
    ]);
    let _ = put(folder, "hold.json", file);
}

pub fn let_go(folder: &Path) {
    unlink(&folder.join("hold.json"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_that_goes_at_this_moment_is_no_error() {
        let base = std::env::temp_dir().join("e-ask-");
        let folder = electricity_platform::private_files::temp_dir(&base).unwrap();
        // What macOS says of a new file in a folder that is renamed or removed just then.
        let odd = std::io::Error::from(ErrorKind::InvalidInput);
        assert!(!has_gone(&folder, &odd));
        std::fs::remove_dir(&folder).unwrap();
        assert!(has_gone(&folder, &odd));
        assert!(has_gone(&folder, &ErrorKind::NotFound.into()));
    }

    #[test]
    fn what_somebody_else_has_yet_to_read_stays() {
        let base = std::env::temp_dir().join("e-ask-");
        let folder = electricity_platform::private_files::temp_dir(&base).unwrap();
        let [first, second] = ["osi", "studio"].map(|from| Sent::new(Value::from("yes"), from));
        let put = |name: &str, sent: &Sent| put(&folder, name, sent.as_file()).unwrap();
        // The first one was refused while the question was open.
        put("refused.json", &first);
        assert!(was_the_last(&folder, &first));
        put("answer.json", &first);
        assert!(was_the_last(&folder, &first));
        // The question has gone, and says next why it doesn't take the second one.
        put("answer.json", &second);
        assert!(!was_the_last(&folder, &first));
        put("refused.json", &second);
        assert!(!was_the_last(&folder, &first) && was_the_last(&folder, &second));
        unlink(&folder.join("answer.json"));
        assert!(!was_the_last(&folder, &first) && was_the_last(&folder, &second));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// However slowly it is removed, and whoever looks in between.
    #[test]
    fn an_answer_that_counts_never_looks_like_one_that_came_too_late() {
        let base = std::env::temp_dir().join("e-ask-");
        let run = electricity_platform::private_files::temp_dir(&base).unwrap();
        let (folder, away) = (run.join("1"), run.join(".1"));
        let counts = Sent::new(Value::from("yes"), "osi");
        for gone in 0..=files_of(&away).len() {
            std::fs::create_dir(&away).unwrap();
            put(&away, "question.json", Dict::default()).unwrap();
            put(&away, "answer.json", counts.as_file()).unwrap();
            for name in &files_of(&away)[..gone] {
                unlink(&away.join(name));
            }
            assert!(!came_too_late(&folder, &counts, || {}), "{gone} are gone");
            remove_question(&away);
            assert!(!away.exists());
        }
        // As long as it is open, nobody finds a question without its answer.
        assert_eq!(files_of(&folder)[0], "question.json");
        std::fs::remove_dir(&run).unwrap();
    }

    #[test]
    fn an_answer_that_comes_just_after_another_one_was_taken_is_too_late() {
        let base = std::env::temp_dir().join("e-ask-");
        let run = electricity_platform::private_files::temp_dir(&base).unwrap();
        let (folder, away) = (run.join("1"), run.join(".1"));
        let [late, other] = ["osi", "studio"].map(|from| Sent::new(Value::from("yes"), from));
        let puts = |sent: &Sent| {
            std::fs::create_dir_all(&away).unwrap();
            put(&away, "answer.json", sent.as_file()).unwrap();
        };
        let not_looked_at_twice = || unreachable!("it is clear at once");
        assert!(!came_too_late(&folder, &late, not_looked_at_twice));
        // The answer that counts has its question beside it.
        puts(&late);
        put(&away, "question.json", Dict::default()).unwrap();
        assert!(!came_too_late(&folder, &late, not_looked_at_twice));
        unlink(&away.join("question.json"));
        assert!(!came_too_late(&folder, &other, || {}));
        // It goes right after that question, or it is one that came too late.
        assert!(!came_too_late(&folder, &late, || remove_question(&away)));
        puts(&late);
        assert!(came_too_late(&folder, &late, || {}) && !away.exists());
        std::fs::remove_dir_all(&run).unwrap();
    }

    /// One of its questions closes while an answer to it is on its way, and then it is killed.
    #[test]
    fn a_run_that_can_go_on_is_left_by_whoever_reads_that_their_answer_was_refused() {
        let base = std::env::temp_dir().join("e-ask-");
        let parent = electricity_platform::private_files::temp_dir(&base).unwrap();
        for another_is_open in [true, false] {
            let mut run = QuestionsOfRun::new("run-1", Dict::default()).within(parent.clone());
            let mut ask = |path: &str| {
                let path = (Value::from("path"), Value::from(path));
                run.ask([path].into_iter().collect()).unwrap()
            };
            let closes = ask("prime.go");
            let stays = another_is_open.then(|| ask("prime.b"));
            let waiting = waiting_runs_in(&parent).unwrap().remove(0);
            std::fs::write(waiting.folder.join(STATE), "{}").unwrap();
            let outcome = std::thread::scope(|scope| {
                let sending = scope.spawn(|| {
                    let wait = Duration::from_secs(60);
                    send(&waiting, &waiting.questions[0], "yes".into(), "osi", wait)
                });
                let deadline = Instant::now() + Duration::from_secs(60);
                while closes.answer().is_none() {
                    assert!(Instant::now() < deadline, "the answer never came");
                    std::thread::sleep(Duration::from_millis(1));
                }
                drop(closes);
                // Its lock goes, and nothing else.
                drop(run.made.take());
                sending.join().unwrap()
            });
            assert!(matches!(outcome, Ok(Outcome::Refused(_))), "{outcome:?}");
            let left = all_runs_in(&parent).unwrap();
            let asks = |run: &WaitingRun| {
                run.questions
                    .iter()
                    .map(|it| text_of(&it.data, "path"))
                    .collect()
            };
            let asks: Vec<Vec<String>> = left.iter().map(asks).collect();
            assert_eq!(asks, vec![vec!["prime.b"]; usize::from(another_is_open)]);
            assert!(left.iter().all(|run| run.is_paused));
            assert_eq!(waiting.folder.exists(), another_is_open);
            drop(stays);
            let _ = std::fs::remove_dir_all(&waiting.folder);
        }
        std::fs::remove_dir_all(&parent).unwrap();
    }
}
