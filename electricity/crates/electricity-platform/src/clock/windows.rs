use super::Moment;
use std::ffi::c_int;

/// `struct tm` of the C runtime.
#[repr(C)]
struct Tm {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
}

unsafe extern "C" {
    fn wcsftime(into: *mut u16, size: usize, format: *const u16, tm: *const Tm) -> usize;
}

/// Whether the C runtime knows every directive in *format*. It ends the whole
/// process at one it doesn't, so Python looks first, too.
pub fn knows(format: &str) -> bool {
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            continue;
        }
        let directive = match chars.next() {
            Some('#') => chars.next(),
            next => next,
        };
        if !directive.is_some_and(|c| "aAbBcCdDeFgGhHIjmMnprRStTuUVwWxXyYzZ%".contains(c)) {
            return false;
        }
    }
    true
}

/// Empty when it doesn't fit into *size* characters.
pub fn strftime(format: &str, moment: &Moment, size: usize) -> String {
    let format: Vec<u16> = format.encode_utf16().chain([0]).collect();
    let tm = Tm {
        sec: moment.second,
        min: moment.minute,
        hour: moment.hour,
        mday: moment.day,
        mon: moment.month,
        year: moment.year,
        wday: moment.weekday,
        yday: moment.day_of_year,
        isdst: -1,
    };
    let mut buf = vec![0u16; size];
    // SAFETY: it writes at most `size` characters, as many as `buf` has; the
    // format ends in a zero, and has only directives that it knows.
    let written = unsafe { wcsftime(buf.as_mut_ptr(), size, format.as_ptr(), &tm) };
    String::from_utf16_lossy(&buf[..written])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directive_that_would_end_the_process_is_known_not_to_be_one() {
        for format in ["%Y-%m-%d", "%#d", "100%%", "ü %A", "no directive"] {
            assert!(knows(format), "{format}");
        }
        for format in ["%-d", "%k", "%s", "%", "%#", "%:z", "%é"] {
            assert!(!knows(format), "{format}");
        }
    }
}
