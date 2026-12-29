//! The environment of the person's own shell. An app that is opened from the Dock or a menu doesn't
//! have what a profile sets: `PATH`, and the keys of the providers. Its values are never logged.

use std::collections::BTreeMap;
use std::ffi::OsString;
#[cfg(unix)]
use std::path::Path;
use std::time::Duration;

/// Names and values. It has no `Debug`, so that no value can end in a message.
#[derive(Clone, Default, PartialEq)]
pub struct Environment(pub BTreeMap<OsString, OsString>);

impl Environment {
    /// This process's own.
    pub fn of_this_process() -> Self {
        let own = Environment(std::env::vars_os().collect());
        #[cfg(unix)]
        if let Ok(program) = std::env::current_exe() {
            return own.outside_the_appimage(&program);
        }
        own
    }

    /// An AppImage starts its program with variables that lead into the image, for the libraries
    /// that it has with it. Nothing that the Studio starts may find those: an `LD_LIBRARY_PATH` or
    /// a `PYTHONHOME` from there breaks the computer's own programs, and `PATH` would have the
    /// Studio's own electricity, for as long as the window is open.
    #[cfg(unix)]
    fn outside_the_appimage(mut self, program: &Path) -> Self {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let Some(image) = self.0.get(&OsString::from("APPDIR")).cloned() else {
            return self;
        };
        if image.is_empty() || !program.starts_with(&image) {
            return self;
        }
        for name in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
            self.0.remove(&OsString::from(name));
        }
        self.0.retain(|_, value| {
            let entries = value.as_bytes().split(|byte| *byte == b':');
            let (inside, outside): (Vec<&[u8]>, Vec<&[u8]>) =
                entries.partition(|entry| entry.starts_with(image.as_bytes()));
            if inside.is_empty() {
                return true;
            }
            let outside = outside.join(&b':');
            *value = OsString::from_vec(outside);
            value.as_bytes().iter().any(|byte| *byte != b':')
        });
        self
    }

    /// The value of *name*. On Windows a name is the same in any case, and `PATH` is mostly `Path`.
    pub fn get(&self, name: &str) -> Option<OsString> {
        if let Some(value) = self.0.get(&OsString::from(name)) {
            return Some(value.clone());
        }
        let is_it = |other: &OsString| cfg!(windows) && other.eq_ignore_ascii_case(name);
        let mut variables = self.0.iter();
        variables
            .find(|(other, _)| is_it(other))
            .map(|(_, value)| value.clone())
    }
}

/// How long the shell may take: a profile that asks something never ends.
pub const TIME_LIMIT: Duration = Duration::from_secs(5);

/// What the login shell has, or this process's own environment when it doesn't answer in time. On
/// Windows a program always has the whole environment. It takes as long as the profile does, so it
/// is asked once, and never from the window's own thread.
pub fn environment(time_limit: Duration) -> Environment {
    let own = Environment::of_this_process();
    #[cfg(unix)]
    if let Some(theirs) = unix::ask(&["-l", "-i"], &own, time_limit) {
        return theirs;
    }
    #[cfg(windows)]
    let _ = time_limit;
    own
}

/// What a terminal has that is opened now. On macOS it starts a login shell. On Linux it doesn't: it
/// has what was there when the person logged in, and what the shell's own file adds to that.
pub fn of_a_new_terminal(time_limit: Duration) -> Environment {
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(theirs) = unix::ask(&["-i"], &Environment::of_this_process(), time_limit) {
        return theirs;
    }
    environment(time_limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn nothing_leads_into_the_appimage() {
        let variables = [
            ("APPDIR", "/tmp/.mount_a"),
            ("APPIMAGE", "/home/me/Studio.AppImage"),
            (
                "PATH",
                "/tmp/.mount_a/usr/bin/:/tmp/.mount_a/bin/:/usr/bin:/bin",
            ),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_a/usr/lib/:/tmp/.mount_a/lib/:",
            ),
            ("PYTHONHOME", "/tmp/.mount_a/usr/"),
            ("XDG_DATA_DIRS", "/tmp/.mount_a/usr/share/:/usr/share/"),
            ("LS_COLORS", "di=34:ln=35:"),
            ("EMPTY", ""),
        ];
        let variables = variables.map(|(name, value)| (name.into(), value.into()));
        let environment = Environment(variables.into());
        let program = Path::new("/tmp/.mount_a/usr/bin/circuitry-studio");
        let outside = environment.clone().outside_the_appimage(program);
        let expected = [
            ("PATH", "/usr/bin:/bin"),
            ("XDG_DATA_DIRS", "/usr/share/"),
            ("LS_COLORS", "di=34:ln=35:"),
            ("EMPTY", ""),
        ];
        let expected = expected.map(|(name, value)| (name.into(), value.into()));
        assert!(outside.0 == expected.into());
        // Somebody's own variable of that name says nothing about this program.
        let elsewhere = environment
            .clone()
            .outside_the_appimage(Path::new("/usr/bin/studio"));
        assert!(elsewhere == environment);
    }

    #[test]
    fn a_name_is_the_same_in_any_case_only_on_windows() {
        let environment = Environment([("Path".into(), "folder".into())].into());
        assert_eq!(environment.get("Path").unwrap(), "folder");
        assert_eq!(environment.get("PATH").is_some(), cfg!(windows));
        assert!(environment.get("PATHS").is_none());
    }
}

