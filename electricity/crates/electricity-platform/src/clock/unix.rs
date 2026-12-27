use super::Moment;
use std::ffi::{CString, c_char};

/// Any directive: an unknown one is written as it is, or left out.
pub fn knows(_format: &str) -> bool {
    true
}

/// Empty when it doesn't fit into *size* bytes.
pub fn strftime(format: &str, moment: &Moment, size: usize) -> String {
    let Ok(format) = CString::new(format) else {
        return String::new();
    };
    // SAFETY: a `tm` is numbers, and a pointer that may be null.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = moment.year;
    tm.tm_mon = moment.month;
    tm.tm_mday = moment.day;
    tm.tm_hour = moment.hour;
    tm.tm_min = moment.minute;
    tm.tm_sec = moment.second;
    tm.tm_wday = moment.weekday;
    tm.tm_yday = moment.day_of_year;
    tm.tm_isdst = -1;
    let mut buf: Vec<c_char> = vec![0; size];
    // SAFETY: it writes at most `size` characters, as many as `buf` has.
    let written = unsafe { libc::strftime(buf.as_mut_ptr(), size, format.as_ptr(), &tm) };
    let bytes: Vec<u8> = buf[..written].iter().map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}
