//! What somebody types into the terminal that this process was started in, line by
//! line.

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
