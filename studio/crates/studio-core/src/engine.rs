//! The engines on this computer: `electricity`, which runs the documents, and `cof` for what
//! electricity can't run yet. Finds them, says which version each is, and puts the electricity
//! that comes with the Studio in place.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;

use crate::places::Places;
use crate::shell::Environment;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum EngineName {
    Electricity,
    Cof,
}

impl EngineName {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineName::Electricity => "electricity",
            EngineName::Cof => "cof",
        }
    }
}

/// The oldest version whose `run` has the flags that the Studio gives.
const NEEDED: [u64; 3] = [0, 2, 2];

/// `--version` starts Python for `cof`, which takes its time the first time.
const VERSION_TIME_LIMIT: Duration = Duration::from_secs(20);

/// An engine that is installed.
#[derive(Debug, Clone, PartialEq)]
pub struct Engine {
    pub name: EngineName,
    pub path: PathBuf,
    /// `0.2.2`; `None` when it doesn't say.
    pub version: Option<String>,
    /// The Studio can use it. One that is too old is still named, so that the page can say so.
    pub new_enough: bool,
}

/// Finds *name*: the *chosen* file of the settings first, then `PATH`, then where people and
/// installers put it.
pub fn find(
    name: EngineName,
    chosen: Option<&Path>,
    environment: &Environment,
    home: &Path,
) -> Option<Engine> {
    let path = environment.get("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path).filter(|folder| folder.is_absolute());
    let folders = on_path.chain(usual_folders(home, environment));
    let mut files = folders.flat_map(|folder| {
        let names = file_names(name.as_str());
        names.into_iter().map(move |name| folder.join(name))
    });
    let path = chosen
        .map(Path::to_path_buf)
        .filter(|path| is_program(path))
        .or_else(|| files.find(|path| is_program(path)))?;
    let version = version_of(&path, environment);
    let new_enough = version.as_deref().and_then(numbers) >= Some(NEEDED);
    Some(Engine {
        name,
        path,
        version,
        new_enough,
    })
}

fn file_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![format!("{name}.exe")]
    } else {
        vec![name.to_string()]
    }
}

fn usual_folders(home: &Path, environment: &Environment) -> Vec<PathBuf> {
    let mut folders = vec![own_folder(home, environment)];
    if cfg!(not(windows)) {
        let system = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];
        folders.extend(system.map(PathBuf::from));
    }
    folders
}

/// Where the Studio puts electricity for this person, and a terminal finds it.
fn own_folder(home: &Path, environment: &Environment) -> PathBuf {
    if cfg!(windows) {
        let local = environment.get("LOCALAPPDATA").map(PathBuf::from);
        let local = local.unwrap_or_else(|| home.join("AppData").join("Local"));
        return local.join("Programs").join("Circuitry").join("bin");
    }
    home.join(".local").join("bin")
}

fn is_program(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let can_run = std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 != 0;
    #[cfg(windows)]
    let can_run = true;
    metadata.is_file() && can_run
}

/// The version that a program says it has: `electricity 0.2.2 (preview)` is `0.2.2`.
fn version_of(program: &Path, environment: &Environment) -> Option<String> {
    let text = output_of(program, &["--version"], environment, VERSION_TIME_LIMIT)?;
    let mut words = text.split_whitespace();
    words.find(|word| numbers(word).is_some()).map(String::from)
}

/// The three numbers of `0.3.0`, `0.3.0rc1` and `v0.3.0-rc.1`.
fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.trim_start_matches('v').splitn(3, '.');
    let mut next = || {
        let part = parts.next()?;
        let end = part.find(|c: char| !c.is_ascii_digit());
        part[..end.unwrap_or(part.len())].parse().ok()
    };
    Some([next()?, next()?, next()?])
}

/// What *program* prints, unless it fails or takes too long.
fn output_of(
    program: &Path,
    arguments: &[&str],
    environment: &Environment,
    time_limit: Duration,
) -> Option<String> {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .env_clear()
        .envs(&environment.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    oscilloscope_core::system::in_its_own_group(&mut command);
    let mut child = command.spawn().ok()?;
    let mut output = child.stdout.take()?;
    let (sender, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = output.read_to_string(&mut text);
        let _ = sender.send(read.map(|_| text));
    });
    let answer = answer.recv_timeout(time_limit);
    if answer.is_err() {
        let _ = oscilloscope_core::system::end_now(child.id());
    }
    let succeeded = child.wait().is_ok_and(|status| status.success());
    answer.ok()?.ok().filter(|_| succeeded)
}

