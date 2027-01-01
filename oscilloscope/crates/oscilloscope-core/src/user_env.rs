//! What a run finds in its environment that somebody starts from here: the engines add the person's
//! own `.env` to it, the file that `cof setup` writes.

use std::collections::HashMap;
use std::path::Path;

use electricity_config::dotenv::dotenv_values;
use electricity_platform::environment::variable_name;
use electricity_platform::run_place::{self, RunPlace};

/// Adds to *variables* what the `.env` of the person whose folder is *home* has besides.
pub fn add_user_env(home: &Path, variables: &mut HashMap<String, String>) {
    let file = home.join(".config").join("circuitry").join(".env");
    if !is_only_theirs(&file) {
        return;
    }
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    for (name, value) in dotenv_values(&text, variables) {
        let name = variable_name(name);
        variables.entry(name).or_insert(value.unwrap_or_default());
    }
}

/// Where a run is that this process starts.
pub fn run_place_here() -> RunPlace {
    let home = run_place::home_dir();
    let mut variables = run_place::variables();
    if let Some(home) = &home {
        add_user_env(home, &mut variables);
    }
    RunPlace {
        working_dir: std::env::current_dir().unwrap_or_default(),
        home,
        variables,
    }
}

/// The engines don't read an `.env` that somebody else can write to.
#[cfg(unix)]
fn is_only_theirs(file: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: `getuid` has no preconditions and never fails.
    let own = unsafe { libc::getuid() };
    std::fs::metadata(file).is_ok_and(|file| file.uid() == own && file.mode() & 0o022 == 0)
}

#[cfg(not(unix))]
fn is_only_theirs(file: &Path) -> bool {
    file.is_file()
}
