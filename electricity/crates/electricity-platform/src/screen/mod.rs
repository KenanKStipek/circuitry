//! The lower part of the terminal of this process, with a form in it (`ask/screen.py`).
//!
//! The lines of a run go on above it: they scroll in what is left of the terminal, and
//! the cursor stands there while the form is shown. So whoever writes, also a program
//! that writes to the terminal itself, writes above the form.

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{Screen, put_back_at_the_end};
