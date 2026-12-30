//! The terminal is as it was, also after a program that ends without a word to
//! [`Screen`]. Each test starts this file again on a terminal of its own.
#![cfg(unix)]

use electricity_platform::screen::Screen;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::Duration;

const ENDS_BY: &str = "SCREEN_TEST_ENDS_BY";
/// Of an editor.
const FOLDER: &str = "SCREEN_TEST_FOLDER";
const FORM_GOES: &str = "\x1b[r\x1b8\x1b[J\x1b[?25h";
const WITHIN: Duration = Duration::from_secs(30);

/// The program: a form, and its end once a key was pressed.
#[test]
fn a_program_with_a_form() {
    let Ok(ends_by) = std::env::var(ENDS_BY) else {
        return;
    };
    let mut screen = Screen::default();
    screen.take("").expect("the terminal");
    let form = vec!["a form".to_string()];
    screen.draw(form, true).expect("the terminal");
    while !screen.is_typed() {
        std::thread::sleep(Duration::from_millis(10));
    }
    match ends_by.as_str() {
        "a panic" => panic!("the end"),
        "a panic of another thread" => {
            let _ = std::thread::spawn(|| panic!("the end")).join();
            std::process::exit(3);
        }
        "an exit from an editor" => {
            let folder = PathBuf::from(std::env::var(FOLDER).expect("a folder"));
            screen.lend();
            let editor = Command::new("sh")
                .args(["-c", "stty raw -echo; exec sleep 30"])
                .spawn()
                .expect("a shell");
            screen.an_editor_runs(editor.id(), &folder);
            let terminal = std::io::stdin().as_fd().try_clone_to_owned();
            let terminal = File::from(terminal.expect("the terminal"));
            while settings(&terminal).0[3] & libc::ICANON != 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            // SAFETY: it takes no pointer.
            let no_key = unsafe { libc::fpathconf(0, libc::_PC_VDISABLE) } as libc::cc_t;
            assert_eq!(settings(&terminal).1[libc::VQUIT], no_key);
            std::process::exit(3);
        }
        _ => std::process::exit(3),
    }
}

/// Its flags and its keys.
fn settings(terminal: &File) -> (Vec<libc::tcflag_t>, Vec<libc::cc_t>) {
    // SAFETY: the struct is plain numbers, and lives for the call.
    let found = unsafe {
        let mut found: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(terminal.as_raw_fd(), &mut found), 0);
        found
    };
    // macOS notes there that it reads again what was typed before.
    let local = found.c_lflag & !libc::PENDIN;
    let flags = vec![found.c_iflag, found.c_oflag, found.c_cflag, local];
    (flags, found.c_cc.to_vec())
}

/// The side of the one who types, and that of the program.
fn terminal() -> (File, File) {
    let mut size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut ours, mut theirs) = (0, 0);
    let (no_name, no_settings) = (std::ptr::null_mut(), std::ptr::null_mut());
    // Linux only reads it, macOS wants to be allowed to write.
    let size = &raw mut size;
    // SAFETY: both numbers and the size live for the call, and nobody else has the
    // files that it opens.
    unsafe {
        let done = libc::openpty(&mut ours, &mut theirs, no_name, no_settings, size);
        assert_eq!(done, 0, "no terminal");
        (File::from_raw_fd(ours), File::from_raw_fd(theirs))
    }
}

fn is_as_it_was_after(ends_by: &str, last: &str) {
    // Its own: another test runs at the same time.
    let name = format!("screen-test-{}-{ends_by}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::write(folder.join("answer.txt"), "typed").expect("a file");
    let (mut ours, theirs) = terminal();
    let before = settings(&theirs);
    let side = || Stdio::from(theirs.try_clone().expect("a file"));
    let mut program = Command::new(std::env::current_exe().expect("this program"))
        .args(["--exact", "a_program_with_a_form", "--nocapture"])
        .env(ENDS_BY, ends_by)
        .env(FOLDER, &folder)
        .stdin(side())
        .stdout(Stdio::null())
        .stderr(side())
        .spawn()
        .expect("this program");
    let mut reads = ours.try_clone().expect("a file");
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut read = [0; 1024];
        while let Ok(count @ 1..) = reads.read(&mut read) {
            let _ = tell.send(String::from_utf8_lossy(&read[..count]).into_owned());
        }
    });
    let wait_for = |text: &str| {
        let mut shown = String::new();
        while !shown.contains(text) {
            let more = told.recv_timeout(WITHIN);
            shown += &more.unwrap_or_else(|_| panic!("{text:?} never came: {shown:?}"));
        }
    };
    wait_for("a form");
    assert_ne!(settings(&theirs), before);
    ours.write_all(b"x").expect("the program goes on");
    // The last of what is written: no form, and the cursor is there again.
    wait_for(last);
    assert!(!program.wait().expect("its end").success());
    assert_eq!(settings(&theirs), before, "after {ends_by}");
    assert_eq!(folder.exists(), !ends_by.contains("editor"));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn the_terminal_is_as_it_was_after_a_panic() {
    is_as_it_was_after("a panic", FORM_GOES);
    is_as_it_was_after("a panic of another thread", FORM_GOES);
}

#[test]
fn the_terminal_is_as_it_was_after_an_end_without_cleanup() {
    is_as_it_was_after("an exit", FORM_GOES);
    is_as_it_was_after("an exit from an editor", "\x1b[?1049l\x1b[r\x1b[?25h");
}
