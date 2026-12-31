//! The folder of a run that the Studio started: the engine writes its files there, and a note beside
//! them says what was started, so that the run is still known at the Studio's next start.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use electricity_compiler::file_cache;
use oscilloscope_core::observe::now_rfc3339;
use oscilloscope_core::plan::RunInputs;
use oscilloscope_core::text_of_run::{KeptText, UseStep};
use oscilloscope_core::{registry, system};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::{self, Engine, EngineName, write_private};
use crate::models::NamedModel;
use crate::places::Places;
use crate::run_reader::{Computer, RunFiles, plan_of};
use crate::settings::with_short_paths;
use crate::shell::Environment;

const NOTE: &str = "run.json";

/// How much of what the engine printed is kept as the reason of a run that never began.
const REASON: usize = 4000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub document: PathBuf,
    pub engine: EngineName,
    pub pid: u32,
    pub started_in: PathBuf,
    pub started_at: String,
    pub label: Option<String>,
    /// It was asked to stop.
    #[serde(default)]
    pub stop_asked: bool,
    /// The person wanted it to stop, but it couldn't be asked. The next time it is ended.
    #[serde(default)]
    pub stop_failed: bool,
    /// When the Studio saw that the engine was gone.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// It is a try of one step, not a run of its own.
    #[serde(default)]
    pub tried: Option<Tried>,
    /// What the engine had in its environment besides the person's own: the Studio's own model.
    #[serde(default)]
    pub variables: Vec<(String, String)>,
    /// The engine's id of the run that has gone on with this one, which was put aside.
    #[serde(default)]
    pub went_on_in: Option<String>,
    /// The texts of the document and of those that it uses, as they were at the start.
    #[serde(default)]
    pub texts: Vec<TextOfRun>,
}

/// A text in the run's folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextOfRun {
    /// The document that it is the text of.
    pub document: PathBuf,
    /// The hash that the engine writes for it.
    pub hash: String,
    /// Its name in the folder.
    pub name: String,
    /// The steps that run it, each with the `use` steps that it is in. None for the document's own.
    pub used_by: Vec<Vec<UseStep>>,
}

/// What a try is of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tried {
    /// What the page calls the run.
    pub run: String,
    /// A file of the run: without it the run is gone, and the try with it.
    pub state: PathBuf,
    /// The row that was tried.
    pub step: String,
    /// The prompt, if the step has one, as it was tried.
    pub prompt: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// The model runs on this computer.
    pub is_here: bool,
    /// The person doesn't want to see it any more. It goes as soon as its engine is gone.
    #[serde(default)]
    pub is_closed: bool,
}

impl Note {
    /// It is a try that somebody has closed.
    pub fn is_closed(&self) -> bool {
        self.tried.as_ref().is_some_and(|tried| tried.is_closed)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunFolder {
    pub path: PathBuf,
    pub note: Note,
}

/// What to run, and how.
#[derive(Debug, Clone)]
pub struct Launch<'a> {
    pub document: &'a Path,
    pub text: &'a str,
    pub started_in: &'a Path,
    pub inputs: &'a [(String, String)],
    pub label: Option<&'a str>,
    pub engine: &'a Engine,
    pub from: Option<LaunchFrom<'a>>,
    pub texts: TextsAtStart,
    /// The adapter and the model that were chosen for it.
    pub model: Option<&'a NamedModel>,
    /// What the engine has in its environment besides the person's own.
    pub variables: Vec<(String, String)>,
    /// The engine's id of the run that was put aside and that this one goes on with. That run has the
    /// document's name, the inputs, the label and the model.
    pub goes_on_with: Option<&'a str>,
    /// It is a try: only the step runs that it starts from, and the question after it. Its text
    /// stands for the document's, and its folder is with the run's.
    pub tried: Option<&'a Tried>,
}

/// The texts that a run begins with, as far as they can be told before.
#[derive(Debug, Clone, Default)]
pub struct TextsAtStart {
    /// The hash of the document's own.
    hash: Option<String>,
    /// Those that it uses.
    used: Vec<UsedAtStart>,
}

#[derive(Debug, Clone)]
struct UsedAtStart {
    document: PathBuf,
    hash: String,
    text: Vec<u8>,
    /// As in [`TextOfRun`].
    used_by: Vec<Vec<UseStep>>,
}

impl TextsAtStart {
    pub fn of(computer: &Computer, document: &Path, started_in: &Path, inputs: &RunInputs) -> Self {
        let _files = file_cache::enter();
        let files = RunFiles {
            started_in: Some(started_in.to_path_buf()),
            ..RunFiles::default()
        };
        let Some(plan) = plan_of(computer, &files, document, inputs, None) else {
            // The engine will say why.
            return Self::default();
        };
        let mut used: Vec<UsedAtStart> = Vec::new();
        for (document, hash, steps) in plan.used_hashes() {
            if let Some(known) = used.iter_mut().find(|known| known.document == document) {
                known.used_by.push(steps.to_vec());
            } else if let Ok(text) = file_cache::read_cached(document) {
                used.push(UsedAtStart {
                    document: document.to_path_buf(),
                    hash: hash.to_string(),
                    text,
                    used_by: vec![steps.to_vec()],
                });
            }
        }
        TextsAtStart {
            hash: plan.document_hash().map(str::to_string),
            used,
        }
    }
}

/// The step of an earlier run that this one starts from.
#[derive(Debug, Clone, Copy)]
pub struct LaunchFrom<'a> {
    /// What the earlier run saved. The new run gets a copy of its own.
    pub saved: &'a [u8],
    pub step: &'a str,
    /// The step counts as finished with this value.
    pub value: Option<&'a str>,
    /// The document or a file with a prompt of it isn't what the earlier run ran.
    pub is_changed: bool,
}

