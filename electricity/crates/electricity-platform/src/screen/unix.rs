use crate::terminal::TypedLines;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, Once, PoisonError};
use std::time::{Duration, Instant};

const TYPED: libc::c_int = 0;
const SHOWN: libc::c_int = 2;
/// How long the end of the program waits for what is just being drawn.
const DRAWN_WITHIN: Duration = Duration::from_millis(200);
/// How long the end of the program waits for the end of an editor.
const CLOSES_WITHIN: Duration = Duration::from_millis(300);

// The terminal of the process, which any thread can end at any moment.
/// If a form is on it, with settings of its own.
static IS_TAKEN: AtomicBool = AtomicBool::new(false);
/// If an editor has it.
static IS_LENT: AtomicBool = AtomicBool::new(false);
static IS_OVER: AtomicBool = AtomicBool::new(false);
/// The settings before a form was last on it. Only held to copy them.
static BEFORE: Mutex<Option<libc::termios>> = Mutex::new(None);
static WRITES: Mutex<()> = Mutex::new(());
/// 0 if there is none.
static EDITOR: AtomicI32 = AtomicI32::new(0);
/// What the editor writes in, which goes with it.
static EDITOR_FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Of this process's stdin and stderr.
#[derive(Debug, Default)]
pub struct Screen {
    size: (u16, u16),
    lines: Vec<String>,
}

