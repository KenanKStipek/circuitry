//! The electricity that comes with the Studio: put where a terminal finds it, updated there, and
//! taken away again. One that somebody else put there is replaced only after a yes, and a newer one
//! never.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;

use crate::engine::{self, Engine, EngineName, write_private};
use crate::places::Places;
use crate::run_folder::RunFolder;
use crate::run_watch::Process;
use crate::settings::short_path;
use crate::shell::Environment;

/// What the Studio found when it looked for electricity, and what it did about it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
pub struct ElectricityReport {
    /// What there is, in one line: `electricity 0.3.0 in ~/.local/bin`.
    pub line: String,
    /// What the Studio has just done.
    pub news: Option<String>,
    /// Why it couldn't.
    pub problem: Option<String>,
    /// Somebody else's electricity is older than the Studio's.
    pub older: Option<OlderElectricity>,
    /// The person hasn't said yet what becomes of it.
    pub asks: bool,
    /// The Studio's older one is updated as soon as no run goes any more: nothing is replaced under
    /// a run.
    pub waits: bool,
    /// How a terminal finds it. It is said once.
    pub path_advice: Option<PathAdvice>,
}

/// Somebody else's electricity, which the Studio's own could replace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct OlderElectricity {
    /// The program, with `~` for the home folder.
    pub place: String,
    /// `None` when it doesn't say.
    pub version: Option<String>,
    /// The version that comes with the Studio.
    pub ours: String,
}

/// The folder isn't on the `PATH` of the person's shell. The Studio never edits a shell's files.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct PathAdvice {
    /// The folder, with `~` for the home folder.
    pub folder: String,
    /// What puts it there.
    pub line: String,
    /// The file that the line belongs in. Without one, it is a command to run once.
    pub file: Option<String>,
}

/// What the Studio remembers of the electricity on this computer.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Note {
    /// What the Studio put in place. While the file is still that one, it is the Studio's.
    installed: Option<Installed>,
    /// The folder that the Studio added to the user's `Path` on Windows.
    added_to_path: Option<PathBuf>,
    /// Somebody else's electricity that is to stay.
    kept: Option<OlderElectricity>,
    told_of_path: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Installed {
    path: PathBuf,
    version: String,
    sha256: String,
}

impl Note {
    fn file(places: &Places) -> PathBuf {
        places.studio_state.join("electricity.json")
    }

    fn read(places: &Places) -> Self {
        let text = std::fs::read(Self::file(places)).ok();
        text.and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    fn write(&self, places: &Places) -> Result<(), String> {
        let file = Self::file(places);
        write_private(&file, self)
            .map_err(|error| format!("Can't write {}: {error}", file.display()))
    }

    /// Whether the Studio put the program at *path* there, and nobody changed it since.
    fn is_ours(&self, path: &Path) -> bool {
        let installed = self.installed.as_ref();
        installed.is_some_and(|installed| {
            installed.path == path && sha256(path).is_ok_and(|now| now == installed.sha256)
        })
    }
}

fn sha256(file: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(file)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// The electricity that came with the Studio, if this one brought any: every package has it beside
/// the Studio's own program.
pub fn beside(studio: &Path) -> Option<PathBuf> {
    let beside = studio.with_file_name(engine::file_name(EngineName::Electricity));
    engine::is_program(&beside).then_some(beside)
}

/// Where electricity is looked for, and what came with the Studio.
pub struct Desk<'a> {
    pub places: &'a Places,
    pub environment: &'a Environment,
    /// The electricity that is chosen in the settings.
    pub chosen: Option<&'a Path>,
    /// The one that came with the Studio.
    pub brought: Option<&'a Path>,
}

impl Desk<'_> {
    fn find(&self) -> Option<Engine> {
        let name = EngineName::Electricity;
        engine::find(name, self.chosen, self.environment, &self.places.home)
    }

    /// Whether electricity makes a run that the Studio started, now or at an earlier start.
    fn has_a_run(&self) -> bool {
        RunFolder::all(self.places).into_iter().any(|run| {
            let is_one = run.note.engine == EngineName::Electricity && run.note.ended_at.is_none();
            is_one && Process::other(run.note.pid, Some(run.name())).is_there()
        })
    }

