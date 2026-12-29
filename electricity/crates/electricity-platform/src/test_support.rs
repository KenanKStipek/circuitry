//! For the tests of the crates above this one, which run on both systems.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
#[cfg(unix)]
use std::{io::Write, process::Stdio};

/// How long this thread has computed. The time in which another thread or program
/// had the processor doesn't count, as it does on the clock.
fn computed() -> Duration {
    #[cfg(unix)]
    {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `time` is there for as long as the call takes.
        let got = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
        assert_eq!(got, 0, "this system doesn't say what a thread computes");
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let [mut created, mut ended, mut kernel, mut user] = [zero; 4];
        // SAFETY: the four are there for as long as the call takes.
        let got = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut created,
                &mut ended,
                &mut kernel,
                &mut user,
            )
        };
        assert_ne!(got, 0, "this system doesn't say what a thread computes");
        // In units of 100 ns.
        let ticks =
            |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }
}

/// What *work* returns, and how long this thread computed for it. What *work* has
/// other threads or programs do isn't in it.
pub fn computing_time<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let before = computed();
    let result = std::hint::black_box(work());
    (result, computed() - before)
}

/// One measurement is as many runs as take this long together. (Windows counts
/// what a thread computes in steps of 16 ms.)
const MEASURED: Duration = Duration::from_millis(if cfg!(windows) { 160 } else { 10 });

/// The time of one run of *run*, which gives it by [`computing_time`].
fn time_of_one(run: &mut dyn FnMut() -> Duration) -> Duration {
    let (mut all, mut runs) = (Duration::ZERO, 0);
    while all < MEASURED {
        all += run();
        runs += 1;
    }
    all / runs
}

/// Fails if the work of size *large* computes more than *most* times as long as
/// that of size *small*. *of_size* prepares the work of a size, which is then
/// done once in each run and gives its time by [`computing_time`], so that what
/// it needs isn't in it.
///
/// The size doubles from *small* to *large*, and the first one that is over
/// *most* already is the last: a function that has become quadratic fails in
/// seconds, where the large size itself could take it hours.
#[track_caller]
pub fn assert_grows_at_most<Work: FnMut() -> Duration>(
    most: f64,
    [small, large]: [usize; 2],
    of_size: impl Fn(usize) -> Work,
) {
    let mut of_small = of_size(small);
    // The first run also does what is done once in a program.
    let fastest = (0..3).map(|_| time_of_one(&mut of_small)).min().unwrap();
    let budget = fastest.mul_f64(most);
    let mut size = small;
    while size < large {
        size = (size * 2).min(large);
        let mut of_this = of_size(size);
        if size == large || of_this() > budget {
            let names = [small, size].map(|size| format!("size {size}"));
            compare(most, names, &mut of_small, &mut of_this);
        }
    }
}

/// Fails if *work* computes more than *most* times as long as *measure*, which is
/// another work to hold it against. Both give their time by [`computing_time`].
#[track_caller]
pub fn assert_takes_at_most(
    most: f64,
    mut measure: impl FnMut() -> Duration,
    mut work: impl FnMut() -> Duration,
) {
    let names = ["the measure", "the work"].map(String::from);
    compare(most, names, &mut measure, &mut work);
}

/// They run in turns, five times each, and the fastest of each counts: beside
/// other programs a processor is slower too. One that is over *most* gets more
/// turns, since a function that doesn't grow too fast is under it in the end, but
/// no more than three once they have computed for five seconds.
#[track_caller]
fn compare(
    most: f64,
    [small_name, large_name]: [String; 2],
    small: &mut dyn FnMut() -> Duration,
    large: &mut dyn FnMut() -> Duration,
) {
    let mut fastest = [Duration::MAX; 2];
    let mut growth = f64::INFINITY;
    let started = computed();
    for turn in 1..=20 {
        fastest[0] = fastest[0].min(time_of_one(small));
        fastest[1] = fastest[1].min(time_of_one(large));
        growth = fastest[1].as_secs_f64() / fastest[0].as_secs_f64();
        let long = turn >= 3 && computed() - started > Duration::from_secs(5);
        if long || (turn >= 5 && growth <= most) {
            break;
        }
    }
    let [small, large] = fastest;
    let times = format!(
        "{small_name} takes {small:.2?} and {large_name} {large:.2?}: \
         {growth:.2} times as long, at most {most}"
    );
    eprintln!("{times}");
    assert!(growth <= most, "{times} is right");
}

