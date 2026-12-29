//! The folders the Studio shares with electricity, `cof` and osi.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oscilloscope_core::{history, registry};

/// Where things are for one person. The environment is the one that
/// [`crate::shell::environment`] gives, so that osi in a terminal looks in the same places.
#[derive(Debug, Clone, PartialEq)]
pub struct Places {
    pub home: PathBuf,
    /// The Studio's part of Circuitry's state folder: each run's own folder, and what it installed.
    pub studio_state: PathBuf,
    /// osi's registry of runs.
    pub registry: PathBuf,
    /// osi's history of runs.
    pub history: PathBuf,
    /// The questions of all runs that wait for a person.
    pub questions: PathBuf,
}

impl Places {
    pub fn new(home: &Path, variable: impl Fn(&str) -> Option<OsString>) -> Self {
        let questions = electricity_ask::folder::questions_dir_of(Some(home), &variable);
        let folder = |name: &str| variable(name).filter(|value| !value.is_empty());
        let folder = |name: &str| folder(name).map(PathBuf::from);
        let state = folder("XDG_STATE_HOME");
        let state_home = state.clone().unwrap_or_else(|| home.join(".local/state"));
        let osi = state_home.join("circuitry").join("osi");
        let registry = registry::resolve_runs_dir(
            folder("OSI_RUNS_DIR").as_deref(),
            folder("XDG_RUNTIME_DIR").as_deref(),
            state.as_deref(),
            Some(home),
        );
        let history = history::resolve_history_dir(
            folder("OSI_HISTORY_DIR").as_deref(),
            state.as_deref(),
            Some(home),
        );
        Places {
            home: home.to_path_buf(),
            studio_state: state_home.join("circuitry").join("studio"),
            registry: registry.unwrap_or_else(|| osi.join("runs")),
            history: history.unwrap_or_else(|| osi.join("history")),
            questions: questions.unwrap_or_else(|_| state_home.join("circuitry").join("questions")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_are_osis_and_follow_the_same_variables() {
        let home = Path::new("home");
        let places = Places::new(home, |_| None);
        let osi = home.join(".local/state").join("circuitry").join("osi");
        assert_eq!(places.registry, osi.join("runs"));
        assert_eq!(places.history, osi.join("history"));
        let state = home.join(".local").join("state").join("circuitry");
        assert_eq!(places.questions, state.join("questions"));
        let places = Places::new(home, |name| {
            Some(match name {
                "OSI_RUNS_DIR" => "runs".into(),
                "XDG_STATE_HOME" => "state".into(),
                _ => return None,
            })
        });
        assert_eq!(places.registry, Path::new("runs"));
        let state = Path::new("state").join("circuitry");
        assert_eq!(places.history, state.join("osi").join("history"));
        assert_eq!(places.studio_state, state.join("studio"));
    }
}
