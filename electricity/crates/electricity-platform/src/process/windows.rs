//! There are no process groups here. A job object is what comes closest: a
//! process that is in one starts its children in it too, and ending the job
//! ends them all. This process has the only handles to them, and a job ends
//! with its last one, so nothing a run started outlives the run, however that
//! ends.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
    MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation, OpenJobObjectW,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, GetProcessTimes, OpenProcess, OpenThread,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, ResumeThread, THREAD_SUSPEND_RESUME, TerminateProcess,
};

/// `JOB_OBJECT_QUERY` and `JOB_OBJECT_TERMINATE`.
const LOOK_AND_END: u32 = 0x0004 | 0x0008;

/// What a process that was ended says it ended with.
const ENDED: u32 = 1;

struct Job(OwnedHandle);

#[derive(Default)]
struct Jobs {
    /// By the pid of the process that was started in it.
    running: HashMap<u32, Job>,
    /// Those whose process has ended and left others behind. They go on until
    /// this process ends.
    left: Vec<Job>,
}

static JOBS: Mutex<Option<Jobs>> = Mutex::new(None);

/// *look* at the jobs there are.
fn with_jobs<T>(look: impl FnOnce(&mut Jobs) -> T) -> T {
    let mut jobs: MutexGuard<'_, Option<Jobs>> =
        JOBS.lock().unwrap_or_else(PoisonError::into_inner);
    look(jobs.get_or_insert_default())
}

/// Before *command* starts: without a console window, and not running yet, so
/// that it can't start anything before it is in its job.
pub fn prepare(command: &mut Command, _own_session: bool) {
    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
}

/// *command* without a console window, for a test that starts one by itself.
#[doc(hidden)]
pub fn without_window(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

/// After it started: puts the process *pid* in a job and lets it run. It is
/// ended when that doesn't work.
pub fn started(pid: u32) -> io::Result<()> {
    start_in_job(pid, None)
}

/// [`started`], for one that another run may end as well.
pub fn started_as_service(pid: u32) -> io::Result<()> {
    start_in_job(pid, Some(service_name(pid)))
}

fn service_name(pid: u32) -> Vec<u16> {
    let name = format!(r"Local\circuitry-service-{pid}");
    name.encode_utf16().chain([0]).collect()
}

fn start_in_job(pid: u32, name: Option<Vec<u16>>) -> io::Result<()> {
    let process = open_process(pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE)?;
    let start = || {
        let job = Job::new(name)?;
        // SAFETY: both handles are open.
        done(unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), process.as_raw_handle()) })?;
        resume(pid)?;
        Ok(job)
    };
    match start() {
        Ok(job) => {
            with_jobs(|jobs| jobs.running.insert(pid, job));
            Ok(())
        }
        Err(err) => {
            // SAFETY: as above.
            unsafe {
                TerminateProcess(process.as_raw_handle(), ENDED);
            }
            Err(err)
        }
    }
}

/// Lets the process *pid* run, whose only thread doesn't yet.
fn resume(pid: u32) -> io::Result<()> {
    // SAFETY: the snapshot is owned, `entry` says how large it is, and each
    // thread's handle is owned while it is used.
    unsafe {
        let threads = owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(threads.as_raw_handle(), &mut entry);
        while more != 0 {
            if entry.th32OwnerProcessID == pid {
                let thread = owned(OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID))?;
                return match ResumeThread(thread.as_raw_handle()) {
                    u32::MAX => Err(io::Error::last_os_error()),
                    _ => Ok(()),
                };
            }
            more = Thread32Next(threads.as_raw_handle(), &mut entry);
        }
    }
    Err(io::Error::from(io::ErrorKind::NotFound))
}

impl Job {
    /// A new job, which ends with its last handle.
    fn new(name: Option<Vec<u16>>) -> io::Result<Self> {
        let name = name.as_ref().map_or(std::ptr::null(), |name| name.as_ptr());
        // SAFETY: the name, if there is one, ends in a zero, and `limits` is as
        // large as is said.
        unsafe {
            let job = Job(owned(CreateJobObjectW(std::ptr::null(), name))?);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            done(SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ))?;
            Ok(job)
        }
    }

    /// The job of a service that another run started.
    fn of_service(pid: u32) -> Option<Self> {
        // SAFETY: the name ends in a zero.
        unsafe { owned(OpenJobObjectW(LOOK_AND_END, 0, service_name(pid).as_ptr())) }
            .ok()
            .map(Job)
    }

    fn end(&self) {
        // SAFETY: the handle is open.
        unsafe {
            TerminateJobObject(self.0.as_raw_handle(), ENDED);
        }
    }

    fn is_running(&self) -> bool {
        // SAFETY: the handle is open, and `count` is as large as is said.
        unsafe {
            let mut count: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let known = QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut count).cast(),
                std::mem::size_of_val(&count) as u32,
                std::ptr::null_mut(),
            );
            known == 0 || count.ActiveProcesses > 0
        }
    }
}

