//! What electricity needs from the operating system it runs on. Each module
//! has one interface, and behind it `unix.rs` and `windows.rs`, so that the
//! crates above it say what they want and never which system they are on.

pub mod clock;
pub mod environment;
pub mod errors;
pub mod paths;
pub mod private_files;
pub mod process;
pub mod run_place;
pub mod screen;
pub mod stdin;
pub mod stop;
pub mod terminal;
#[doc(hidden)]
pub mod test_support;
