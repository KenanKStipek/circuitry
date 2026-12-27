use std::io;

/// `exc.errno`.
pub fn errno(err: &io::Error) -> Option<i32> {
    err.raw_os_error()
}

/// `exc.strerror`.
pub fn strerror(err: &io::Error) -> String {
    super::bare_text(err)
}