    /// Looks for electricity. Without any, the Studio's own is put in place, and an older one that
    /// the Studio put there is updated. *new_terminal* is for the environment that a terminal has
    /// after that: many profiles have `~/.local/bin` on the `PATH` only once it exists.
    pub fn look(&self, new_terminal: impl FnOnce() -> Environment) -> ElectricityReport {
        let mut note = Note::read(self.places);
        let found = self.find();
        let mut report = ElectricityReport::default();
        let mut waiting = None;
        if let Some(brought) = self.brought {
            let ours = engine::version_of(brought, self.environment);
            let done = match (&found, ours) {
                (_, None) => Err(format!("{} doesn't run here", self.short(brought))),
                (None, Some(ours)) => {
                    let folder = engine::own_folder(&self.places.home, self.environment);
                    let to = folder.join(engine::file_name(EngineName::Electricity));
                    self.put(brought, &ours, &to, &mut note).map(Some)
                }
                (Some(found), Some(ours)) if !is_older(found, &ours) => Ok(None),
                (Some(found), Some(ours)) if note.is_ours(&found.path) && self.has_a_run() => {
                    waiting = Some(ours);
                    Ok(None)
                }
                (Some(found), Some(ours)) if note.is_ours(&found.path) => {
                    self.put(brought, &ours, &found.path, &mut note).map(Some)
                }
                (Some(found), Some(ours)) => {
                    let older = self.older(found, ours);
                    report.asks = note.kept.as_ref() != Some(&older);
                    report.older = Some(older);
                    Ok(None)
                }
            };
            match done {
                Ok(news) => report.news = news,
                Err(problem) => report.problem = Some(problem),
            }
        }
        let found = if report.news.is_some() {
            self.find()
        } else {
            found
        };
        report.line = self.line(found.as_ref(), report.older.as_ref());
        if let Some(ours) = waiting {
            report.line += &format!(", updated to {ours} when no run goes");
            report.waits = true;
        }
        if let Some(found) = found.filter(|_| !note.told_of_path && cfg!(not(windows))) {
            report.path_advice = self.path_advice(&found.path, new_terminal);
            if report.path_advice.is_some() {
                note.told_of_path = true;
                // It would only be said again.
                let _ = note.write(self.places);
            }
        }
        report
    }

    /// The person was asked about *asked* and wants the Studio's own in its place, or wants it to
    /// stay. If something else is there by now, nothing is done, and the report asks about that.
    pub fn answer(&self, asked: &OlderElectricity, replace: bool) -> ElectricityReport {
        let same = |found: &Engine| {
            let ours = engine::version_of(self.brought?, self.environment)?;
            let is_asked = is_older(found, &ours) && self.older(found, ours.clone()) == *asked;
            is_asked.then_some(ours)
        };
        let found = self.find();
        let mut note = Note::read(self.places);
        let done = match (found, self.brought) {
            (Some(found), Some(brought)) => match same(&found) {
                Some(_) if replace && self.has_a_run() => {
                    Err("A run is still going. Replace electricity when it has ended".to_string())
                }
                Some(ours) if replace => self.put(brought, &ours, &found.path, &mut note).map(Some),
                Some(_) => {
                    note.kept = Some(asked.clone());
                    note.write(self.places).map(|()| None)
                }
                None => Ok(None),
            },
            _ => Ok(None),
        };
        let mut report = self.look(|| self.environment.clone());
        match done {
            Ok(news) => report.news = report.news.or(news),
            // Once more is for the person to say.
            Err(problem) => (report.problem, report.asks) = (Some(problem), false),
        }
        report
    }

    fn short(&self, path: &Path) -> String {
        short_path(path, &self.places.home)
    }

    fn older(&self, found: &Engine, ours: String) -> OlderElectricity {
        OlderElectricity {
            place: self.short(&found.path),
            version: found.version.clone(),
            ours,
        }
    }

    fn line(&self, found: Option<&Engine>, older: Option<&OlderElectricity>) -> String {
        let Some(found) = found else {
            return "electricity isn’t installed".to_string();
        };
        let mut line = "electricity".to_string();
        if let Some(version) = &found.version {
            line += &format!(" {version}");
        }
        line += &format!(" in {}", self.short(folder_of(&found.path)));
        if !found.new_enough {
            line += ", too old for the Studio";
        } else if let Some(older) = older {
            line += &format!(", older than the Studio’s {}", older.ours);
        }
        line
    }