impl Screen {
    /// The columns and the lines, or None if stderr isn't a terminal that has them.
    pub fn size_of_terminal() -> Option<(u16, u16)> {
        // SAFETY: the struct is plain numbers, and lives for the call.
        let size = unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            if libc::ioctl(SHOWN, libc::TIOCGWINSZ, &mut size) != 0 {
                return None;
            }
            size
        };
        Some((size.ws_col, size.ws_row))
    }

    pub fn is_taken(&self) -> bool {
        IS_TAKEN.load(Ordering::SeqCst)
    }

    /// Keys come one by one from now on. *first* is written before anything else.
    ///
    /// # Errors
    ///
    /// If the terminal has gone.
    pub fn take(&mut self, first: &str) -> io::Result<()> {
        static AT_EXIT: Once = Once::new();
        if IS_OVER.load(Ordering::SeqCst) || self.is_taken() {
            return Ok(());
        }
        if IS_LENT.load(Ordering::SeqCst) {
            self.put_back();
        }
        // Also for a second signal, which leaves out every cleanup but this.
        // SAFETY: the function takes nothing, and unwinds nowhere.
        AT_EXIT.call_once(|| unsafe {
            libc::atexit(put_back_at_exit);
        });
        let before = settings()?;
        let mut now = before;
        now.c_iflag &= !(libc::IXON | libc::ICRNL | libc::INLCR | libc::IGNCR);
        now.c_lflag &= !(libc::ICANON | libc::ECHO | libc::IEXTEN);
        now.c_cc[libc::VMIN] = 1;
        now.c_cc[libc::VTIME] = 0;
        // Ctrl-C is the signal that it always is. Ctrl-Z has to put the terminal back
        // first, so it comes as a key.
        let no_key = no_key();
        now.c_cc[libc::VSUSP] = no_key;
        now.c_cc[libc::VQUIT] = no_key;
        #[cfg(target_vendor = "apple")]
        {
            now.c_cc[libc::VDSUSP] = no_key;
        }
        *BEFORE.lock().unwrap_or_else(PoisonError::into_inner) = Some(before);
        IS_TAKEN.store(true, Ordering::SeqCst);
        if let Err(gone) = change(&now) {
            IS_TAKEN.store(false, Ordering::SeqCst);
            return Err(gone);
        }
        self.size = (0, 0);
        self.lines.clear();
        self.write(&format!("{first}\x1b[?25l\x1b[?2004h"))
    }

    /// *lines* is what stands at the bottom now. Unless *is_whole*, only what has
    /// changed is written.
    ///
    /// # Errors
    ///
    /// If the terminal has gone.
    pub fn draw(&mut self, mut lines: Vec<String>, mut is_whole: bool) -> io::Result<()> {
        if !self.is_taken() {
            return Ok(());
        }
        let (wide, high) = Self::size_of_terminal().ok_or_else(io::Error::last_os_error)?;
        let height = usize::from(high);
        lines.truncate(height.saturating_sub(2).max(1));
        let is_same_size = (wide, high) == self.size;
        let mut out = String::new();
        if !is_same_size || lines.len() > self.lines.len() {
            out += &room_for(lines.len(), height);
            is_whole = true;
        } else if lines.len() < self.lines.len() {
            out += &format!("\x1b7{}\x1b8", region(height - lines.len()));
            is_whole = true;
        }
        let top = height.saturating_sub(lines.len());
        let mut rows = String::new();
        if is_same_size {
            // What was the form is a part of the run's lines now.
            for row in height.saturating_sub(self.lines.len())..top {
                rows += &format!("\x1b[{};1H\x1b[K", row + 1);
            }
        }
        for (at, line) in lines.iter().enumerate() {
            if is_whole || self.lines.get(at) != Some(line) {
                // Not behind it: that would erase the last cell of a line that is full.
                rows += &format!("\x1b[{};1H\x1b[K{line}", top + at + 1);
            }
        }
        if !rows.is_empty() {
            out += &format!("\x1b7\x1b[0m\x1b[?7l{rows}\x1b[?7h\x1b8");
        }
        self.size = (wide, high);
        self.lines = lines;
        self.write(&out)
    }

    /// The terminal is as it was before [`Self::take`], and the form is gone.
    pub fn put_back(&mut self) {
        put_back(None);
    }

    /// To an editor, until [`Self::put_back`] or [`Self::take`]. The terminal is as it
    /// was, but for the key that ends every program in front at once (Ctrl-\).
    pub fn lend(&mut self) {
        self.put_back();
        let before = *BEFORE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut lent) = before.filter(|_| TypedLines::default().are_ours()) {
            lent.c_cc[libc::VQUIT] = no_key();
            IS_LENT.store(true, Ordering::SeqCst);
            let _ = change(&lent);
        }
    }

    /// Another program has the terminal now, with settings of its own.
    pub fn lose(&mut self) {
        IS_TAKEN.store(false, Ordering::SeqCst);
    }

    /// # Errors
    ///
    /// If the terminal has gone.
    pub fn write(&self, text: &str) -> io::Result<()> {
        let _writes = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
        if IS_OVER.load(Ordering::SeqCst) {
            return Ok(());
        }
        write_all(text)
    }

    /// What Ctrl-Z does. Returns once the program goes on.
    pub fn pause_program(&mut self) {
        self.put_back();
        // SAFETY: it takes no pointer.
        unsafe { libc::kill(0, libc::SIGTSTP) };
        // The system can take a moment to stop every thread.
        std::thread::sleep(Duration::from_millis(50));
    }

    /// The editor *pid* has the terminal, and ends with this program, as does the
    /// *folder* that it writes in.
    pub fn an_editor_runs(&self, pid: u32, folder: &Path) {
        let mut kept = EDITOR_FOLDER.lock().unwrap_or_else(PoisonError::into_inner);
        *kept = Some(folder.to_path_buf());
        EDITOR.store(i32::try_from(pid).unwrap_or(0), Ordering::SeqCst);
    }

    pub fn ask_to_end(&self, editor: u32) {
        let editor = i32::try_from(editor).unwrap_or(0);
        if editor > 0 {
            // SAFETY: it takes no pointer.
            unsafe { libc::kill(editor, libc::SIGTERM) };
        }
    }

    /// *was_ended* if it had no time to put the terminal back.
    pub fn no_editor_runs(&self, was_ended: bool) {
        EDITOR.store(0, Ordering::SeqCst);
        if was_ended {
            settle();
        }
    }

    /// Whether a key was pressed, or the terminal has gone.
    pub fn is_typed(&self) -> bool {
        TypedLines::default().has_line()
    }
}

fn no_key() -> libc::cc_t {
    // SAFETY: it takes no pointer.
    (unsafe { libc::fpathconf(TYPED, libc::_PC_VDISABLE) }) as libc::cc_t
}

