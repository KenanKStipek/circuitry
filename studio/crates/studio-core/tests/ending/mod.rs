//! Ends the runs that a test leaves behind. A run goes on when the Studio ends, and one that asks
//! something waits for ever. Nothing of a test runs any more when its program is ended from outside
//! (by Ctrl-C, or because it took too long), so a second process waits for that.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use oscilloscope_core::{registry, system};
use serde_json::Value;
use studio_core::places::Places;

/// So long a run has to stop its tools.
const STOPS_WITHIN: Duration = Duration::from_secs(10);

const IS_THE_SECOND: &str = "STUDIO_TEST_WAITS_FOR_THE_END";

/// The second process's input, which ends with this process, however that ends.
static SECOND: LazyLock<Mutex<ChildStdin>> = LazyLock::new(|| {
    let name = "ending::waits_for_the_end_of_the_tests";
    let second = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored"])
        .env(IS_THE_SECOND, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // A Ctrl-C is for the tests alone.
        .process_group(0)
        .spawn();
    Mutex::new(second.unwrap().stdin.unwrap())
});

/// *folder* is a test's own, with a `home` in it. If the tests are ended from outside, its runs are
/// ended all the same, and it is deleted.
pub fn also_from_outside(folder: &Path) {
    let mut second = SECOND.lock().unwrap();
    writeln!(second, "{}", folder.display()).unwrap();
}

#[test]
#[ignore = "only waits for the end of the others"]
fn waits_for_the_end_of_the_tests() {
    if std::env::var_os(IS_THE_SECOND).is_none() {
        return;
    }
    let folders = std::io::read_to_string(std::io::stdin()).unwrap();
    // Nothing is deleted that isn't a test's own, whatever a line says.
    let is_of_a_test = |it: &&Path| it.is_absolute() && it.join("home").is_dir();
    for folder in folders.lines().map(Path::new).filter(is_of_a_test) {
        let home = folder.canonicalize().unwrap().join("home");
        end_runs(&Places::new(&home, |_| None));
        // A run that a test started as from a terminal ends when its question has gone.
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// Ends every run and every try that was started through the Studio with these places.
pub fn end_runs(places: &Places) {
    let mut folders = folders_in(&places.studio_state.join("runs"));
    folders.push(places.studio_state.clone());
    let tries: Vec<_> = folders
        .iter()
        .flat_map(|folder| folders_in(&folder.join("tries")))
        .collect();
    folders.extend(tries);
    // Asked twice, it ends at once, and its tools with it. Two signals that come close together can
    // be one for it.
    let started = Instant::now();
    loop {
        // Looked up each time: another program can get the number of one that is gone.
        let pids: Vec<u32> = folders.iter().filter_map(|it| process_of(it)).collect();
        if pids.is_empty() {
            return;
        }
        let is_late = started.elapsed() > STOPS_WITHIN;
        for pid in &pids {
            let _ = match is_late {
                false => system::ask_to_stop(*pid),
                true => system::end_now(*pid),
            };
        }
        if started.elapsed() > 2 * STOPS_WITHIN {
            eprintln!("a run of this test is still there: one of the processes {pids:?}");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

/// The process of the run in *folder*, if it still goes. Another program can have got the number of
/// one that is gone, but it hasn't this folder in its command line.
fn process_of(folder: &Path) -> Option<u32> {
    let note = std::fs::read(folder.join("run.json")).ok()?;
    let note: Value = serde_json::from_slice(&note).ok()?;
    let pid = note["pid"].as_u64()?.try_into().ok()?;
    if !system::is_running(pid) {
        return None;
    }
    let shown = registry::liveness_ps_command(pid).output().ok()?;
    let name = folder.file_name()?.to_str()?;
    let is_it = String::from_utf8_lossy(&shown.stdout).contains(name);
    is_it.then_some(pid)
}