    /// Copies *brought*, of version *ours*, to *to*. Answers with what there is to tell.
    fn put(
        &self,
        brought: &Path,
        ours: &str,
        to: &Path,
        note: &mut Note,
    ) -> Result<String, String> {
        let folder = folder_of(to);
        let failed = |error: std::io::Error| format!("Can't install {}: {error}", self.short(to));
        std::fs::create_dir_all(folder).map_err(failed)?;
        #[cfg(windows)]
        if folder == engine::own_folder(&self.places.home, self.environment)
            && user_path::add(folder).map_err(failed)?
        {
            note.added_to_path = Some(folder.to_path_buf());
            note.write(self.places)?;
        }
        copy_program(brought, to).map_err(failed)?;
        note.installed = Some(Installed {
            path: to.to_path_buf(),
            version: ours.to_string(),
            sha256: sha256(to).map_err(failed)?,
        });
        note.kept = None;
        note.write(self.places)?;
        Ok(format!(
            "electricity {ours} is in {} now",
            self.short(folder)
        ))
    }

    fn path_advice(
        &self,
        program: &Path,
        new_terminal: impl FnOnce() -> Environment,
    ) -> Option<PathAdvice> {
        let folder = engine::own_folder(&self.places.home, self.environment);
        let has_it = |environment: &Environment| {
            let path = environment.get("PATH").unwrap_or_default();
            std::env::split_paths(&path).any(|on_path| on_path == folder)
        };
        if folder_of(program) != folder || has_it(self.environment) || has_it(&new_terminal()) {
            return None;
        }
        let shell = self.environment.get("SHELL").unwrap_or_default();
        let shell = Path::new(&shell).file_name().unwrap_or_default();
        let (line, file) = match shell.to_string_lossy().as_ref() {
            "fish" => ("fish_add_path ~/.local/bin", None),
            "zsh" => (FOR_A_PROFILE, Some("~/.zshrc")),
            // A terminal on a Mac starts a login shell, which reads another file.
            "bash" if cfg!(target_os = "macos") => (FOR_A_PROFILE, Some("~/.bash_profile")),
            "bash" => (FOR_A_PROFILE, Some("~/.bashrc")),
            _ => (FOR_A_PROFILE, Some("~/.profile")),
        };
        Some(PathAdvice {
            folder: self.short(&folder),
            line: line.to_string(),
            file: file.map(str::to_string),
        })
    }
}

const FOR_A_PROFILE: &str = r#"export PATH="$HOME/.local/bin:$PATH""#;

/// Takes away what the Studio put in place, and the folder's entry in the user's `Path` if the
/// Studio added it. A program that somebody else has put there since stays, and so does the entry.
/// Anything else that is left is an error, but the entry goes all the same.
pub fn remove(places: &Places) -> Result<(), String> {
    let note = Note::read(places);
    let installed = note.installed.as_ref().map(|it| it.path.as_path());
    let program = installed.filter(|path| path.exists());
    if program.is_some_and(|path| !note.is_ours(path)) {
        return forget(places);
    }
    #[cfg(windows)]
    let path = note.added_to_path.as_deref().map_or(Ok(()), |folder| {
        user_path::remove(folder).map_err(|error| format!("Can't change your Path: {error}"))
    });
    if let Some(program) = program {
        take_away(program).map_err(|error| {
            let place = short_path(program, &places.home);
            format!("Can't remove {place}: {error}")
        })?;
    }
    #[cfg(windows)]
    {
        path?;
        let left = installed.map(old_name).filter(|old| !is_gone(old));
        if let Some(folder) = &note.added_to_path {
            // Each goes only when it is empty.
            let _ = std::fs::remove_dir(folder);
            let _ = std::fs::remove_dir(folder_of(folder));
        }
        if let Some(old) = left {
            let place = short_path(&old, &places.home);
            let folders_too = note.added_to_path.as_deref() == old.parent();
            next_sign_in::delete(&old, folders_too)
                .map_err(|error| format!("{place} is still running and stays: {error}"))?;
            forget(places)?;
            return Err(format!(
                "{place} is still running. Windows deletes it when you sign in next"
            ));
        }
    }
    forget(places)
}

#[cfg(not(windows))]
fn take_away(program: &Path) -> std::io::Result<()> {
    std::fs::remove_file(program)
}

