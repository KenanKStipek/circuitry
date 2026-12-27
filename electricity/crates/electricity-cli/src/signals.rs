//! What asks a run to stop, as the signal number that
//! [`CancellationToken::request`](electricity_value::CancellationToken::request)
//! gets for it: one interface, a Unix and a Windows implementation.

#[cfg(unix)]
#[path = "signals_unix.rs"]
mod system;
#[cfg(windows)]
#[path = "signals_windows.rs"]
mod system;

pub use system::Signals;

/// Stable across Linux and macOS (`man 7 signal`), and the same three numbers
/// that `electricity::run::Signal` keys off of.
pub const SIGINT: i32 = 2;
pub const SIGHUP: i32 = 1;
pub const SIGTERM: i32 = 15;
