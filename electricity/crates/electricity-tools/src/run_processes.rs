//! Every process that the run has started and that still runs, so that a
//! second SIGINT/SIGTERM can end them all before it ends this one
//! (`core/cancellation.py::CancellationToken`'s `starting`, `track` and
//! `end_process`).
//!
//! Not only those of a `finally:`, whose token no signal sets: the second
//! signal can come before the run has seen the first one, and ended what its
//! body had running.
//!
//! And the temporary folders whose content must not outlive the run, since
//! nothing is dropped any more after a second signal.

use crate::ToolError;
use crate::agent_cli::TempDirGuard;
use crate::subprocess_tool::temp_dir_error;
use electricity_platform::process as platform;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long the end waits for processes that are just being started. A start
/// is over in milliseconds, unless its program is on a disk that doesn't
/// answer.
const START_WAIT: Duration = Duration::from_secs(5);

/// How long [`kill_groups`] goes on.
const GROUP_END: Duration = Duration::from_secs(1);

static OF_THIS_RUN: RunProcesses = RunProcesses::new();

struct RunProcesses {
    list: Mutex<List>,
    changed: Condvar,
}

struct List {
    running: Vec<Process>,
    folders: Vec<PathBuf>,
    /// How many are being started: not in `running` yet. Or folders that are
    /// being filled or removed.
    starting: usize,
    /// This process ends next. Nobody gets out of [`RunProcesses::lock`].
    is_ending: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Process {
    pid: u32,
    /// Whether it is the leader of a process group of its own.
    has_own_group: bool,
}

/// One process in the list, until this is dropped.
pub(crate) struct Listed {
    all: &'static RunProcesses,
    process: Option<Process>,
}

/// Starts a process with *start*, which also gives its pid, and has it in the
/// list from its first moment on.
pub(crate) fn start<T, E>(
    has_own_group: bool,
    start: impl FnOnce() -> Result<(T, Option<u32>), E>,
) -> Result<(T, Listed), E> {
    OF_THIS_RUN.start(has_own_group, start)
}

/// A folder in [`List::folders`], until this is dropped, which removes it.
pub(crate) struct ListedFolder {
    all: &'static RunProcesses,
    folder: Option<TempDirGuard>,
}

impl ListedFolder {
    pub(crate) fn path(&self) -> &Path {
        self.folder
            .as_ref()
            .map_or(Path::new(""), TempDirGuard::path)
    }
}

/// `core/cancellation.py::temporary_folder`: a new folder that only its user
/// can open, with what *fill* writes into it.
pub(crate) fn temporary_folder(
    fill: impl FnOnce(&Path) -> Result<(), ToolError>,
) -> Result<ListedFolder, ToolError> {
    OF_THIS_RUN.temporary_folder(fill)
}

/// Kills every process of the run, and removes each [`temporary_folder`]. The
/// caller must end this process next: a thread whose step's process dies here,
/// or that is about to start another one, goes no further, so nothing records
/// that step's end.
///
/// For a process that is being started this waits until it is, since it can't
/// be killed before, and would stay.
pub fn kill_every_process() {
    OF_THIS_RUN.kill_every_one();
}

/// Kills the process groups with these leaders until nothing is left of them.
/// One kill can miss what a member is just forking. The leaders' exit codes
/// are lost.
pub(crate) fn kill_groups(mut leaders: Vec<u32>) {
    let until = Instant::now() + GROUP_END;
    loop {
        leaders.retain(|pid| !platform::kill_own_group_and_look(*pid));
        if leaders.is_empty() || Instant::now() >= until {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl RunProcesses {
    const fn new() -> Self {
        RunProcesses {
            list: Mutex::new(List {
                running: Vec::new(),
                folders: Vec::new(),
                starting: 0,
                is_ending: false,
            }),
            changed: Condvar::new(),
        }
    }

    /// The list, for a thread that goes on with the run afterwards.
    fn lock(&self) -> MutexGuard<'_, List> {
        let mut list = self.lock_even_at_the_end();
        while list.is_ending {
            list = self
                .changed
                .wait(list)
                .unwrap_or_else(PoisonError::into_inner);
        }
        list
    }

    fn lock_even_at_the_end(&self) -> MutexGuard<'_, List> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start<T, E>(
        &'static self,
        has_own_group: bool,
        start: impl FnOnce() -> Result<(T, Option<u32>), E>,
    ) -> Result<(T, Listed), E> {
        let mut starting = self.not_yet_the_end();
        let (child, pid) = start()?;
        starting.started = pid.map(|pid| Process { pid, has_own_group });
        let process = starting.started;
        drop(starting);
        Ok((child, Listed { all: self, process }))
    }

    fn temporary_folder(
        &'static self,
        fill: impl FnOnce(&Path) -> Result<(), ToolError>,
    ) -> Result<ListedFolder, ToolError> {
        // A second signal waits until the folder has all that is written into
        // it: a file that comes while it is being removed would stay.
        let until_filled = self.not_yet_the_end();
        let folder = TempDirGuard::new("tmp").map_err(|err| temp_dir_error(&err))?;
        self.lock_even_at_the_end()
            .folders
            .push(folder.path().to_path_buf());
        let filled = fill(folder.path());
        let folder = ListedFolder {
            all: self,
            folder: Some(folder),
        };
        // First: what removes the folder after an error waits for the end too.
        drop(until_filled);
        filled.map(|()| folder)
    }

    /// Has the end wait until this is dropped. Once that has begun, a thread
    /// that calls this goes no further.
    fn not_yet_the_end(&'static self) -> Starting {
        self.lock().starting += 1;
        Starting {
            all: self,
            started: None,
        }
    }

    fn kill_every_one(&self) {
        let mut list = self.lock_even_at_the_end();
        list.is_ending = true;
        let (list, _) = self
            .changed
            .wait_timeout_while(list, START_WAIT, |list| list.starting > 0)
            .unwrap_or_else(PoisonError::into_inner);
        let mut groups = Vec::new();
        for process in &list.running {
            match process.has_own_group {
                true => groups.push(process.pid),
                false => platform::kill_group(process.pid),
            }
        }
        kill_groups(groups);
        for folder in &list.folders {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// The start of one process, over when this is dropped: also when it failed.
struct Starting {
    all: &'static RunProcesses,
    started: Option<Process>,
}

impl Drop for Starting {
    fn drop(&mut self) {
        let mut list = self.all.lock_even_at_the_end();
        list.starting -= 1;
        list.running.extend(self.started);
        self.all.changed.notify_all();
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        let mut list = self.all.lock();
        if let Some(at) = list.running.iter().position(|p| Some(*p) == self.process) {
            list.running.swap_remove(at);
        }
    }
}

impl Drop for ListedFolder {
    fn drop(&mut self) {
        let path = self.path().to_path_buf();
        let _until_removed = self.all.not_yet_the_end();
        drop(self.folder.take());
        let mut list = self.all.lock_even_at_the_end();
        list.folders.retain(|folder| *folder != path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};
    use std::sync::mpsc::channel;

    /// A list that ends without the rest of this program.
    fn some_run() -> &'static RunProcesses {
        Box::leak(Box::new(RunProcesses::new()))
    }

    fn start_a_sleep() -> std::io::Result<(Child, Option<u32>)> {
        let mut command = Command::new("sleep");
        command.arg("60");
        platform::prepare(&mut command, true);
        let child = command.spawn()?;
        platform::started(child.id())?;
        let pid = child.id();
        Ok((child, Some(pid)))
    }

    /// Whether *child* has ended, or does within 30 seconds. It is ended then.
    fn is_ended(mut child: Child) -> bool {
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            // (An error says that it was waited for already.)
            if !matches!(child.try_wait(), Ok(None)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        let _ = child.wait();
        false
    }

    #[test]
    fn the_end_waits_for_a_process_that_is_being_started_and_kills_it() {
        let run = some_run();
        let (is_starting, starts) = channel();
        let (has_started, started) = channel();
        std::thread::spawn(move || {
            let start = || {
                is_starting.send(()).unwrap();
                while !run.lock_even_at_the_end().is_ending {
                    std::thread::yield_now();
                }
                start_a_sleep()
            };
            let (child, listed) = run.start(true, start).unwrap();
            has_started.send(child).unwrap();
            drop(listed);
        });
        starts.recv().unwrap();
        run.kill_every_one();
        assert!(is_ended(started.recv().unwrap()));
    }

    #[test]
    fn no_process_starts_once_the_end_has_begun() {
        let run = some_run();
        run.kill_every_one();
        let (has_started, started) = channel();
        std::thread::spawn(move || {
            let start = || {
                has_started.send(()).unwrap();
                Err::<((), Option<u32>), ()>(())
            };
            run.start(true, start).err()
        });
        assert!(started.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn a_start_that_fails_holds_nothing_up() {
        let run = some_run();
        let failed = run.start(true, || Err::<((), Option<u32>), _>("no such program"));
        assert_eq!(failed.err(), Some("no such program"));
        let begin = Instant::now();
        run.kill_every_one();
        assert!(begin.elapsed() < START_WAIT);
    }

    #[test]
    fn a_process_that_is_let_go_is_left_alone() {
        let run = some_run();
        let (mut child, listed) = run.start(true, start_a_sleep).unwrap();
        drop(listed);
        run.kill_every_one();
        assert!(matches!(child.try_wait(), Ok(None)));
        platform::kill_group(child.id());
        assert!(is_ended(child));
    }

    #[test]
    fn the_end_removes_a_folder_and_waits_for_one_that_is_being_filled() {
        let run = some_run();
        let there = run.temporary_folder(|_| Ok(())).unwrap();
        let (is_filling, fills) = channel();
        std::thread::spawn(move || {
            let fill = |folder: &Path| {
                is_filling.send(folder.to_path_buf()).unwrap();
                while !run.lock_even_at_the_end().is_ending {
                    std::thread::yield_now();
                }
                std::fs::write(folder.join("late"), "x").unwrap();
                Ok(())
            };
            // Kept: to drop it would wait for the end of this process.
            std::mem::forget(run.temporary_folder(fill).unwrap());
        });
        let filled = fills.recv().unwrap();
        let begin = Instant::now();
        run.kill_every_one();
        assert!(begin.elapsed() < START_WAIT);
        assert!(!there.path().exists());
        assert!(!filled.exists());
        std::mem::forget(there);
    }

    #[test]
    fn a_folder_is_gone_when_it_is_dropped_or_could_not_be_filled() {
        let run = some_run();
        let folder = run.temporary_folder(|_| Ok(())).unwrap();
        let path = folder.path().to_path_buf();
        assert!(path.exists());
        drop(folder);
        assert!(!path.exists());

        let mut unfilled = PathBuf::new();
        let failed = run.temporary_folder(|folder| {
            unfilled = folder.to_path_buf();
            Err(ToolError::message("no space"))
        });
        assert_eq!(failed.err().unwrap().message, "no space");
        assert!(!unfilled.exists());
        assert!(run.lock().folders.is_empty());
    }
}