/// Where the folders of all runs are.
fn runs(places: &Places) -> PathBuf {
    places.studio_state.join("runs")
}

/// The folder, in a run's own or in the Studio's, with one for each try.
const TRIES: &str = "tries";

/// Where the tries of the run are that the page calls *run*.
fn tries_of(places: &Places, run: &str) -> PathBuf {
    let folder = match RunFolder::named(places, run) {
        Some(own) => own.path,
        None => places.studio_state.clone(),
    };
    folder.join(TRIES)
}

/// Whether *live_state* is the one of a try, which is in no list of runs.
pub fn is_a_try(places: &Places, live_state: &Path) -> bool {
    let tries = live_state.parent().and_then(Path::parent);
    tries.is_some_and(|tries| tries.ends_with(TRIES) && tries.starts_with(&places.studio_state))
}

/// The files that the engine's output goes to.
const STDOUT: &str = "stdout.txt";
const STDERR: &str = "stderr.txt";

/// What a run starts from that goes on in an earlier one.
const EARLIER: &str = "earlier.json";
const VALUE: &str = "value.txt";

impl RunFolder {
    /// Starts the engine, on its own: it goes on when the Studio ends.
    pub fn launch(
        places: &Places,
        environment: &Environment,
        launch: &Launch<'_>,
    ) -> Result<(RunFolder, Child), String> {
        let name = launch.engine.name.as_str();
        let failed = |error: std::io::Error| format!("Can't start {name}: {error}");
        let started_at = now_rfc3339();
        let runs = match launch.tried {
            Some(tried) => tries_of(places, &tried.run),
            None => runs(places),
        };
        system::create_private_dir(&runs).map_err(failed)?;
        // Sorted by its name, a folder has its place in time.
        let time: String = started_at
            .chars()
            .take_while(|c| *c != '.')
            .filter(char::is_ascii_alphanumeric)
            .collect();
        let mut folder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            folder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let folder = folder.prefix(&format!("{time}-")).tempdir_in(&runs);
        let folder = folder.map_err(failed)?;
        let private = |path: &Path| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            system::private(&mut options).open(path)
        };
        let copy = document_copy(folder.path(), launch.document);
        let copied = private(&copy).and_then(|mut copy| copy.write_all(launch.text.as_bytes()));
        copied.map_err(failed)?;
        let own = launch.texts.hash.as_ref().map(|hash| TextOfRun {
            document: launch.document.to_path_buf(),
            hash: hash.clone(),
            name: name_of(&copy),
            used_by: Vec::new(),
        });
        let mut texts = Vec::from_iter(own);
        for used in &launch.texts.used {
            let extension = used.document.extension().unwrap_or("yml".as_ref());
            let name = Path::new(&format!("used-{}", texts.len())).with_extension(extension);
            let kept = private(&folder.path().join(&name));
            let kept = kept.and_then(|mut file| file.write_all(&used.text));
            kept.map_err(failed)?;
            texts.push(TextOfRun {
                document: used.document.clone(),
                hash: used.hash.clone(),
                name: name.to_string_lossy().into_owned(),
                used_by: used.used_by.clone(),
            });
        }
        if let Some(from) = &launch.from {
            let put = |name: &str, bytes: &[u8]| {
                private(&folder.path().join(name)).and_then(|mut file| file.write_all(bytes))
            };
            put(EARLIER, from.saved).map_err(failed)?;
            if let Some(value) = from.value {
                // The engine takes one line's end away.
                put(VALUE, format!("{value}\n").as_bytes()).map_err(failed)?;
            }
        }
        let output = |name: &str| private(&folder.path().join(name)).map_err(failed);
        let mut command = Command::new(&launch.engine.path);
        command
            .args(arguments(folder.path(), launch))
            .env_clear()
            .envs(&environment.0)
            .envs(launch.variables.iter().cloned())
            .current_dir(launch.started_in)
            .stdin(Stdio::null())
            .stdout(output(STDOUT)?)
            .stderr(output(STDERR)?);
        system::in_its_own_group(&mut command);
        let mut child = engine::start(&mut command).map_err(failed)?;
        let run = RunFolder {
            path: folder.path().to_path_buf(),
            note: Note {
                document: launch.document.to_path_buf(),
                engine: launch.engine.name,
                pid: child.id(),
                started_in: launch.started_in.to_path_buf(),
                started_at,
                label: launch.label.map(str::to_string),
                stop_asked: false,
                stop_failed: false,
                ended_at: None,
                tried: launch.tried.cloned(),
                variables: launch.variables.clone(),
                went_on_in: None,
                texts,
            },
        };
        // Without its note nobody could stop it after the next start.
        if let Err(error) = run.save() {
            let _ = system::end_now(child.id());
            let _ = child.wait();
            return Err(failed(error));
        }
        let _ = folder.keep();
        Ok((run, child))
    }

    /// Every run that the Studio started and that is still kept, the first one first.
    pub fn all(places: &Places) -> Vec<RunFolder> {
        Self::all_in(&runs(places))
    }

    /// Every try that is still kept, the first one first.
    pub fn tries(places: &Places) -> Vec<RunFolder> {
        let mut tries = Self::all_in(&places.studio_state.join(TRIES));
        let of_runs = RunFolder::all(places).into_iter();
        tries.extend(of_runs.flat_map(|run| Self::all_in(&run.path.join(TRIES))));
        tries.retain(|it| it.note.tried.is_some());
        tries.sort_by(|a, b| a.note.started_at.cmp(&b.note.started_at));
        tries
    }

    fn all_in(folder: &Path) -> Vec<RunFolder> {
        let folders = std::fs::read_dir(folder).into_iter().flatten();
        let mut folders: Vec<RunFolder> = folders
            .flatten()
            // Not what a link leads to.
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| RunFolder::read(entry.path()))
            .collect();
        folders.sort_by(|a, b| a.path.cmp(&b.path));
        folders
    }

    /// The run in the folder with this name.
    pub fn named(places: &Places, name: &str) -> Option<RunFolder> {
        let is_one_name = Path::new(name).file_name() == Some(name.as_ref());
        is_one_name.then(|| RunFolder::read(runs(places).join(name)))?
    }

    fn read(path: PathBuf) -> Option<RunFolder> {
        let note = std::fs::read(path.join(NOTE)).ok()?;
        let note = serde_json::from_slice(&note).ok()?;
        Some(RunFolder { path, note })
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_private(&self.path.join(NOTE), &self.note)
    }

    /// The name of the folder, which is the run's id for the page.
    pub fn name(&self) -> String {
        name_of(&self.path)
    }

    pub fn files(&self) -> RunFiles {
        RunFiles {
            document: Some(self.note.document.clone()),
            document_copy: Some(document_copy(&self.path, &self.note.document)),
            kept: Vec::from_iter(self.note.texts.iter().map(|text| KeptText {
                file: text.document.clone(),
                hash: text.hash.clone(),
                copy: self.path.join(&text.name),
                used_by: text.used_by.clone(),
            })),
            started_in: Some(self.note.started_in.clone()),
            engine: Some(self.note.engine.as_str().to_string()),
            label: self.note.label.clone(),
            ..RunFiles::in_folder(&self.path)
        }
    }

    /// The id that the engine gave it, once it says so.
    pub fn run_id(&self) -> Option<String> {
        run_id_in(&self.files().events)
    }

    /// What the engine printed of a failure: the error of its report, or else the end of its output.
    /// *home* is the person's folder.
    pub fn printed(&self, home: &Path) -> Option<String> {
        let printed = self.all_printed()?;
        let root = Some(self.note.started_in.as_path());
        Some(with_short_paths(&printed, root, home))
    }

    fn all_printed(&self) -> Option<String> {
        let read = |name: &str| std::fs::read(self.path.join(name)).ok();
        let report = read(STDOUT).and_then(|text| serde_json::from_slice::<Value>(&text).ok());
        let error = report
            .as_ref()
            .and_then(|report| report.get("error")?.as_str());
        if let Some(error) = error {
            return Some(error.to_string());
        }
        let text = |name: &str| {
            let text = String::from_utf8_lossy(&read(name)?).into_owned();
            let text = oscilloscope_core::engine::strip_ansi_escapes(&text);
            let text = text.trim();
            let start = text.len().saturating_sub(REASON);
            let start = (start..=text.len()).find(|at| text.is_char_boundary(*at))?;
            Some(text[start..].to_string()).filter(|text| !text.is_empty())
        };
        text(STDERR).or_else(|| text(STDOUT))
    }
}