/// The process *pid* has ended, and what it left running may go on until this
/// one ends.
pub fn let_go(pid: u32) {
    with_jobs(|jobs| {
        if let Some(job) = jobs.running.remove(&pid) {
            jobs.left.push(job);
        }
        jobs.left.retain(Job::is_running);
    });
}

/// The process *pid* is of no interest any more, and neither is anything it
/// started: that ends here.
pub fn forget(pid: u32) {
    with_jobs(|jobs| jobs.running.remove(&pid));
}

/// Ends the process *pid* with everything it started.
pub fn kill_group(pid: u32) {
    let is_ours = with_jobs(|jobs| jobs.running.get(&pid).map(Job::end)).is_some();
    if !is_ours {
        if let Some(job) = Job::of_service(pid) {
            job.end();
        }
    }
}

/// The same: a job is always the process's own.
pub fn kill_own_group(pid: u32) {
    kill_group(pid);
}

/// The same, and whether nothing is left: a job ends all at once.
pub fn kill_own_group_and_look(pid: u32) -> bool {
    kill_group(pid);
    true
}

/// Whether the process *pid* or anything it started is running, for one that
/// this run started or a service of another one.
pub fn group_is_running(pid: u32) -> bool {
    with_jobs(|jobs| jobs.running.get(&pid).map(Job::is_running))
        .or_else(|| Job::of_service(pid).map(|job| job.is_running()))
        .unwrap_or(false)
}

/// The pid that the process *pid* belongs to: that of the program which this
/// run started and which started it, or its own if it is that one.
pub fn started_by(pid: u32) -> Option<u32> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let is_in = |job: &Job| {
        let mut is_in = 0;
        // SAFETY: both handles are open.
        let known =
            unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut is_in) };
        known != 0 && is_in != 0
    };
    with_jobs(|jobs| {
        let mut running = jobs.running.iter();
        running.find(|(_, job)| is_in(job)).map(|(pid, _)| *pid)
    })
}

/// `proc.returncode`.
pub fn exit_code(status: &ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

/// When the process *pid* started, in the system's own count; `None` when there
/// is none.
pub fn start_time(pid: u32) -> io::Result<Option<String>> {
    let process = match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Ok(process) => process,
        Err(err) if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => return Ok(None),
        Err(err) => return Err(err),
    };
    // SAFETY: the handle is open, and each structure is there for the call.
    unsafe {
        let mut times: [FILETIME; 4] = std::mem::zeroed();
        let [start, exit, kernel, user] = &mut times;
        done(GetProcessTimes(
            process.as_raw_handle(),
            start,
            exit,
            kernel,
            user,
        ))?;
        let start = times[0];
        let ticks = (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime);
        Ok(Some(ticks.to_string()))
    }
}

/// How long the system has been running.
pub fn seconds_since_boot() -> u64 {
    // SAFETY: it only gives a number back.
    unsafe { GetTickCount64() / 1000 }
}

/// The program that the process *pid* runs.
pub fn image_of(pid: u32) -> Option<PathBuf> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut name = vec![0u16; 32 * 1024];
    let mut len = name.len() as u32;
    // SAFETY: the handle is open, and `len` says how large the buffer is.
    let got = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, name.as_mut_ptr(), &mut len)
    };
    (got != 0).then(|| PathBuf::from(OsString::from_wide(&name[..len as usize])))
}