/// Windows doesn't delete a program that runs, but lets it have another name.
#[cfg(windows)]
fn take_away(program: &Path) -> std::io::Result<()> {
    let old = old_name(program);
    let _ = std::fs::remove_file(&old);
    std::fs::remove_file(program).or_else(|_| std::fs::rename(program, &old))
}

/// The name that a program gets which is still running when it is replaced or removed.
#[cfg(windows)]
fn old_name(program: &Path) -> PathBuf {
    program.with_extension("exe.old")
}

/// Deletes *old* if it can be deleted by now.
#[cfg(windows)]
fn is_gone(old: &Path) -> bool {
    let _ = std::fs::remove_file(old);
    !old.exists()
}

fn forget(places: &Places) -> Result<(), String> {
    let file = Note::file(places);
    match std::fs::remove_file(&file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Can't remove {}: {error}", file.display()))
        }
        _ => Ok(()),
    }
}

fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// Also one that doesn't say its version: it doesn't run, or isn't an electricity.
fn is_older(found: &Engine, ours: &str) -> bool {
    found.version.as_deref().and_then(order) < order(ours)
}

/// `0.3.0rc1` and `0.3.0-rc.1` come before `0.3.0`.
fn order(version: &str) -> Option<([u64; 3], u64)> {
    let numbers = engine::numbers(version)?;
    let candidate = version.split_once("rc").map(|(_, rest)| {
        let rest = rest.trim_start_matches('.');
        rest.parse().unwrap_or(0)
    });
    Some((numbers, candidate.unwrap_or(u64::MAX)))
}

/// Puts a copy of *from* in the place of *to*, in one step, so that nobody finds half a program.
fn copy_program(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut new = tempfile::NamedTempFile::new_in(folder_of(to))?;
    std::io::copy(&mut std::fs::File::open(from)?, &mut new)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o755);
        new.as_file().set_permissions(mode)?;
    }
    new.as_file().sync_all()?;
    // Windows doesn't replace a program that runs, but lets it have another name.
    #[cfg(windows)]
    let old = old_name(to);
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(to, &old);
    }
    let put = new.persist(to).map_err(|error| error.error);
    #[cfg(windows)]
    let _ = match &put {
        Ok(_) => std::fs::remove_file(&old),
        Err(_) => std::fs::rename(&old, to),
    };
    put.map(|_| ())
}

/// *path*, a value of `Path`, with *folder* as its last entry, unless it is in it. Many a `Path`
/// ends with a semicolon, and keeps it.
#[cfg(any(windows, test))]
fn with_entry(path: &str, folder: &str) -> Option<String> {
    let is_it = |entry: &str| {
        entry
            .trim_end_matches('\\')
            .eq_ignore_ascii_case(folder.trim_end_matches('\\'))
    };
    if path.split(';').any(is_it) {
        return None;
    }
    Some(match path {
        "" => folder.to_string(),
        path if path.ends_with(';') => format!("{path}{folder};"),
        path => format!("{path};{folder}"),
    })
}

/// *path* without the entry that [`with_entry`] added. Everything else in it stays as it is written.
#[cfg(any(windows, test))]
fn without_entry(path: &str, folder: &str) -> Option<String> {
    let mut entries: Vec<&str> = path.split(';').collect();
    let at = entries.iter().rposition(|entry| *entry == folder)?;
    entries.remove(at);
    Some(entries.join(";"))
}

