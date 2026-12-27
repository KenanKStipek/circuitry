use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitStatus};

use signal_hook::iterator::SignalsInfo;
use signal_hook::iterator::exfiltrator::WithOrigin;

use crate::registry::{PidLiveness, liveness_ps_command, pid_liveness_from_ps_result};
use crate::supervise::{ForwardSignal, SignalEvent};

/// *command* gets a process group of its own, so that a terminal's
/// Ctrl-C never reaches it, and [`ask_to_stop`] and [`end_now`] reach
/// everything it starts.
pub fn in_its_own_group(command: &mut Command) {
    command.process_group(0);
}

fn send(pid: i32, signal: libc::c_int) -> io::Result<()> {
    // SAFETY: a plain `kill`.
    match unsafe { libc::kill(pid, signal) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// What a signal for the run in process *pid* is sent to: its group
/// when it leads one, as a terminal's Ctrl-C is, and else the process
/// alone, whose group is somebody else's.
fn target(pid: u32) -> io::Result<i32> {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 0);
    let pid = pid.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: a plain `getpgid`.
    let group = unsafe { libc::getpgid(pid) };
    Ok(if group == pid { -pid } else { pid })
}

/// Asks the run in process *pid* to stop, as Ctrl-C in its terminal
/// does: `finally:` runs and the state is saved. Asked again, it ends
/// at once.
pub fn ask_to_stop(pid: u32) -> io::Result<()> {
    send(target(pid)?, libc::SIGINT)
}

/// Ends the run in process *pid* without asking.
pub fn end_now(pid: u32) -> io::Result<()> {
    send(target(pid)?, libc::SIGKILL)
}

/// Whether there is a process *pid*. Only "no such process" says no: one
/// that belongs to somebody else exists too.
pub fn is_running(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    match send(pid, 0) {
        Ok(()) => true,
        Err(error) => error.raw_os_error() != Some(libc::ESRCH),
    }
}

/// See [`crate::registry::RealLiveness`].
pub(crate) fn liveness(pid: u32) -> PidLiveness {
    pid_liveness_from_ps_result(liveness_ps_command(pid).output(), !is_running(pid))
}

/// Every process and its command line, by `ps`.
pub(crate) fn processes() -> Vec<(u32, String)> {
    let Ok(output) = crate::discovery::scan_ps_command().output() else {
        return Vec::new();
    };
    crate::discovery::parse_ps_scan(&String::from_utf8_lossy(&output.stdout))
}

/// Creates *dir*, and the folders above it that are missing, for the
/// user alone (`0700`).
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).recursive(true).create(dir)
}

/// A file that *options* creates is the user's alone (`0600`), from the
/// start.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options.mode(0o600)
}

/// The mode of *dir* when others than its owner can open it.
pub fn open_to_others(dir: &Path) -> Option<u32> {
    let mode = std::fs::metadata(dir).ok()?.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then_some(mode)
}

/// Locks *file*, and whether that worked: `false` when another process
/// has it.
pub(crate) fn try_lock(file: &File) -> io::Result<bool> {
    // SAFETY: a plain `flock` on a descriptor that is open.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EWOULDBLOCK) => Ok(false),
        _ => Err(error),
    }
}

/// Gives back what [`try_lock`] got.
pub(crate) fn unlock(file: &File) {
    // SAFETY: as above.
    unsafe {
        libc::flock(file.as_raw_fd(), libc::LOCK_UN);
    }
}

/// What tells a file from another one that took its name.
pub(crate) fn file_identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

/// The exit code of a process that ended with *status*: a signal is
/// `128 + signum`, as `cof` has it (129 SIGHUP, 130 SIGINT, 143 SIGTERM).
pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    let signal = || status.signal().map(|signal| 128 + signal);
    status.code().or_else(signal).unwrap_or(1)
}

fn raw(signal: ForwardSignal) -> libc::c_int {
    match signal {
        ForwardSignal::Int => libc::SIGINT,
        ForwardSignal::Term => libc::SIGTERM,
        ForwardSignal::Hup => libc::SIGHUP,
    }
}

fn from_raw(raw: libc::c_int) -> Option<ForwardSignal> {
    match raw {
        libc::SIGINT => Some(ForwardSignal::Int),
        libc::SIGTERM => Some(ForwardSignal::Term),
        libc::SIGHUP => Some(ForwardSignal::Hup),
        _ => None,
    }
}

/// The signals that reach this process.
// `WithOrigin`, not the plain `SignalOnly` alias: the sender's pid and
// `si_code` a `SignalEvent` needs are only ever available at the point
// signal-hook itself reads the real `siginfo_t`, never
// reconstructable from a bare signal number read back out later.
pub(crate) struct Signals(SignalsInfo<WithOrigin>);

impl Signals {
    pub(crate) fn new() -> io::Result<Self> {
        SignalsInfo::<WithOrigin>::new([libc::SIGINT, libc::SIGTERM, libc::SIGHUP]).map(Signals)
    }

    /// Every one that came since the last call, repeated ones too.
    pub(crate) fn pending(&mut self) -> Vec<SignalEvent> {
        let events = self.0.pending().filter_map(|origin| {
            Some(SignalEvent {
                signal: from_raw(origin.signal)?,
                sender_pid: origin.process.map(|process| process.pid),
                cause: format!("{:?}", origin.cause),
            })
        });
        events.collect()
    }
}

/// Sends *signal* to the whole process group that *pid* leads.
pub(crate) fn forward(pid: u32, signal: ForwardSignal) {
    let _ = send(-(pid as i32), raw(signal));
}

/// Ends the whole process group that *pid* leads.
pub(crate) fn kill_group(pid: u32) {
    let _ = send(-(pid as i32), libc::SIGKILL);
}
