//! An `OSError` as Python words it: the same number and text on every system,
//! so that a document that looks at an error finds what it expects.

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{errno, strerror};

/// The system's own text, without the ` (os error N)` that Rust adds.
fn bare_text(err: &std::io::Error) -> String {
    let text = err.to_string();
    match text.rfind(" (os error ") {
        Some(idx) if text.ends_with(')') => text[..idx].to_string(),
        _ => text,
    }
}