/// What the Studio put in place: with it, it knows its own electricity from somebody else's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Installed {
    path: PathBuf,
    version: String,
    sha256: String,
}

fn note_file(places: &Places) -> PathBuf {
    places.studio_state.join("installed.json")
}

fn sha256(file: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(file)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// What came of [`install`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Install {
    /// It is in place now.
    Done,
    /// The same one was there already.
    Same,
    /// Somebody else put one there. It is replaced only when the person says so.
    NotOurs,
}

/// Puts the electricity at *from*, which came with the Studio, where a terminal finds it. An older
/// one that the Studio put there is replaced, one that somebody else put there only with
/// *replace_others*.
pub fn install(
    from: &Path,
    places: &Places,
    environment: &Environment,
    replace_others: bool,
) -> Result<Install, String> {
    let folder = own_folder(&places.home, environment);
    let to = folder.join(file_names("electricity").remove(0));
    let failed = |error: std::io::Error| format!("Can't install {}: {error}", to.display());
    let version = version_of(from, environment)
        .ok_or_else(|| format!("{} isn't an electricity that runs here", from.display()))?;
    let new = sha256(from).map_err(failed)?;
    let write_note = |path: &Path| {
        write_private(
            &note_file(places),
            &Installed {
                path: path.to_path_buf(),
                version: version.clone(),
                sha256: new.clone(),
            },
        )
        .map_err(failed)
    };
    // Also a link that leads nowhere: somebody made it.
    if std::fs::symlink_metadata(&to).is_ok() {
        let old = sha256(&to).ok();
        if old.as_ref() == Some(&new) {
            return Ok(Install::Same);
        }
        let note = std::fs::read(note_file(places)).ok();
        let note = note.and_then(|note| serde_json::from_slice::<Installed>(&note).ok());
        let ours = note.is_some_and(|note| note.path == to && Some(note.sha256) == old);
        if !ours && !replace_others {
            return Ok(Install::NotOurs);
        }
    }
    std::fs::create_dir_all(&folder).map_err(failed)?;
    let mut new_file = tempfile::NamedTempFile::new_in(&folder).map_err(failed)?;
    std::io::copy(
        &mut std::fs::File::open(from).map_err(failed)?,
        &mut new_file,
    )
    .map_err(failed)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o755);
        new_file.as_file().set_permissions(mode).map_err(failed)?;
    }
    new_file.as_file().sync_all().map_err(failed)?;
    // Windows doesn't replace a program that runs, but lets it have another name.
    #[cfg(windows)]
    {
        let old = to.with_extension("exe.old");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&to, &old);
    }
    new_file.persist(&to).map_err(|error| failed(error.error))?;
    #[cfg(windows)]
    let _ = std::fs::remove_file(to.with_extension("exe.old"));
    write_note(&to)?;
    Ok(Install::Done)
}

