//! The engines on this computer: `electricity`, which runs the documents, and `cof` for what
//! electricity can't run yet. Finds them, and says which version each is.

use std::env::consts::EXE_SUFFIX;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use specta::Type;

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

/// The oldest one whose `run` can start from a step, and with a text in a document's place.
const NEEDED_FROM_A_STEP: [u64; 3] = [0, 4, 0];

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

impl Engine {
    pub fn starts_from_a_step(&self) -> bool {
        self.version.as_deref().and_then(numbers) >= Some(NEEDED_FROM_A_STEP)
    }

    /// Whether its `run` has `--model`. One electricity can have the version of another that hasn't.
    pub fn takes_a_model(&self, environment: &Environment) -> bool {
        let help = ["run", "--help"];
        let help = output_of(&self.path, &help, environment, None, VERSION_TIME_LIMIT);
        help.is_some_and(|help| help.contains("--model"))
    }
}

/// Finds *name*: the *chosen* file of the settings first, then `PATH`, then where people and
/// installers put it.
pub fn find(
    name: EngineName,
    chosen: Option<&Path>,
    environment: &Environment,
    home: &Path,
) -> Option<Engine> {
    let path = chosen
        .map(Path::to_path_buf)
        .filter(|path| is_program(path))
        .or_else(|| program(name.as_str(), environment, home))?;
    let version = version_of(&path, environment);
    let new_enough = version.as_deref().and_then(numbers) >= Some(NEEDED);
    Some(Engine {
        name,
        path,
        version,
        new_enough,
    })
}

/// The program that a terminal would start with *name*, or one where people put theirs.
pub(crate) fn program(name: &str, environment: &Environment, home: &Path) -> Option<PathBuf> {
    if Path::new(name).is_absolute() {
        return Some(PathBuf::from(name)).filter(|path| is_program(path));
    }
    let path = environment.get("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path).filter(|folder| folder.is_absolute());
    let folders = on_path.chain(usual_folders(home, environment));
    let mut files = folders.map(|folder| folder.join(format!("{name}{EXE_SUFFIX}")));
    files.find(|path| is_program(path))
}

pub(crate) fn file_name(name: EngineName) -> String {
    format!("{}{EXE_SUFFIX}", name.as_str())
}

fn usual_folders(home: &Path, environment: &Environment) -> Vec<PathBuf> {
    let mut folders = vec![own_folder(home, environment)];
    // A test sees nothing of the computer that it runs on.
    if cfg!(not(any(windows, test))) {
        let system = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];
        folders.extend(system.map(PathBuf::from));
    }
    folders
}

/// Where the Studio puts electricity for this person, and a terminal finds it.
pub(crate) fn own_folder(home: &Path, environment: &Environment) -> PathBuf {
    if cfg!(windows) {
        let local = environment.get("LOCALAPPDATA").map(PathBuf::from);
        let local = local.unwrap_or_else(|| home.join("AppData").join("Local"));
        return local.join("Programs").join("Circuitry").join("bin");
    }
    home.join(".local").join("bin")
}

pub(crate) fn is_program(path: &Path) -> bool {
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
pub(crate) fn version_of(program: &Path, environment: &Environment) -> Option<String> {
    let text = output_of(
        program,
        &["--version"],
        environment,
        None,
        VERSION_TIME_LIMIT,
    )?;
    let mut words = text.split_whitespace();
    words.find(|word| numbers(word).is_some()).map(String::from)
}

/// The three numbers of `0.3.0`, `0.3.0rc1` and `v0.3.0-rc.1`.
pub(crate) fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.trim_start_matches('v').splitn(3, '.');
    let mut next = || {
        let part = parts.next()?;
        let end = part.find(|c: char| !c.is_ascii_digit());
        part[..end.unwrap_or(part.len())].parse().ok()
    };
    Some([next()?, next()?, next()?])
}

/// What *program* prints, unless it fails or takes too long. It is started in *folder*, or where the
/// Studio is.
pub(crate) fn output_of(
    program: &Path,
    arguments: &[&str],
    environment: &Environment,
    folder: Option<&Path>,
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
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    oscilloscope_core::system::in_its_own_group(&mut command);
    let mut child = start(&mut command).ok()?;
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

/// Starts a program that the Studio may have put in place a moment ago. A process that another
/// thread starts at the same time holds what was being written until its own program begins, and
/// Linux doesn't run a file that somebody can still write to ("Text file busy").
pub(crate) fn start(command: &mut Command) -> std::io::Result<Child> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        match command.spawn() {
            Err(error) if error.kind() == ErrorKind::ExecutableFileBusy && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5));
            }
            started => return started,
        }
    }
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

    /// (macOS starts it all the same.)
    #[cfg(unix)]
    #[test]
    fn a_program_that_is_still_open_for_writing_starts_once_it_is_not() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("program");
        std::fs::write(&program, "#!/bin/sh\nexit 7\n").unwrap();
        std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
        let open = std::fs::OpenOptions::new().append(true).open(&program);
        let open = open.unwrap();
        let closed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(open);
        });
        let status = start(&mut Command::new(&program)).unwrap().wait().unwrap();
        assert_eq!(status.code(), Some(7));
        closed.join().unwrap();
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
        use crate::places::Places;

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
        }

        #[test]
        fn the_chosen_file_comes_before_the_path_and_the_path_before_the_usual_folders() {
            let computer = Computer::new();
            let own = computer.program("home/.local/bin/electricity", "electricity 0.4.0");
            let found = computer.find(None).unwrap();
            assert_eq!(found.path, own);
            assert!(found.starts_from_a_step());
            let on_path = computer.program("on-path/electricity", "electricity 0.3.0 (preview)");
            let found = computer.find(None).unwrap();
            assert_eq!(found.path, on_path);
            assert_eq!(found.version.as_deref(), Some("0.3.0"));
            assert!(found.new_enough && !found.starts_from_a_step());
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
    }
}