/// A file that a test wrote can be executed. On Windows, its name says that.
pub fn make_executable(_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// The variable that says where the user's own folder is.
pub const HOME_VARIABLE: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// *path*, which is `/like/this`, as a path that is whole on this system too.
pub fn whole(path: &str) -> String {
    match cfg!(windows) {
        true => format!("C:{}", path.replace('/', "\\")),
        false => path.to_string(),
    }
}

/// *text* with the separators of the paths in it as a Unix has them.
pub fn with_slashes(text: &str) -> String {
    match cfg!(windows) {
        true => text.replace('\\', "/"),
        false => text.to_string(),
    }
}

/// *text* with the separators of the paths in it that are behind *root* as a
/// Unix has them.
pub fn with_slashes_behind(text: &str, root: &str) -> String {
    let mut parts = text.split(root);
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let ends = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ':' | ')');
        let (path, rest) = part.split_at(part.find(ends).unwrap_or(part.len()));
        out.push_str(root);
        out.push_str(&with_slashes(path));
        out.push_str(rest);
    }
    out
}

/// Writes the program *name*, a shell script, into *dir*, and says what to start
/// for it. On Windows that is a batch file which has Git's `sh` run it.
pub fn write_script(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    #[cfg(windows)]
    {
        std::fs::write(&path, script).unwrap();
        let batch = path.with_extension("cmd");
        std::fs::write(&batch, format!("@sh \"%~dp0{name}\" %*\r\n")).unwrap();
        batch
    }
    // Written by a short-lived child process rather than by this test
    // process: if another test thread forked while this process held
    // the file open for writing, the forked child would hold that
    // handle until its own exec, and exec'ing the script in the
    // meantime fails with ETXTBSY ("Text file busy") on Linux. A
    // child's handle is never inherited by this process's forks.
    #[cfg(unix)]
    {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success(), "writing the fake failed");
        path
    }
}

/// A junction at *link*, which anybody may make.
#[cfg(windows)]
pub fn junction(target: &Path, link: &Path) {
    // (A `/` would start an option.)
    let [link, target] = [link, target].map(with_backslashes);
    let mut mklink = Command::new("cmd");
    let made = mklink.args(["/d", "/c", "mklink", "/J", &link, &target]);
    assert!(made.output().unwrap().status.success());
}

#[cfg(windows)]
fn with_backslashes(path: &Path) -> String {
    path.to_str().unwrap().replace('/', "\\")
}

/// A symbolic link at *link*. (On Windows, for a user who may make one: an
/// administrator, or anybody in developer mode.)
pub fn symlink(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let target = &PathBuf::from(with_backslashes(target));
        let seen_from_link = link.parent().unwrap_or(link).join(target);
        match seen_from_link.is_dir() {
            true => std::os::windows::fs::symlink_dir(target, link).unwrap(),
            false => std::os::windows::fs::symlink_file(target, link).unwrap(),
        }
    }
}