fn settings() -> io::Result<libc::termios> {
    // SAFETY: the struct is plain numbers, and lives for the call.
    unsafe {
        let mut found: libc::termios = std::mem::zeroed();
        match libc::tcgetattr(TYPED, &mut found) {
            0 => Ok(found),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

/// At once: a terminal that doesn't show what was written mustn't hold up the end of
/// this program.
fn change(settings: &libc::termios) -> io::Result<()> {
    // SAFETY: the settings are those of this terminal, and live for the call.
    match unsafe { libc::tcsetattr(TYPED, libc::TCSANOW, settings) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// *wait* is how long it waits for another thread that writes; None as long as it takes.
fn put_back(wait: Option<Duration>) {
    // In the background, the terminal is another program's, with settings of its own.
    let was_taken = IS_TAKEN.swap(false, Ordering::SeqCst);
    let was_lent = IS_LENT.swap(false, Ordering::SeqCst);
    if !(was_taken || was_lent) || !TypedLines::default().are_ours() {
        return;
    }
    if was_taken {
        write_the_last("\x1b[?2004l\x1b7\x1b[r\x1b8\x1b[J\x1b[?25h", wait);
    }
    let before = *BEFORE.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = before.map(|before| change(&before));
}

/// An editor was ended before it could put the terminal back.
fn settle() {
    let before = *BEFORE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(before) = before.filter(|_| TypedLines::default().are_ours()) {
        write_the_last("\x1b[?1049l\x1b[r\x1b[?25h\n", Some(DRAWN_WITHIN));
        let _ = change(&before);
    }
}

extern "C" fn put_back_at_exit() {
    put_back_at_the_end();
}

/// This program ends, and nothing is drawn any more. Any thread can call it, more than
/// once.
pub fn put_back_at_the_end() {
    IS_OVER.store(true, Ordering::SeqCst);
    let editor = EDITOR.swap(0, Ordering::SeqCst);
    if editor > 0 {
        // SAFETY: it takes no pointer.
        unsafe { libc::kill(editor, libc::SIGTERM) };
        let asked = Instant::now();
        // SAFETY: it waits for a child of this process, whose status nobody needs.
        while unsafe { libc::waitpid(editor, std::ptr::null_mut(), libc::WNOHANG) } == 0
            && asked.elapsed() < CLOSES_WITHIN
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        settle();
        if let Ok(Some(folder)) = EDITOR_FOLDER.try_lock().as_deref() {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
    put_back(Some(DRAWN_WITHIN));
}

fn write_the_last(text: &str, wait: Option<Duration>) {
    let _writes = match wait {
        None => Some(WRITES.lock().unwrap_or_else(PoisonError::into_inner)),
        Some(wait) => {
            let started = Instant::now();
            loop {
                if let Ok(writes) = WRITES.try_lock() {
                    break Some(writes);
                }
                if started.elapsed() > wait {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };
    let _ = write_all(text);
}

fn write_all(text: &str) -> io::Result<()> {
    let mut left = text.as_bytes();
    while !left.is_empty() {
        // SAFETY: the buffer is as long as it says.
        let count = unsafe { libc::write(SHOWN, left.as_ptr().cast(), left.len()) };
        match usize::try_from(count) {
            Ok(count) => left = &left[count..],
            Err(_) => match io::Error::last_os_error() {
                err if err.kind() == io::ErrorKind::Interrupted => {}
                err if err.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                err => return Err(err),
            },
        }
    }
    Ok(())
}

/// The lines up to *last* scroll. It moves the cursor to the first one.
fn region(last: usize) -> String {
    format!("\x1b[1;{last}r")
}

/// From the cursor on, which stands behind the lines of the run: the old form goes, and
/// *count* lines below it are free, whichever line it stands in.
fn room_for(count: usize, high: usize) -> String {
    let down = "\x1bD".repeat(count);
    let scrolls = region(high.saturating_sub(count));
    format!("\x1b7\x1b[r\x1b8\x1b[J{down}\x1b[{count}A\x1b7{scrolls}\x1b8")
}