/// The pids of the processes that listen on the TCP *port*.
pub fn listeners(port: u16) -> Vec<u32> {
    let is_on_port = |raw: u32| u16::from_be(raw as u16) == port;
    let mut pids = Vec::new();
    // SAFETY: the system wrote a table of the kind that was asked for, with as
    // many rows as it says, into a buffer that is aligned for it.
    unsafe {
        if let Some(buffer) = tcp_table(u32::from(AF_INET)) {
            let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
            let rows = (&raw const (*table).table).cast::<MIB_TCPROW_OWNER_PID>();
            for row in rows_of(rows, (*table).dwNumEntries) {
                if is_on_port(row.dwLocalPort) {
                    pids.push(row.dwOwningPid);
                }
            }
        }
        if let Some(buffer) = tcp_table(u32::from(AF_INET6)) {
            let table = buffer.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>();
            let rows = (&raw const (*table).table).cast::<MIB_TCP6ROW_OWNER_PID>();
            for row in rows_of(rows, (*table).dwNumEntries) {
                if is_on_port(row.dwLocalPort) {
                    pids.push(row.dwOwningPid);
                }
            }
        }
    }
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// # Safety
/// There are *count* rows at *first*, for as long as the result is used.
unsafe fn rows_of<'a, T>(first: *const T, count: u32) -> &'a [T] {
    // SAFETY: the caller's promise.
    unsafe { std::slice::from_raw_parts(first, count as usize) }
}

/// The table of listening TCP sockets of one address *family*.
fn tcp_table(family: u32) -> Option<Vec<u64>> {
    let mut size = 0;
    // (It can grow between the call that asks for its size and the next.)
    for _ in 0..8 {
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: the buffer is at least `size` bytes.
        let result = unsafe {
            GetExtendedTcpTable(
                buffer.as_mut_ptr().cast(),
                &mut size,
                0,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if result == 0 && !buffer.is_empty() {
            return Some(buffer);
        }
    }
    None
}

/// Whether Windows can start the file at *path*. There is no right to execute:
/// its name says it.
pub fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The folders in *path_variable*, a `PATH`. An empty entry is none: a program
/// is never looked for in the working directory just because a `;` is doubled.
pub fn folders_in(path_variable: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path_variable)
        .filter(|folder| !folder.as_os_str().is_empty())
        .collect()
}

/// The names that the file of the program *name* can have: as it is when it
/// ends like a program's (`PATHEXT`), or with each such ending.
pub fn file_names(name: &str) -> Vec<String> {
    let endings = std::env::var("PATHEXT").unwrap_or_default();
    let endings = match endings.is_empty() {
        true => ".COM;.EXE;.BAT;.CMD",
        false => endings.as_str(),
    };
    let endings = endings.split(';').filter(|ending| !ending.is_empty());
    let lower = name.to_lowercase();
    if endings
        .clone()
        .any(|end| lower.ends_with(&end.to_lowercase()))
    {
        return vec![name.to_string()];
    }
    endings.map(|ending| format!("{name}{ending}")).collect()
}

/// What starts *argv*. *is_shell*: it is what [`shell_command`] gave, and its
/// text goes between the quotes as it is.
///
/// A batch file (`.bat`, `.cmd`) is run by `cmd.exe`, whose quoting no text is
/// safe from. Rust starts one only with arguments that it can write so that
/// they stay what they are, and gives an error for any other.
pub fn command(argv: &[String], is_shell: bool) -> Command {
    let mut command = Command::new(program(&argv[0]));
    match argv.split_last() {
        Some((text, start)) if is_shell => {
            command.args(&start[1..]).raw_arg(format!("\"{text}\""));
        }
        _ => {
            command.args(&argv[1..]);
        }
    }
    command
}

/// The file that `PATH` and `PATHEXT` lead to for the program *name* (Rust
/// looks for `.exe` only), or *name* as it is when there is none.
fn program(name: &str) -> PathBuf {
    let has_folder = Path::new(name)
        .parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty());
    let folders: Vec<PathBuf> = match has_folder {
        true => vec![PathBuf::new()],
        false => folders_in(&std::env::var_os("PATH").unwrap_or_default()),
    };
    let files = file_names(name);
    folders
        .iter()
        .flat_map(|folder| files.iter().map(|file| folder.join(file)))
        .find(|file| is_executable(file))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// The command that has the system's shell run *text*: `/d` without what the
/// registry has it run first, and `/s` with only the outer quotes taken off.
pub fn shell_command(text: &str) -> Vec<String> {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let shell = Path::new(&system).join(r"System32\cmd.exe");
    let shell = shell.to_string_lossy().into_owned();
    let options = ["/d", "/s", "/c", text].map(String::from);
    std::iter::once(shell).chain(options).collect()
}

fn open_process(pid: u32, rights: u32) -> io::Result<OwnedHandle> {
    // SAFETY: the handle that comes back is this function's own.
    unsafe { owned(OpenProcess(rights, 0, pid)) }
}

/// # Safety
/// *handle* is the caller's own, or none.
unsafe fn owned(handle: *mut c_void) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    /// `cmd` that starts a `ping` which takes a minute, and waits for it.
    fn slow() -> std::process::Child {
        let mut slow = command(&shell_command("ping -n 60 127.0.0.1"), true);
        prepare(&mut slow, true);
        slow.stdout(Stdio::null()).spawn().unwrap()
    }

    #[test]
    fn ending_a_process_ends_what_it_started() {
        let mut child = slow();
        let pid = child.id();
        started(pid).unwrap();
        // Until the `ping` is there, too.
        let since = Instant::now();
        let count = || {
            with_jobs(|jobs| {
                let job = jobs.running[&pid].0.as_raw_handle();
                // SAFETY: as in `Job::is_running`.
                unsafe {
                    let mut count: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                    let size = std::mem::size_of_val(&count) as u32;
                    let class = JobObjectBasicAccountingInformation;
                    let into = (&raw mut count).cast();
                    QueryInformationJobObject(job, class, into, size, std::ptr::null_mut());
                    count.ActiveProcesses
                }
            })
        };
        while count() < 2 {
            assert!(since.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(20));
        }
        kill_group(pid);
        assert_eq!(child.wait().unwrap().code(), Some(ENDED as i32));
        while group_is_running(pid) {
            assert!(since.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(20));
        }
        forget(pid);
        assert!(!group_is_running(pid));
    }

    #[test]
    fn a_service_can_be_ended_by_its_pid_alone() {
        let mut child = slow();
        let pid = child.id();
        started_as_service(pid).unwrap();
        assert!(start_time(pid).unwrap().is_some());
        assert!(image_of(pid).unwrap().ends_with("cmd.exe"));
        assert_eq!(started_by(pid), Some(pid));
        assert_eq!(started_by(std::process::id()), None);
        // As another process sees it.
        let job = Job::of_service(pid).unwrap();
        assert!(job.is_running());
        job.end();
        child.wait().unwrap();
        forget(pid);
    }

    #[test]
    fn a_program_is_found_by_its_name_without_an_ending() {
        assert!(
            file_names("cmd")
                .iter()
                .any(|name| name.eq_ignore_ascii_case("cmd.exe"))
        );
        assert_eq!(file_names("cmd.exe"), ["cmd.exe"]);
        assert!(program("cmd").is_absolute());
        assert_eq!(program("no-such-program"), Path::new("no-such-program"));
        assert_eq!(folders_in(OsStr::new(r"C:\a;;C:\b;")).len(), 2);
    }

    #[test]
    fn the_shell_gets_its_text_as_it_is() {
        for (text, printed) in [
            ("echo a b", "a b"),
            (r#"echo "a  b" & echo c"#, "\"a  b\" \r\nc"),
            ("(echo a)&&(echo b)", "a\r\nb"),
        ] {
            let mut shell = command(&shell_command(text), true);
            prepare(&mut shell, true);
            let child = shell.stdout(Stdio::piped()).spawn().unwrap();
            started(child.id()).unwrap();
            let pid = child.id();
            let output = child.wait_with_output().unwrap();
            forget(pid);
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim_end(), printed);
        }
    }

    /// A batch file is run by `cmd.exe`: an argument stays one, or is refused.
    /// (What the file itself does with one is its own matter.)
    #[test]
    fn a_batch_file_gets_its_arguments_or_none() {
        let folder = std::env::temp_dir().join(format!("e-batch-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let batch = folder.join("show.cmd");
        std::fs::write(&batch, "@echo off\r\necho [%~1]\r\n").unwrap();
        let batch = batch.to_str().unwrap();
        let nothing = folder.join("nothing.cmd");
        std::fs::write(&nothing, "@exit /b 0\r\n").unwrap();
        let nothing = nothing.to_str().unwrap();
        let planted = folder.join("planted");
        for text in [
            "plain",
            "a b",
            "a & b",
            "\" & echo x> planted & \"",
            "%PATH%",
        ] {
            let mut show = command(&argv(&[nothing, text]), false);
            show.current_dir(&folder);
            let _ = show.output(); // (An error is fine, too.)
            assert!(!planted.exists(), "{text}");
        }
        let output = command(&argv(&[batch, "a b"]), false).output().unwrap();
        assert_eq!(output.stdout, b"[a b]\r\n");
        assert!(command(&argv(&[batch, "a\nb"]), false).output().is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_listener_is_found_by_its_port() {
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let Ok(listener) = std::net::TcpListener::bind(address) else {
                continue; // No IPv6 here.
            };
            let port = listener.local_addr().unwrap().port();
            assert_eq!(listeners(port), [std::process::id()], "{address}");
        }
    }
}