/// *command* gets nothing of this environment but what a program needs to
/// start at all: `HOME` (*home*, which is the user's folder for it) and, on
/// Windows, where the system is and what a program's name ends in.
pub fn only_home(command: &mut Command, home: &Path) {
    command.env_clear();
    command.env("HOME", home);
    #[cfg(windows)]
    {
        command.env("USERPROFILE", home);
        for name in ["SystemRoot", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
}

/// *command* gets a process group of its own, and on Windows no console.
pub fn own_group(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    crate::process::without_window(command);
}

/// Sends *signum* to the group of the process *pid* that [`own_group`] started.
/// On Windows there is only an interrupt, by [`crate::stop`].
pub fn signal_group(pid: u32, signum: i32) {
    #[cfg(unix)]
    // SAFETY: a plain `kill` of a group that a test started.
    unsafe {
        libc::kill(-(pid as libc::pid_t), signum);
    }
    #[cfg(windows)]
    {
        assert_eq!(signum, 2, "no such signal here");
        crate::stop::request(pid).unwrap();
    }
}

/// Ends the group of the process *pid* that [`own_group`] started, if it runs.
pub fn end_group(pid: u32) {
    #[cfg(unix)]
    signal_group(pid, libc::SIGKILL);
    #[cfg(windows)]
    {
        let pid = pid.to_string();
        let mut end = Command::new("taskkill");
        let _ = end.args(["/F", "/T", "/PID", &pid]).output();
    }
}

/// How long the handler of [`while_a_console_handler_runs`] takes.
#[cfg(windows)]
pub const CONSOLE_HANDLER_RUNS: Duration = Duration::from_secs(6);

/// Runs the test *name* of this test program once more, in a process that has a
/// console of its own, and fails if it fails there. `true` in that process.
#[cfg(windows)]
pub fn in_a_console_of_its_own(name: &str) -> bool {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NEW_PROCESS_GROUP};
    const INSIDE: &str = "CIRCUITRY_TEST_IN_ITS_OWN_CONSOLE";
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let mut again = Command::new(std::env::current_exe().unwrap());
    again
        .args(["--exact", name, "--nocapture"])
        .env(INSIDE, "1");
    again.creation_flags(CREATE_NEW_CONSOLE | CREATE_NEW_PROCESS_GROUP);
    let ended = again.output().unwrap();
    let said = [ended.stdout, ended.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(ended.status.success(), "{said}");
    assert!(said.contains("1 passed"), "there is no test {name}: {said}");
    false
}

/// How long *act* takes while the system calls a console handler that doesn't end
/// yet. For a process of [`in_a_console_of_its_own`], once.
#[cfg(windows)]
pub fn while_a_console_handler_runs(act: impl FnOnce()) -> Duration {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
    };
    static RUNS: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn slow(_event: u32) -> i32 {
        RUNS.store(true, Ordering::SeqCst);
        std::thread::sleep(CONSOLE_HANDLER_RUNS);
        1
    }
    // SAFETY: plain calls; `slow` is there for as long as the process is, and the
    // process group is this process's own.
    unsafe {
        assert_ne!(SetConsoleCtrlHandler(Some(slow), 1), 0);
        assert_ne!(
            GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, std::process::id()),
            0
        );
    }
    let sent = Instant::now();
    while !RUNS.load(Ordering::SeqCst) {
        assert!(sent.elapsed() < Duration::from_secs(30), "no event came");
        std::thread::sleep(Duration::from_millis(10));
    }
    let start = Instant::now();
    act();
    start.elapsed()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads every item for each of the first *times* items.
    fn read(items: &[u64], times: usize) -> Duration {
        let sum = |_| -> u64 { std::hint::black_box(items).iter().sum() };
        computing_time(|| (0..times).map(sum).fold(0, u64::wrapping_add)).1
    }

    #[test]
    fn growth_is_what_is_measured() {
        let of_size = |n| {
            let items = vec![1; n];
            move || read(&items, 100)
        };
        assert_grows_at_most(30.0, [1_000, 10_000], of_size);
    }

    #[test]
    #[should_panic(expected = "times as long, at most 30 is right")]
    fn a_quadratic_function_grows_too_fast() {
        // The large size would take it weeks.
        assert_grows_at_most(30.0, [200, 200_000_000], |n| {
            assert!(n <= 200 * 64, "the size {n} isn't needed to see it");
            let items = vec![1; n];
            move || read(&items, n)
        });
    }

    #[test]
    #[should_panic(expected = "times as long, at most 3 is right")]
    fn a_work_that_takes_too_long_fails() {
        let items = vec![1; 1_000];
        assert_takes_at_most(3.0, || read(&items, 100), || read(&items, 1_000));
    }

    #[test]
    fn a_thread_that_waits_does_not_compute() {
        let (_, took) = computing_time(|| std::thread::sleep(Duration::from_millis(500)));
        assert!(took < Duration::from_millis(250), "{took:?}");
    }
}
