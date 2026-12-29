//! This process's stdin without a buffer: what isn't read here stays in it.

use std::fs::File;
use std::io;

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub fn unbuffered() -> io::Result<File> {
    system::unbuffered()
}
