//! Asking a run to stop, from any program of the same user. It does what
//! Ctrl+C in the run's own terminal does: the run ends its step, does what its
//! `finally:` says and saves its state. Asked again, it ends at once.

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::request;
#[cfg(windows)]
pub use system::{ConsoleEvent, ConsoleEvents, Requests};