/// The name of the run's folder when the Studio started the run that wrote *live_state*.
pub fn own_name(places: &Places, live_state: &Path) -> Option<String> {
    let folder = live_state.parent()?;
    (folder.parent()? == runs(places)).then(|| name_of(folder))
}

/// Deletes the oldest runs that the Studio started, so that *keep* are left. One that goes, or that
/// is *open*, stays, and so does every folder without the Studio's own note.
pub fn delete_old(places: &Places, keep: u32, open: Option<&str>) {
    let folders = RunFolder::all(places);
    let too_many = folders.len().saturating_sub(keep.max(1) as usize);
    for run in &folders[..too_many] {
        if run.note.ended_at.is_none() || open == Some(&run.name()) {
            continue;
        }
        let tries = RunFolder::all_in(&run.path.join(TRIES));
        if tries.iter().any(|it| it.note.ended_at.is_none()) {
            continue;
        }
        if let Some(run_id) = run.run_id() {
            let _ = registry::remove_entry(&places.registry, &run_id);
        }
        let _ = std::fs::remove_dir_all(&run.path);
    }
}

/// Deletes the tries of runs that somebody else started and that are gone, and those that were
/// closed.
pub fn delete_tries_of_nothing(places: &Places) {
    for it in RunFolder::tries(places) {
        let run = it.note.tried.as_ref().map(|tried| &tried.state);
        let is_unwanted = it.note.is_closed() || run.is_some_and(|state| !state.exists());
        if it.note.ended_at.is_some() && is_unwanted {
            let _ = std::fs::remove_dir_all(&it.path);
        }
    }
}