/// The command that deletes the file *name* in *folder* and, with *folders_too*, the folder and the
/// one around it, each only when it is empty then. Windows takes at most 260 characters.
#[cfg(any(windows, test))]
fn deleting(folder: &str, name: &str, folders_too: bool) -> String {
    let mut command = format!(r#"cmd.exe /d /c cd /d "{folder}" && del "{name}""#);
    if folders_too {
        for part in folder.rsplit('\\').take(2) {
            command += &format!(r#" && cd .. && rd "{part}""#);
        }
    }
    command
}

/// What Windows does when the person signs in the next time. It would also delete a file at its next
/// start by itself (`MOVEFILE_DELAY_UNTIL_REBOOT`), but only for an administrator.
#[cfg(windows)]
mod next_sign_in {
    use std::io;
    use std::path::Path;

    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    pub fn delete(old: &Path, folders_too: bool) -> io::Result<()> {
        let folder = super::folder_of(old).to_string_lossy();
        let name = old.file_name().unwrap_or_default().to_string_lossy();
        let once = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(once)?;
        let command = super::deleting(&folder, &name, folders_too);
        key.set_value("Circuitry Studio", &command)
    }
}

/// The user's own part of `Path`, in the registry.
#[cfg(windows)]
mod user_path {
    use std::io;
    use std::path::Path;

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegType};
    use winreg::types::FromRegValue;
    use winreg::{RegKey, RegValue};

    /// Says whether it wasn't there before.
    pub fn add(folder: &Path) -> io::Result<bool> {
        change(|path| super::with_entry(path, &folder.to_string_lossy()))
    }

    pub fn remove(folder: &Path) -> io::Result<()> {
        change(|path| super::without_entry(path, &folder.to_string_lossy())).map(|_| ())
    }

    /// The value keeps its type, and what is in it stays as it is written: `%USERPROFILE%` isn't
    /// replaced by what it stands for.
    fn change(new: impl FnOnce(&str) -> Option<String>) -> io::Result<bool> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = user.create_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)?;
        let (path, vtype) = match key.get_raw_value("Path") {
            Ok(value) => (String::from_reg_value(&value)?, value.vtype),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (String::new(), RegType::REG_EXPAND_SZ)
            }
            Err(error) => return Err(error),
        };
        let Some(path) = new(&path) else {
            return Ok(false);
        };
        if path.is_empty() {
            key.delete_value("Path")?;
            tell_the_others();
            return Ok(true);
        }
        let words = path.encode_utf16().chain([0]);
        let bytes: Vec<u8> = words.flat_map(u16::to_le_bytes).collect();
        let bytes = bytes.into();
        key.set_raw_value("Path", &RegValue { bytes, vtype })?;
        tell_the_others();
        Ok(true)
    }

    /// The Explorer reads the environment again, and gives it to the terminals it opens.
    fn tell_the_others() {
        let what: Vec<u16> = "Environment\0".encode_utf16().collect();
        // SAFETY: the text ends with a zero and lives longer than the call, which has a time limit.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                what.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                std::ptr::null_mut(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_candidate_comes_before_its_release() {
        let sorted = [
            "0.2.2",
            "0.3.0rc1",
            "0.3.0-rc.2",
            "0.3.0",
            "0.10.0-rc.1",
            "0.10.0",
        ];
        assert!(sorted.is_sorted_by_key(|version| order(version).unwrap()));
        assert_eq!(order("0.3.0rc1"), order("0.3.0-rc.1"));
    }

    #[test]
    fn only_the_entry_that_was_added_leaves_the_path_again() {
        let folder = r"C:\Users\me\AppData\Local\Programs\Circuitry\bin";
        for before in ["", r"%USERPROFILE%\bin", r"C:\a;;C:\b;", r"C:\a;C:\a\"] {
            let with = with_entry(before, folder).unwrap();
            assert!(with.trim_end_matches(';').ends_with(folder), "{with}");
            assert_eq!(with_entry(&with, folder), None);
            let after = without_entry(&with, folder).unwrap();
            assert_eq!(after, before);
            assert_eq!(without_entry(&after, folder), None);
        }
        let theirs = format!("{}\\;C:\\a", folder.to_lowercase());
        assert_eq!(with_entry(&theirs, folder), None);
    }

    #[test]
    fn what_is_left_is_deleted_with_its_folders_at_the_next_sign_in() {
        let folder = r"C:\Users\me\AppData\Local\Programs\Circuitry\bin";
        let only_the_file =
            format!(r#"cmd.exe /d /c cd /d "{folder}" && del "electricity.exe.old""#);
        let name = "electricity.exe.old";
        assert_eq!(deleting(folder, name, false), only_the_file);
        let folders_too = r#" && cd .. && rd "bin" && cd .. && rd "Circuitry""#;
        assert_eq!(
            deleting(folder, name, true),
            format!("{only_the_file}{folders_too}")
        );
    }

    /// The program that runs is a copy of this one, in the next test.
    #[cfg(windows)]
    mod with_a_running_program {
        use std::process::{Child, Command, Stdio};

        use super::*;

        #[test]
        #[ignore = "only waits, for the other test"]
        fn waits_until_its_input_ends() {
            std::io::read_to_string(std::io::stdin()).unwrap();
        }

        fn start(program: &Path) -> Child {
            let name = "own_electricity::tests::with_a_running_program::waits_until_its_input_ends";
            let mut child = Command::new(program)
                .args(["--exact", name, "--ignored"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(500));
            assert!(child.try_wait().unwrap().is_none(), "it isn't running");
            child
        }

        #[test]
        fn a_running_program_leaves_its_name_and_goes_once_it_has_ended() {
            let folder = tempfile::tempdir().unwrap();
            let program = folder.path().join("electricity.exe");
            std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
            let mut child = start(&program);
            take_away(&program).unwrap();
            assert!(!program.exists());
            assert!(child.try_wait().unwrap().is_none(), "the run goes on");
            // Input that has ended ends the program.
            drop(child.stdin.take());
            child.wait().unwrap();
            assert!(is_gone(&old_name(&program)));
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        }
    }

    /// A program is a shell script here, which Windows can't start.
    #[cfg(unix)]
    mod with_programs {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        struct Computer {
            folder: tempfile::TempDir,
            environment: Environment,
            places: Places,
        }

        impl Computer {
            fn new() -> Self {
                let folder = tempfile::tempdir().unwrap();
                let home = folder.path().join("home");
                let path = std::env::join_paths([
                    folder.path().join("on-path"),
                    "/usr/bin".into(),
                    "/bin".into(),
                ]);
                let variables = [
                    ("PATH".into(), path.unwrap()),
                    ("SHELL".into(), "/bin/zsh".into()),
                ];
                Computer {
                    environment: Environment(variables.into()),
                    places: Places::new(&home, |_| None),
                    folder,
                }
            }

            fn program(&self, path: &str, version: &str) -> PathBuf {
                let path = self.folder.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let script = format!("#!/bin/sh\necho 'electricity {version} (preview)'\n");
                std::fs::write(&path, script).unwrap();
                std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
                path
            }

            fn desk<'a>(&'a self, brought: &'a Path) -> Desk<'a> {
                Desk {
                    places: &self.places,
                    environment: &self.environment,
                    chosen: None,
                    brought: Some(brought),
                }
            }

            fn look(&self, brought: &Path) -> ElectricityReport {
                self.desk(brought).look(|| self.environment.clone())
            }

            fn version(&self, path: &Path) -> String {
                engine::version_of(path, &self.environment).unwrap()
            }

            fn own(&self) -> PathBuf {
                self.places.home.join(".local/bin/electricity")
            }
        }

        #[test]
        fn without_any_the_studios_own_is_put_in_place_and_later_updated() {
            let computer = Computer::new();
            let first = computer.program("first/electricity", "0.3.0");
            let report = computer.look(&first);
            assert_eq!(report.line, "electricity 0.3.0 in ~/.local/bin");
            let news = report.news.as_deref();
            assert_eq!(news, Some("electricity 0.3.0 is in ~/.local/bin now"));
            assert_eq!((report.problem, report.older), (None, None));
            let report = computer.look(&first);
            assert_eq!(report.line, "electricity 0.3.0 in ~/.local/bin");
            assert_eq!(report.news, None);

            let second = computer.program("second/electricity", "0.4.0");
            assert!(computer.look(&second).news.is_some());
            assert_eq!(computer.version(&computer.own()), "0.4.0");
            // An older Studio leaves the newer one alone.
            assert_eq!(computer.look(&first).news, None);
            assert_eq!(computer.version(&computer.own()), "0.4.0");
        }

        #[test]
        fn a_studio_that_brought_none_only_says_what_is_there() {
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.3.0");
            assert_eq!(beside(&brought.with_file_name("studio")), Some(brought));
            assert_eq!(beside(&computer.folder.path().join("studio")), None);
            let desk = Desk {
                brought: None,
                ..computer.desk(Path::new(""))
            };
            let line = |desk: &Desk| desk.look(|| computer.environment.clone()).line;
            assert_eq!(line(&desk), "electricity isn’t installed");
            assert!(!computer.places.home.exists());
            computer.program("home/.local/bin/electricity", "0.1.0");
            let old = "electricity 0.1.0 in ~/.local/bin, too old for the Studio";
            assert_eq!(line(&desk), old);
        }

        #[test]
        fn somebody_elses_older_one_is_replaced_only_after_a_yes() {
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.4.0");
            let theirs = computer.program("on-path/electricity", "0.3.0");
            let report = computer.look(&brought);
            assert!(report.asks && report.news.is_none());
            let line = report.line.as_str();
            assert!(line.ends_with(", older than the Studio’s 0.4.0"), "{line}");
            let asked = report.older.unwrap();
            assert_eq!(asked.version.as_deref(), Some("0.3.0"));
            assert_eq!(asked.ours, "0.4.0");
            assert_eq!(computer.version(&theirs), "0.3.0");
            assert!(!computer.own().exists());

            // After a no it isn't asked again, until there is something new to ask.
            let desk = computer.desk(&brought);
            assert!(!desk.answer(&asked, false).asks);
            let report = computer.look(&brought);
            assert!(!report.asks && report.older.is_some());
            let newer = computer.program("newer/electricity", "0.5.0");
            assert!(computer.look(&newer).asks);
            assert_eq!(computer.version(&theirs), "0.3.0");

            let report = desk.answer(&asked, true);
            assert!(
                report.news.is_some() && report.older.is_none(),
                "{report:?}"
            );
            assert_eq!(computer.version(&theirs), "0.4.0");
            // Now it is the Studio's.
            assert!(computer.look(&newer).news.is_some());
            assert_eq!(computer.version(&theirs), "0.5.0");
        }

        #[test]
        fn a_yes_is_only_for_what_was_asked() {
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.4.0");
            let theirs = computer.program("on-path/electricity", "0.3.0");
            let asked = computer.look(&brought).older.unwrap();
            computer.program("on-path/electricity", "0.3.1");
            let report = computer.desk(&brought).answer(&asked, true);
            assert!(report.asks);
            assert_eq!(report.older.unwrap().version.as_deref(), Some("0.3.1"));
            assert_eq!(computer.version(&theirs), "0.3.1");
        }

        #[test]
        fn a_file_that_was_changed_is_not_the_studios_any_more() {
            let computer = Computer::new();
            let first = computer.program("first/electricity", "0.3.0");
            computer.look(&first);
            let own = computer.program("home/.local/bin/electricity", "0.3.1");
            let second = computer.program("second/electricity", "0.4.0");
            assert!(computer.look(&second).asks);
            remove(&computer.places).unwrap();
            assert_eq!(computer.version(&own), "0.3.1");
        }

        #[test]
        fn what_cannot_be_installed_is_said() {
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.4.0");
            std::fs::create_dir_all(&computer.places.home).unwrap();
            std::fs::write(computer.places.home.join(".local"), "a file").unwrap();
            let report = computer.look(&brought);
            let problem = report.problem.unwrap();
            let start = "Can't install ~/.local/bin/electricity: ";
            assert!(problem.starts_with(start), "{problem}");
            assert_eq!(report.line, "electricity isn’t installed");
            let broken = computer.program("broken/electricity", "of no version");
            assert!(computer.look(&broken).problem.is_some());
        }

        #[test]
        fn the_line_for_the_shell_is_said_once_and_only_when_it_is_needed() {
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.4.0");
            let advice = computer.look(&brought).path_advice.unwrap();
            assert_eq!(advice.file.as_deref(), Some("~/.zshrc"));
            assert_eq!(advice.line, r#"export PATH="$HOME/.local/bin:$PATH""#);
            assert_eq!(computer.look(&brought).path_advice, None);

            // The profile has the folder on the path as soon as it is there.
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.4.0");
            let own = computer.own();
            let path = own.parent().unwrap().into();
            let after = Environment([("PATH".into(), path)].into());
            let report = computer.desk(&brought).look(|| after);
            assert!(own.exists() && report.path_advice.is_none());
        }

        #[test]
        fn what_the_studio_brought_is_taken_away_again() {
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.4.0");
            computer.look(&brought);
            remove(&computer.places).unwrap();
            assert!(!computer.own().exists());
            assert!(!Note::file(&computer.places).exists());
            // Somebody else's was never the Studio's to take.
            let theirs = computer.program("on-path/electricity", "0.5.0");
            computer.look(&brought);
            remove(&computer.places).unwrap();
            assert!(theirs.exists());
        }

        #[test]
        fn what_the_studio_notes_is_the_persons_alone() {
            let computer = Computer::new();
            let brought = computer.program("studio/electricity", "0.4.0");
            computer.look(&brought);
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&computer.places.studio_state), 0o700);
            assert_eq!(mode(&Note::file(&computer.places)), 0o600);
        }
    }
}
