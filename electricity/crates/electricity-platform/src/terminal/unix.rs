use std::io;

/// Of this process's stdin, which is a terminal that gives whole lines, as it does
/// unless a program changes it.
#[derive(Debug, Default)]
pub struct TypedLines {}

impl TypedLines {
    /// False if this process is in the background, and must not read.
    pub fn are_ours(&self) -> bool {
        // SAFETY: both only look up a number.
        let (owner, own) = unsafe { (libc::tcgetpgrp(0), libc::getpgrp()) };
        // -1: not the terminal that this process was started from, so nothing stops
        // it from reading.
        owner == -1 || owner == own
    }

    /// If [`Self::line`] gives something without waiting.
    pub fn has_line(&mut self) -> bool {
        // SAFETY: the set is zeroed, 0 is in its range, and all pointers live for the call.
        unsafe {
            // Not `poll`, which macOS can't do on every terminal.
            let mut reads: libc::fd_set = std::mem::zeroed();
            libc::FD_SET(0, &mut reads);
            let mut at_once = libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            };
            let none = std::ptr::null_mut();
            libc::select(1, &mut reads, none, none, &mut at_once) > 0
        }
    }

    /// The next line with its line break, or None if the input was ended.
    ///
    /// # Errors
    ///
    /// If the terminal has gone.
    pub fn line(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut line = vec![0; 65536];
        // SAFETY: the buffer is as long as it says.
        let count = unsafe { libc::read(0, line.as_mut_ptr().cast(), line.len()) };
        let count = usize::try_from(count).map_err(|_| io::Error::last_os_error())?;
        line.truncate(count);
        Ok((count > 0).then_some(line))
    }

    /// Forget what was typed so far.
    pub fn discard(&mut self) {
        // SAFETY: it takes no pointer.
        unsafe { libc::tcflush(0, libc::TCIFLUSH) };
    }
}