fn name_of(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn document_copy(folder: &Path, document: &Path) -> PathBuf {
    let extension = document.extension().unwrap_or("yml".as_ref());
    folder.join("document").with_extension(extension)
}

/// Both engines take the same ones.
fn arguments(folder: &Path, launch: &Launch<'_>) -> Vec<OsString> {
    let files = RunFiles::in_folder(folder);
    let mut arguments: Vec<OsString> = match launch.tried {
        Some(_) => {
            let copy = document_copy(folder, launch.document);
            vec![
                "run".into(),
                copy.into(),
                "--as".into(),
                launch.document.into(),
            ]
        }
        None => match launch.goes_on_with {
            Some(run_id) => vec!["run".into(), "--resume".into(), run_id.into()],
            None => vec!["run".into(), launch.document.into()],
        },
    };
    let mut add = |name: &str, value: OsString| arguments.extend([name.into(), value]);
    add("--live-state", files.live_state.into());
    add("--events", files.events.into());
    add("--out", files.state.into());
    if let Some(label) = launch.label.filter(|_| launch.goes_on_with.is_none()) {
        add("--label", label.into());
    }
    if let Some(NamedModel { provider, model }) = launch.model {
        add("--adapter", provider.into());
        // No engine takes an empty one.
        if !model.is_empty() {
            add("--model", model.into());
        }
    }
    for (name, value) in launch.inputs {
        add("-e", format!("{name}={value}").into());
    }
    if let Some(from) = &launch.from {
        arguments.extend(["--state".into(), folder.join(EARLIER).into()]);
        // The value is never on a command line: it can be long, and anything can be in it.
        match from.value {
            Some(_) => {
                let mut set = OsString::from(format!("{}.value=@", from.step));
                set.push(folder.join(VALUE));
                arguments.extend(["--set".into(), set]);
            }
            None => arguments.extend(["--from".into(), from.step.into()]),
        }
        if launch.tried.is_some() {
            arguments.extend(["--until".into(), from.step.into()]);
        }
        if from.is_changed {
            arguments.push("--force".into());
        }
    }
    arguments.push("--quiet".into());
    arguments
}

/// Which run wrote *events*: their first line says it.
pub fn run_id_in(events: &Path) -> Option<String> {
    let event = first_event(events)?;
    Some(event.get("run_id")?.as_str()?.to_string())
}

/// The process that wrote *events*.
pub fn pid_in(events: &Path) -> Option<u32> {
    first_event(events)?.get("pid")?.as_u64()?.try_into().ok()
}

fn first_event(events: &Path) -> Option<Value> {
    let mut line = String::new();
    let file = std::fs::File::open(events).ok()?;
    std::io::BufReader::new(file).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}
