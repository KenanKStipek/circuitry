//! What somebody types into the terminal that this process was started in, line by
//! line, and what may be written on one.

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::TypedLines;

/// The key that ends the input.
pub const END_KEY: &str = if cfg!(windows) {
    "Ctrl-Z and Enter"
} else {
    "Ctrl-D"
};

/// `output.py::without_controls`: *text* so that a terminal can only show it.
/// What a document says, a model answers or a file is called could otherwise
/// hide a line, move the cursor, fill the clipboard, or have the text after it
/// written the other way round.
pub fn without_controls(text: &str) -> String {
    let turns = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let shows = |c: &char| !(c.is_control() || turns(*c)) || matches!(c, '\n' | '\t');
    text.chars().filter(shows).collect()
}