/// Writes *value* to a file that is the person's alone, in one step.
pub(crate) fn write_private(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    if !folder.is_dir() {
        oscilloscope_core::system::create_private_dir(folder)?;
    }
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_the_three_numbers_wherever_they_are_written() {
        assert_eq!(numbers("0.2.2"), Some([0, 2, 2]));
        assert_eq!(numbers("v0.10.0-rc.1"), Some([0, 10, 0]));
        assert_eq!(numbers("0.3.0rc1"), Some([0, 3, 0]));
        assert_eq!(numbers("(preview)"), None);
        assert!(numbers("0.10.0") > numbers("0.2.2"));
    }

    /// The files hold no program, so neither says its version: only where it is counts here.
    #[cfg(windows)]
    #[test]
    fn both_engines_are_found_in_the_path_as_windows_names_it() {
        let folder = tempfile::tempdir().unwrap();
        let environment = Environment([("Path".into(), folder.path().into())].into());
        for name in [EngineName::Electricity, EngineName::Cof] {
            let program = folder.path().join(format!("{}.exe", name.as_str()));
            std::fs::write(&program, "").unwrap();
            let home = folder.path().join("home");
            let found = find(name, None, &environment, &home).unwrap();
            assert_eq!(found.path, program);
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
                let path = folder.path().join("on-path");
                Computer {
                    environment: Environment([("PATH".into(), path.into())].into()),
                    places: Places::new(&home, |_| None),
                    folder,
                }
            }

            fn program(&self, path: &str, says: &str) -> PathBuf {
                let path = self.folder.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, format!("#!/bin/sh\necho '{says}'\n")).unwrap();
                std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
                path
            }

            fn find(&self, chosen: Option<&Path>) -> Option<Engine> {
                let home = &self.places.home;
                find(EngineName::Electricity, chosen, &self.environment, home)
            }

            fn install(&self, from: &Path, replace_others: bool) -> Install {
                install(from, &self.places, &self.environment, replace_others).unwrap()
            }
        }

        #[test]
        fn the_chosen_file_comes_before_the_path_and_the_path_before_the_usual_folders() {
            let computer = Computer::new();
            let own = computer.program("home/.local/bin/electricity", "electricity 0.4.0");
            assert_eq!(computer.find(None).unwrap().path, own);
            let on_path = computer.program("on-path/electricity", "electricity 0.3.0 (preview)");
            let found = computer.find(None).unwrap();
            assert_eq!(found.path, on_path);
            assert_eq!(found.version.as_deref(), Some("0.3.0"));
            assert!(found.new_enough);
            let chosen = computer.program("elsewhere/electricity", "electricity 0.1.9");
            let found = computer.find(Some(&chosen)).unwrap();
            assert_eq!(found.path, chosen);
            assert!(!found.new_enough);
            // A file that is gone, or can't be run, isn't one.
            std::fs::set_permissions(&chosen, PermissionsExt::from_mode(0o644)).unwrap();
            assert_eq!(computer.find(Some(&chosen)).unwrap().path, on_path);
        }

        #[test]
        fn an_engine_that_says_no_version_is_found_but_not_used() {
            let computer = Computer::new();
            computer.program("on-path/electricity", "hello");
            let found = computer.find(None).unwrap();
            assert_eq!((found.version, found.new_enough), (None, false));
        }

        #[test]
        fn the_studio_replaces_only_the_electricity_that_it_put_there() {
            let computer = Computer::new();
            let first = computer.program("first/electricity", "electricity 0.3.0");
            let second = computer.program("second/electricity", "electricity 0.4.0");
            assert_eq!(computer.install(&first, false), Install::Done);
            assert_eq!(computer.install(&first, false), Install::Same);
            assert_eq!(computer.find(None).unwrap().version.unwrap(), "0.3.0");
            assert_eq!(computer.install(&second, false), Install::Done);
            assert_eq!(computer.find(None).unwrap().version.unwrap(), "0.4.0");

            // Somebody replaces it: it isn't the Studio's any more.
            let theirs = computer.program("home/.local/bin/electricity", "electricity 0.5.0");
            assert_eq!(computer.install(&second, false), Install::NotOurs);
            assert_eq!(version_of(&theirs, &computer.environment).unwrap(), "0.5.0");
            assert_eq!(computer.install(&second, true), Install::Done);
            assert_eq!(version_of(&theirs, &computer.environment).unwrap(), "0.4.0");
        }

        #[test]
        fn a_file_that_does_not_run_here_is_not_installed() {
            let computer = Computer::new();
            let broken = computer.program("broken/electricity", "hello");
            let environment = &computer.environment;
            assert!(install(&broken, &computer.places, environment, false).is_err());
            assert!(!computer.places.home.exists());
        }

        #[test]
        fn what_the_studio_notes_is_the_persons_alone() {
            let computer = Computer::new();
            let from = computer.program("first/electricity", "electricity 0.3.0");
            computer.install(&from, false);
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&computer.places.studio_state), 0o700);
            assert_eq!(mode(&note_file(&computer.places)), 0o600);
        }
    }
}
