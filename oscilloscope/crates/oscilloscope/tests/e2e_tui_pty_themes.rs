//! PTY test for the user's own themes (issue #1023), on the Runs that
//! bare `osi` opens: it needs no engine.

mod support;

use std::ffi::OsStr;
use std::time::Duration;

use support::{
    AutoKill, TestHome, drain_continuously, open_pty, send_bytes, spawn_osi_on_pty_with_env,
    wait_for_screen_texts, wait_with_timeout,
};

const WAIT: Duration = Duration::from_secs(20);

fn find(haystack: &[u8], needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// `OSI_THEME` names a file's theme, which paints the screen in its own
/// colours; `T` goes on to the next own one and then to `terminal`. A
/// bad file is a line ahead of the screen, not over it.
#[test]
fn own_themes_are_painted_and_t_goes_through_them() {
    let home = TestHome::new();
    let themes = home.path().join(".config/circuitry/themes");
    std::fs::create_dir_all(&themes).unwrap();
    let write = |name: &str, text: &str| std::fs::write(themes.join(name), text).unwrap();
    write(
        "ink.toml",
        "base = \"nord\"\n[colors]\nbackground = \"#0b1621\"\n",
    );
    write("paper.toml", "base = \"gruvbox-light\"\n");
    write("bad.toml", "base = \"nord\"\n[colors]\ntext = \"white\"\n");

    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let env = [
        ("OSI_THEME", OsStr::new("ink")),
        ("COLORTERM", OsStr::new("truecolor")),
        ("NO_COLOR", OsStr::new("")),
    ];
    let osi = AutoKill::new(spawn_osi_on_pty_with_env(&home, &slave, &[], &env));
    let mut press_t_for = |banner: &str| {
        send_bytes(&mut master, b"T");
        let screen = wait_for_screen_texts(&captured, &[banner], WAIT);
        assert!(screen.contains(banner), "{banner:?} isn't in:\n{screen}");
    };
    let screen = wait_for_screen_texts(&captured, &["Nothing Running"], WAIT);
    assert!(!screen.contains("bad.toml"), "{screen}");
    press_t_for("theme: paper");
    press_t_for("theme: terminal");
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), Duration::from_secs(30));
    assert!(status.success(), "{status:?}");

    let raw = captured.lock().unwrap().clone();
    let problem = find(&raw, "bad.toml:3: text needs a colour").expect("the bad file's line");
    let opened = find(&raw, "\u{1b}[?1049h").expect("the alternate screen");
    assert!(problem < opened, "the line is ahead of the screen");
    assert!(
        find(&raw, "48;2;11;22;33").is_some(),
        "ink's own background"
    );
}
