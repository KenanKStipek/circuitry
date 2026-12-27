use std::ffi::{OsString, c_void};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION, STILL_ACTIVE};
use windows_sys::Win32::Storage::FileSystem::{
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, EVENT_MODIFY_STATE, GetExitCodeProcess, OpenEventW,
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    SetEvent, TerminateProcess,
};

use crate::registry::{PidLiveness, command_line_names_engine};
use crate::supervise::{ForwardSignal, SignalEvent};

/// *command* gets no console window, and is not in the console of this
/// process, whose Ctrl-C never reaches it.
pub fn in_its_own_group(command: &mut Command) {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

/// A handle that the system gave, closed when it goes out of scope; the
/// last error for none.
///
/// # Safety
/// *handle* is the caller's own, or null.
unsafe fn owned(handle: *mut c_void) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller's promise.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn done(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Asks the run in process *pid* to stop: it waits for an event with a
/// name of its own, and does what an interrupt does. Asked again, it
/// ends at once.
pub fn ask_to_stop(pid: u32) -> io::Result<()> {
    let name = format!(r"Local\circuitry-stop-{pid}");
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name ends in a zero, and the handle is owned from there on.
    unsafe {
        let event = owned(OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()))?;
        done(SetEvent(event.as_raw_handle()))
    }
}

/// Ends the run in process *pid* without asking. What it started is in
/// jobs that end with it.
pub fn end_now(pid: u32) -> io::Result<()> {
    // SAFETY: the handle is owned, and open while it is used.
    unsafe {
        let process = owned(OpenProcess(PROCESS_TERMINATE, 0, pid))?;
        done(TerminateProcess(process.as_raw_handle(), 1))
    }
}

/// The program that the process *pid* runs, or `None` when it has ended.
fn program_of(pid: u32) -> io::Result<Option<PathBuf>> {
    let mut name = vec![0u16; 32768];
    let mut length = name.len() as u32;
    let mut code = 0;
    // SAFETY: the handle is owned, and the buffer is as long as it says.
    unsafe {
        let process = owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
        done(GetExitCodeProcess(process.as_raw_handle(), &mut code))?;
        if code != STILL_ACTIVE as u32 {
            return Ok(None);
        }
        let handle = process.as_raw_handle();
        done(QueryFullProcessImageNameW(
            handle,
            0,
            name.as_mut_ptr(),
            &mut length,
        ))?;
    }
    Ok(Some(OsString::from_wide(&name[..length as usize]).into()))
}

fn is_no_process(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
}

/// Whether there is a process *pid*. Only "no such process" says no: one
/// that belongs to somebody else exists too.
pub fn is_running(pid: u32) -> bool {
    match program_of(pid) {
        Ok(program) => program.is_some(),
        Err(error) => !is_no_process(&error),
    }
}

/// See [`crate::registry::RealLiveness`]. Windows doesn't give a
/// process's command line away: its program says whether it can be an
/// engine, and any Python can be `cof`.
pub(crate) fn liveness(pid: u32) -> PidLiveness {
    let program = match program_of(pid) {
        Ok(Some(program)) => program,
        Ok(None) => return PidLiveness::Gone,
        Err(error) if is_no_process(&error) => return PidLiveness::Gone,
        Err(_) => return PidLiveness::Unknown,
    };
    let name = program.file_stem().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    if name.starts_with("python") || command_line_names_engine(&name) {
        return PidLiveness::Alive;
    }
    PidLiveness::Recycled
}

/// None: there is no `ps`, and the registry has the runs that osi and
/// the Studio started.
pub(crate) fn processes() -> Vec<(u32, String)> {
    Vec::new()
}

/// Creates *dir* and the folders above it that are missing. They are the
/// user's alone by where they are: in the user's profile folder.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// The same for a file.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// `None`: a mode says nothing here.
pub fn open_to_others(_dir: &Path) -> Option<u32> {
    None
}

/// Locks *file*, and whether that worked: `false` when another process
/// has it.
pub(crate) fn try_lock(file: &File) -> io::Result<bool> {
    // SAFETY: the file is open, and nothing waits for the lock, so the
    // OVERLAPPED is not used after the call.
    let locked = done(unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut OVERLAPPED::default(),
        )
    });
    match locked {
        Ok(()) => Ok(true),
        Err(error) if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Gives back what [`try_lock`] got.
pub(crate) fn unlock(file: &File) {
    // SAFETY: as above.
    unsafe {
        UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut OVERLAPPED::default());
    }
}

/// What tells a file from another one that took its name: when it was
/// created. A name that is taken over within seconds can keep that time
/// here; the readers also look at the length and the first line.
pub(crate) fn file_identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.creation_time(), 0)
}

/// The exit code of a process that ended with *status*.
pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

/// There are no signals here.
pub(crate) struct Signals;

impl Signals {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Signals)
    }

    pub(crate) fn pending(&mut self) -> Vec<SignalEvent> {
        Vec::new()
    }
}

/// Asks the run in process *pid* to stop, whatever the *signal*.
pub(crate) fn forward(pid: u32, _signal: ForwardSignal) {
    let _ = ask_to_stop(pid);
}

/// Ends the run in process *pid*.
pub(crate) fn kill_group(pid: u32) {
    let _ = end_now(pid);
}
