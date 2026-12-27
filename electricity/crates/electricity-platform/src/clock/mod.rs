//! `strftime` of the system's own C library, which is what Python has.

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

/// C's `struct tm`, without what it says about summer time (not known).
pub struct Moment {
    /// Since 1900.
    pub year: i32,
    /// From 0.
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
    /// From 0, a Sunday.
    pub weekday: i32,
    /// From 0.
    pub day_of_year: i32,
}

/// *moment* as *format* says, or `None` for a directive that `strftime` can't be
/// given here: Python has an error for that.
pub fn strftime(format: &str, moment: &Moment) -> Option<String> {
    if format.is_empty() || format.contains('\0') {
        return Some(String::new());
    }
    if !system::knows(format) {
        return None;
    }
    // Longer until the buffer is large enough, or past any sane text.
    let mut size = 256;
    loop {
        let text = system::strftime(format, moment, size);
        if !text.is_empty() || size > (1 << 20) {
            return Some(text);
        }
        size *= 2;
    }
}