#[cfg(unix)]
mod unix {
    use std::io::Read;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    use super::*;

    /// Around the answer: a profile may print something itself.
    const MARK: &str = "--circuitry-studio-environment--";
    /// What says something about that shell, and nothing about the person's settings.
    const ABOUT_THE_SHELL: [&str; 4] = ["PWD", "OLDPWD", "SHLVL", "_"];

    pub fn ask(how: &[&str], own: &Environment, time_limit: Duration) -> Option<Environment> {
        let shell = own.get("SHELL").filter(|shell| !shell.is_empty());
        let otherwise = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/sh"
        };
        let mut command = Command::new(shell.unwrap_or_else(|| otherwise.into()));
        // `-i` too: many people set their `PATH` in `.zshrc` or `.bashrc`.
        command
            .args(how)
            .arg("-c")
            .arg(format!(
                "printf %s {MARK}; /usr/bin/env -0; printf %s {MARK}"
            ))
            .env_clear()
            .envs(&own.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: `setsid` is async-signal-safe. A session of its own has no terminal, which an
        // interactive shell would otherwise wait for in the background.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = command.spawn().ok()?;
        let mut output = child.stdout.take()?;
        let (sender, answer) = mpsc::channel();
        std::thread::spawn(move || {
            // Up to the second mark: something that the profile started can keep the pipe open.
            let (mut text, mut part) = (Vec::new(), [0; 8192]);
            while let Ok(length @ 1..) = output.read(&mut part) {
                text.extend_from_slice(&part[..length]);
                if let Some(environment) = between_marks(&text) {
                    let _ = sender.send(environment);
                    return;
                }
            }
        });
        let answer = answer.recv_timeout(time_limit).ok();
        // Whatever it still does, it is not needed any more.
        let _ = oscilloscope_core::system::end_now(child.id());
        let _ = child.wait();
        answer
    }

    fn between_marks(text: &[u8]) -> Option<Environment> {
        let find = |text: &[u8]| {
            let mut windows = text.windows(MARK.len());
            windows.position(|part| part == MARK.as_bytes())
        };
        let text = &text[find(text)? + MARK.len()..];
        let text = &text[..find(text)?];
        let variables = text.split(|byte| *byte == 0).filter_map(|variable| {
            let equals = variable.iter().position(|byte| *byte == b'=')?;
            let owned = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
            Some((owned(&variable[..equals]), owned(&variable[equals + 1..])))
        });
        let mut variables: BTreeMap<OsString, OsString> = variables.collect();
        for name in ABOUT_THE_SHELL {
            variables.remove(&OsString::from(name));
        }
        (!variables.is_empty()).then_some(Environment(variables))
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        use super::*;

        /// A `$SHELL` that does *profile* and then what it is told.
        fn with_shell(profile: &str) -> (tempfile::TempDir, Environment) {
            let folder = tempfile::tempdir().unwrap();
            let shell = folder.path().join("shell");
            let script = format!("#!/bin/sh\n{profile}\neval \"$4\"\n");
            std::fs::write(&shell, script).unwrap();
            std::fs::set_permissions(&shell, PermissionsExt::from_mode(0o755)).unwrap();
            let own = [("SHELL".into(), shell.into()), ("OWN".into(), "1".into())];
            (folder, Environment(own.into()))
        }

        #[test]
        fn what_the_profile_sets_is_there_and_what_it_prints_is_not() {
            let profile = "echo Welcome=back; export KEY='two\nlines=x'; PATH=/theirs:$PATH";
            let (_folder, own) = with_shell(&format!("{profile}; export PATH"));
            let theirs = ask(&["-l", "-i"], &own, Duration::from_secs(30)).unwrap();
            assert_eq!(theirs.get("KEY").unwrap(), "two\nlines=x");
            assert_eq!(theirs.get("OWN").unwrap(), "1");
            let path = theirs.get("PATH").unwrap().into_string().unwrap();
            assert!(path.starts_with("/theirs:"));
            assert!(theirs.get("Welcome").is_none() && theirs.get("SHLVL").is_none());
        }

        #[test]
        fn a_profile_that_never_ends_is_given_up() {
            let (_folder, own) = with_shell("sleep 60");
            let started = Instant::now();
            assert!(ask(&["-l", "-i"], &own, Duration::from_millis(300)).is_none());
            assert!(started.elapsed() < Duration::from_secs(30));
        }
    }
}
