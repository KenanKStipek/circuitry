use std::io;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH,
    ERROR_BROKEN_PIPE, ERROR_CANT_RESOLVE_FILENAME, ERROR_DIR_NOT_EMPTY, ERROR_DIRECTORY,
    ERROR_DISK_FULL, ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE,
    ERROR_INVALID_DRIVE, ERROR_INVALID_NAME, ERROR_LOCK_VIOLATION, ERROR_NO_DATA,
    ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, ERROR_WRITE_PROTECT,
};
use windows_sys::Win32::Networking::WinSock::{
    WSAEADDRINUSE, WSAECONNABORTED, WSAECONNREFUSED, WSAECONNRESET, WSAEHOSTUNREACH,
    WSAENETUNREACH, WSAETIMEDOUT,
};

/// The number and words that Linux has for the Windows error *code*.
/// (`open()` in Python on Windows gives the same ones for a file.)
fn posix(code: i32) -> Option<(i32, &'static str)> {
    Some(match code as u32 {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_DRIVE | ERROR_BAD_NETPATH
        | ERROR_BAD_NET_NAME => (2, "No such file or directory"),
        ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => {
            (13, "Permission denied")
        }
        ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS => (17, "File exists"),
        ERROR_DIRECTORY => (20, "Not a directory"),
        ERROR_INVALID_NAME => (22, "Invalid argument"),
        ERROR_DISK_FULL => (28, "No space left on device"),
        ERROR_WRITE_PROTECT => (30, "Read-only file system"),
        ERROR_BROKEN_PIPE | ERROR_NO_DATA => (32, "Broken pipe"),
        ERROR_FILENAME_EXCED_RANGE => (36, "File name too long"),
        ERROR_DIR_NOT_EMPTY => (39, "Directory not empty"),
        ERROR_CANT_RESOLVE_FILENAME => (40, "Too many levels of symbolic links"),
        _ => match code {
            WSAEADDRINUSE => (98, "Address already in use"),
            WSAENETUNREACH => (101, "Network is unreachable"),
            WSAECONNABORTED => (103, "Software caused connection abort"),
            WSAECONNRESET => (104, "Connection reset by peer"),
            WSAETIMEDOUT => (110, "Connection timed out"),
            WSAECONNREFUSED => (111, "Connection refused"),
            WSAEHOSTUNREACH => (113, "No route to host"),
            _ => return None,
        },
    })
}

/// `exc.errno`, by Linux's numbers; Windows' own for what those don't have.
pub fn errno(err: &io::Error) -> Option<i32> {
    let code = err.raw_os_error()?;
    Some(posix(code).map_or(code, |(errno, _)| errno))
}

/// `exc.strerror`, in Linux's words.
pub fn strerror(err: &io::Error) -> String {
    match err.raw_os_error().and_then(posix) {
        Some((_, text)) => text.to_string(),
        None => super::bare_text(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_reads_as_it_does_on_linux() {
        let gone = std::env::temp_dir().join("electricity-no-such-file");
        for err in [
            std::fs::read(&gone).unwrap_err(),
            std::fs::read(gone.join("x")).unwrap_err(),
        ] {
            assert_eq!(errno(&err), Some(2));
            assert_eq!(strerror(&err), "No such file or directory");
        }
    }
}
