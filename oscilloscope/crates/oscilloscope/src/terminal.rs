//! `TerminalGuard`: raw mode and the alternate screen, entered once
//! and restored on every exit path (issue #434's "Terminal safety" —
//! normal end, osi's own error, a panic, and a forwarded SIGINT/
//! SIGTERM/SIGHUP, which the existing `SignalWatcher`/main-loop
//! machinery already turns into a normal return from the TUI loop
//! rather than an immediate `exit`, so `Drop` alone covers those
//! three). A panic is the one path `Drop` can't be fully trusted for
//! on its own (unwinding runs *through* this guard's own frame only
//! if nothing between the panic and here caught it first) — the panic
//! hook installed by `enter` restores the terminal before the default
//! handler's own message ever tries to print into whatever raw mode
//! and the alternate screen were showing.
//!
//! `osi` itself being `SIGKILL`ed is the one exception (README.md):
//! nothing can run any cleanup code after that at all, terminal
//! restoration included.

use std::cell::RefCell;
use std::io::{self, Write};
use std::panic;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
#[cfg(not(test))]
use crossterm::terminal::LeaveAlternateScreen;
use crossterm::terminal::{EnterAlternateScreen, disable_raw_mode, enable_raw_mode};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

static ENTERED: AtomicBool = AtomicBool::new(false);
/// Whether the terminal marks what is pasted.
static TAKES_PASTES: AtomicBool = AtomicBool::new(false);

/// A paste comes as one from now on, and not as single keys, or no longer.
pub fn take_pastes(takes: bool) {
    let has_changed = TAKES_PASTES.swap(takes, Ordering::SeqCst) != takes;
    if has_changed && is_entered() && !cfg!(test) {
        let _ = match takes {
            true => execute!(io::stdout(), EnableBracketedPaste),
            false => execute!(io::stdout(), DisableBracketedPaste),
        };
    }
}

/// Whether a `TerminalGuard` is currently entered — exposed so a test
/// can prove `enter`/`restore` toggle it correctly without a real
/// terminal (the pseudo-terminal end-to-end test is what proves raw
/// mode and the alternate screen themselves are actually restored on
/// a real tty, after a panic or a forwarded signal).
pub fn is_entered() -> bool {
    ENTERED.load(Ordering::SeqCst)
}

/// Leaves raw mode and the alternate screen. A no-op, deliberately,
/// when nothing is currently entered — called from both the panic
/// hook and `Drop` on every real exit, the second call would
/// otherwise write a redundant (if harmless) `LeaveAlternateScreen`
/// straight to stdout even with no alternate screen ever entered at
/// all, which is exactly what a test exercising this function with no
/// real terminal, and no prior `enter()`, would otherwise do.
pub fn restore() {
    take_pastes(false);
    if ENTERED.swap(false, Ordering::SeqCst) {
        #[cfg(not(test))]
        {
            // `cfg(test)` only to keep a unit test (no real tty, and no
            // real `enter()` to match) from writing a live
            // `LeaveAlternateScreen` straight into the test runner's own
            // stdout -- the real escape sequences are only ever worth
            // sending once something upstream actually wrote
            // `EnterAlternateScreen` in the first place, which under test
            // never happens (the pseudo-terminal end-to-end test
            // exercises the real sequence, on a real terminal).
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
        }
    }
}

/// Wraps whatever panic hook was already installed (std's default,
/// ordinarily) rather than replacing it outright, so the panic
/// message itself is never swallowed — only delayed until the
/// terminal it would otherwise have printed into is gone. Split out
/// from `enter()` so a test can prove the
/// restore-on-panic behaviour itself without a real terminal:
/// `enter()`'s own `enable_raw_mode`/`EnterAlternateScreen` need one,
/// which `cargo test` never has, but installing and exercising the
/// hook doesn't.
fn install_panic_hook() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
}

pub struct TerminalGuard;

impl TerminalGuard {
    pub fn enter() -> io::Result<Self> {
        enter_terminal()?;
        install_panic_hook();
        Ok(TerminalGuard)
    }
}

fn enter_terminal() -> io::Result<()> {
    enable_raw_mode()?;
    // Issue #883: a key typed before osi ever ran can still be
    // sitting in the input queue the line discipline was
    // buffering in canonical (cooked) mode -- switching to raw
    // mode doesn't discard it, so osi's own first read of stdin
    // would otherwise act on a keystroke meant for whatever ran
    // before it, only once a *second* real key arrives. `tcflush`
    // with `TCIFLUSH` drops exactly that: data received but not yet
    // read, input side only, never anything still queued to be
    // written. A failed flush is not fatal -- osi carries on
    // the way it always has, same as a failed `disable_raw_mode`
    // or `execute!` elsewhere in this function never aborts the
    // run on its own.
    unsafe {
        let _ = libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
    // Raw mode is already on at this point — if
    // entering the alternate screen fails, it must come back off
    // again before returning `Err`, or the caller's own fallback
    // (a plain wait, or the plain supervise loop) runs with the
    // terminal left half in raw mode and `ENTERED` still false
    // (nothing would ever call `restore()` for a guard that was
    // never actually constructed).
    if let Err(err) = execute!(io::stdout(), EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(err);
    }
    ENTERED.store(true, Ordering::SeqCst);
    Ok(())
}

/// `CSI ? 2026 h`/`l`, the synchronized-update mode (DEC private mode
/// 2026): a terminal that knows it holds every write between the two
/// off the screen until the matching end sequence lands, so a frame
/// can never show half-painted; a terminal that doesn't know the mode
/// ignores both sequences outright.
const BEGIN_SYNCHRONIZED_UPDATE: &[u8] = b"\x1b[?2026h";
const END_SYNCHRONIZED_UPDATE: &[u8] = b"\x1b[?2026l";

/// Bytes shared between the `Write` impl crossterm's backend writes
/// into ([`FrameBuffer`]) and [`FullScreenTerminal`]'s own `clear`/
/// `draw`, which hand them to the real terminal afterwards -- the
/// only way to reach them without `CrosstermBackend::writer_mut`,
/// still unstable in the `ratatui-crossterm` version this crate is
/// pinned to.
type PendingBytes = Rc<RefCell<Vec<u8>>>;

/// The writer behind every full-screen `Terminal` osi builds: every
/// byte crossterm's backend writes lands in the shared [`PendingBytes`]
/// behind it, never straight on the real terminal -- issue #881, a
/// frame has no newline in it, and `Stdout` is a line writer with a
/// 1 KiB buffer, so without this a frame larger than that would reach
/// the terminal as a series of 1 KiB writes with nothing marking where
/// one frame ends and the next begins. `FullScreenTerminal::hand_off`
/// is the only thing that ever moves these bytes on.
struct FrameBuffer(PendingBytes);

impl Write for FrameBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(data);
        Ok(data.len())
    }

    /// A no-op: ratatui's own backend calls this mid-draw (once after
    /// diffing, again after cursor visibility) and after `clear` --
    /// handing the buffer to the real terminal is `FullScreenTerminal`'s
    /// own job, once a whole frame or call is ready, not this one's.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            let digit = DIGITS[(bits >> (18 - 6 * i) & 63) as usize];
            out.push(if i <= chunk.len() { digit as char } else { '=' });
        }
    }
    out
}

/// The one constructor every full-screen `Terminal` osi builds goes
/// through (issue #881) -- `main.rs`'s six call sites all build one of
/// these now, never `Terminal::new(CrosstermBackend::new(stdout()))`
/// directly, so a frame of any size always reaches the terminal in one
/// piece, wrapped in the synchronized-update sequences.
pub struct FullScreenTerminal<W: Write = io::Stdout> {
    terminal: Terminal<CrosstermBackend<FrameBuffer>>,
    pending: PendingBytes,
    sink: W,
}

impl FullScreenTerminal<io::Stdout> {
    pub fn new() -> io::Result<Self> {
        Self::with_sink(io::stdout())
    }
}

impl<W: Write> FullScreenTerminal<W> {
    fn with_sink(sink: W) -> io::Result<Self> {
        let pending: PendingBytes = Rc::new(RefCell::new(Vec::new()));
        let terminal = Terminal::new(CrosstermBackend::new(FrameBuffer(Rc::clone(&pending))))?;
        Ok(Self {
            terminal,
            pending,
            sink,
        })
    }

    /// Writes whatever is currently pending to the real terminal in a
    /// single `write_all`, flushes once, and empties `pending` for
    /// reuse (`clear`, not a fresh `Vec`, so the next frame reuses its
    /// capacity instead of reallocating).
    fn hand_off(&mut self) -> io::Result<()> {
        let mut pending = self.pending.borrow_mut();
        self.sink.write_all(&pending)?;
        self.sink.flush()?;
        pending.clear();
        Ok(())
    }

    /// [`ratatui::Terminal::clear`], handed off at once -- clearing
    /// the screen is not itself a frame (nothing is wrapped in the
    /// synchronized-update sequences here), but it still must never
    /// sit in `pending` until some later frame carries it along.
    pub fn clear(&mut self) -> io::Result<()> {
        self.terminal.clear()?;
        self.hand_off()
    }

    /// Puts `text` on the clipboard of the terminal osi runs in, over
    /// SSH as well (OSC 52); a terminal without that ignores it. It goes
    /// there as one line without control characters: a document can call
    /// an input anything, and a shell runs a line that is pasted into it.
    pub fn copy(&mut self, text: &str) -> io::Result<()> {
        let mut line = oscilloscope_core::format::without_controls(text);
        line.retain(|c| !c.is_control());
        write!(
            self.pending.borrow_mut(),
            "\x1b]52;c;{}\x07",
            base64(line.as_bytes())
        )?;
        self.hand_off()
    }

    /// The bell of the terminal, once.
    pub fn ring(&mut self) -> io::Result<()> {
        self.pending.borrow_mut().write_all(b"\x07")?;
        self.hand_off()
    }

    /// Gives the terminal to another program, as it was before osi had it.
    pub fn lend(&mut self) {
        let _ = self.terminal.show_cursor();
        let _ = self.hand_off();
        restore();
    }

    /// osi has the terminal again. The next frame draws everything.
    pub fn take_back(&mut self) -> io::Result<()> {
        enter_terminal()?;
        self.clear()
    }

    pub fn size(&self) -> io::Result<ratatui::layout::Size> {
        self.terminal.size()
    }

    /// Draws one frame: wraps it in the synchronized-update sequences
    /// and hands the whole thing -- both sequences and every cell
    /// write together -- to the real terminal in one `write_all` and
    /// flush, so a frame of any size reaches the terminal in one piece
    /// (issue #881) rather than in however many 1 KiB chunks `Stdout`'s
    /// own line buffering would otherwise split it into.
    pub fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut ratatui::Frame),
    {
        self.pending
            .borrow_mut()
            .extend_from_slice(BEGIN_SYNCHRONIZED_UPDATE);
        let drawn = self.terminal.draw(render);
        if drawn.is_err() {
            // The terminal already reported it's gone -- `drawn`'s own
            // error is what every caller checks (issue #434's
            // `lost_terminal_tui`, unchanged by this). The begin
            // sequence sitting in `pending` is dropped on purpose here,
            // not handed to a terminal that has already failed to take
            // a whole frame -- writing more to it would only risk a
            // second, unrelated error masking the real one.
            self.pending.borrow_mut().clear();
            return drawn.map(|_| ());
        }
        self.pending
            .borrow_mut()
            .extend_from_slice(END_SYNCHRONIZED_UPDATE);
        self.hand_off()
    }

    #[cfg(test)]
    fn with_sink_and_fixed_size(sink: W, width: u16, height: u16) -> io::Result<Self> {
        let pending: PendingBytes = Rc::new(RefCell::new(Vec::new()));
        let terminal = Terminal::with_options(
            CrosstermBackend::new(FrameBuffer(Rc::clone(&pending))),
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, width, height)),
            },
        )?;
        Ok(Self {
            terminal,
            pending,
            sink,
        })
    }

    #[cfg(test)]
    fn sink(&self) -> &W {
        &self.sink
    }
}

/// ratatui's own `Terminal` hides the cursor on every `draw` that
/// never positions one (every draw in this crate, since nothing here
/// ever calls `set_cursor_position`), and its own `Drop` would show
/// it again -- but that drop writes into `FrameBuffer`, which
/// nothing ever hands to `sink` once this struct is itself gone, so
/// that write would otherwise be freed with the rest of `pending`
/// and never reach the real terminal. Showing the cursor here first,
/// while `sink` is still around to hand it to, then means the inner
/// `Terminal`'s own drop (next, in field declaration order) finds
/// the cursor already visible and does nothing.
///
/// Anything still in `pending` when this runs is a frame a panic cut
/// short inside `draw`: the begin sequence of a synchronized update
/// with no end, and whatever was painted up to the panic. It is
/// dropped on purpose, never handed over -- by then the panic hook
/// has already given the terminal back and printed its message, and
/// an update that is begun and never ended (or a clear a resize put
/// in front of the frame) would land on top of that.
///
/// The lost-terminal paths in `main.rs` `mem::forget` the whole
/// `FullScreenTerminal` instead of dropping it, skipping this too --
/// deliberately, since there is no longer a terminal underneath
/// `sink` to show a cursor on.
impl<W: Write> Drop for FullScreenTerminal<W> {
    fn drop(&mut self) {
        self.pending.borrow_mut().clear();
        let _ = self.terminal.show_cursor();
        let _ = self.hand_off();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Every test here reads or writes the shared `ENTERED` static
    /// (and, for the panic-hook one, the process-wide panic hook
    /// too) — serialised so `cargo test`'s own parallel threads can't
    /// race each other on either.
    static LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn restore_clears_the_entered_flag_even_with_no_real_terminal() {
        // `enter()` itself needs a real tty (unavailable in a plain
        // `cargo test` run) and is exercised for real by the
        // pseudo-terminal end-to-end test instead; this proves
        // `restore`'s own bookkeeping half in isolation. Setting
        // `ENTERED` directly, rather than going through `enter()`,
        // keeps this test from ever touching the real terminal.
        let _guard = LOCK.lock().unwrap();
        ENTERED.store(true, Ordering::SeqCst);
        assert!(is_entered());
        restore();
        assert!(!is_entered());
    }

    #[test]
    fn restore_with_nothing_entered_is_a_no_op() {
        let _guard = LOCK.lock().unwrap();
        ENTERED.store(false, Ordering::SeqCst);
        restore();
        assert!(!is_entered());
    }

    #[test]
    fn a_panic_after_entering_is_still_restored_by_the_installed_hook() {
        // #434 asks for a test proving restore on
        // panic; the installed hook (not a direct `restore()` call)
        // is what has to run here, the same way it would for a real
        // panic during `run_tui`/`run_tui_watch`'s own loop.
        let _guard = LOCK.lock().unwrap();
        ENTERED.store(true, Ordering::SeqCst);
        install_panic_hook();
        let result = std::panic::catch_unwind(|| {
            panic!("deliberate panic to exercise the installed panic hook");
        });
        assert!(result.is_err());
        assert!(
            !is_entered(),
            "the panic hook should have called restore() before unwinding"
        );
    }

    use ratatui::widgets::Paragraph;

    #[derive(Default)]
    struct CountingWriter {
        writes: Vec<Vec<u8>>,
    }

    impl Write for CountingWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            // Records the *whole* payload every time -- the count this
            // test cares about, how many times `write` itself was
            // called, only means what it should if this stand-in never
            // forces `write_all` to loop back for more.
            self.writes.push(data.to_vec());
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Issue #881: before this, `main.rs` drew straight onto
    /// `CrosstermBackend::new(stdout())`, a line writer with a 1 KiB
    /// buffer, through as many `write` calls as ratatui's own diffing
    /// made, with nothing marking where one frame ended and the next
    /// began. A full repaint at 187x61 (11,407 cells) is comfortably
    /// over 1 KiB, so this fails on that path on every count: more
    /// than one `write` call, and no synchronized-update sequences at
    /// all.
    #[test]
    fn draw_writes_one_synchronized_frame_larger_than_stdouts_own_1kib_buffer() {
        let mut term =
            FullScreenTerminal::with_sink_and_fixed_size(CountingWriter::default(), 187, 61)
                .unwrap();
        term.draw(|f| {
            let area = f.area();
            let row = "x".repeat(area.width as usize);
            let text = vec![row; area.height as usize].join("\n");
            f.render_widget(Paragraph::new(text), area);
        })
        .unwrap();

        let writes = &term.sink().writes;
        assert_eq!(
            writes.len(),
            1,
            "a frame must reach the terminal through exactly one write call"
        );
        let frame = &writes[0];
        assert!(
            frame.starts_with(BEGIN_SYNCHRONIZED_UPDATE),
            "a frame must begin with the synchronized-update begin sequence"
        );
        assert!(
            frame.ends_with(END_SYNCHRONIZED_UPDATE),
            "a frame must end with the synchronized-update end sequence"
        );
        assert!(
            frame.len() > 1024,
            "a full 187x61 repaint ({} bytes) should be larger than Stdout's own 1 KiB buffer",
            frame.len()
        );
    }

    #[test]
    fn copy_writes_osc_52_with_the_text_in_base64() {
        let mut term =
            FullScreenTerminal::with_sink_and_fixed_size(CountingWriter::default(), 80, 24)
                .unwrap();
        term.copy("{{input.brief}}").unwrap();
        term.copy("{{input.\nbri\te\u{202e}f\u{1b}\r\n}}").unwrap();
        assert_eq!(
            term.sink().writes,
            [
                b"\x1b]52;c;e3tpbnB1dC5icmllZn19\x07".to_vec(),
                b"\x1b]52;c;e3tpbnB1dC5icmllZn19\x07".to_vec()
            ]
        );
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64("é›".as_bytes()), "w6nigLo=");
    }

    /// Issue #881's own rule that nothing is ever left pending: a
    /// `clear()` outside of any frame is handed to the terminal before
    /// it returns, and a `draw()` afterwards is still its own, separate
    /// write -- neither call ever waits for the other to carry its own
    /// bytes along.
    #[test]
    fn clear_and_draw_each_hand_off_their_own_bytes_without_batching() {
        let mut term =
            FullScreenTerminal::with_sink_and_fixed_size(CountingWriter::default(), 10, 10)
                .unwrap();

        term.clear().unwrap();
        assert_eq!(
            term.sink().writes.len(),
            1,
            "clear() must hand its own bytes to the terminal, not wait for a later draw"
        );

        term.draw(|f| {
            f.render_widget(Paragraph::new("hi"), f.area());
        })
        .unwrap();
        assert_eq!(
            term.sink().writes.len(),
            2,
            "draw() must add exactly one more write, carrying nothing left over from clear()"
        );
    }

    /// Writes into a `Vec<u8>` shared with the test, so it can still
    /// be read after the `FullScreenTerminal` holding this writer --
    /// and with it, the only other handle to the `Vec` -- has itself
    /// been dropped.
    #[derive(Clone, Default)]
    struct SharedSink(Rc<RefCell<Vec<u8>>>);

    impl Write for SharedSink {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Every full-screen draw hides the cursor (ratatui's own rule,
    /// since nothing here ever positions one), and the inner
    /// `Terminal`'s own `Drop` shows it again by writing into a
    /// buffer nothing hands over -- so `FullScreenTerminal`'s own
    /// drop is what puts the show sequence on the terminal.
    #[test]
    fn dropping_the_terminal_after_a_draw_shows_the_cursor_again() {
        let captured = Rc::new(RefCell::new(Vec::new()));
        {
            let mut term = FullScreenTerminal::with_sink_and_fixed_size(
                SharedSink(Rc::clone(&captured)),
                10,
                10,
            )
            .unwrap();
            term.draw(|f| {
                f.render_widget(Paragraph::new("hi"), f.area());
            })
            .unwrap();
        }
        let written = captured.borrow();
        assert!(
            written.ends_with(b"\x1b[?25h"),
            "dropping the terminal after a draw must show the cursor again; wrote: {:?}",
            String::from_utf8_lossy(&written)
        );
    }

    /// A panic inside the render closure leaves the begin sequence of
    /// a synchronized update, and whatever was painted before the
    /// panic, in the buffer. The drop that runs while the panic
    /// unwinds hands none of it to the terminal: only the show-cursor
    /// sequence arrives.
    #[test]
    fn dropping_the_terminal_after_a_draw_that_panicked_hands_over_only_the_cursor() {
        let captured = Rc::new(RefCell::new(Vec::new()));
        let sink = SharedSink(Rc::clone(&captured));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut term = FullScreenTerminal::with_sink_and_fixed_size(sink, 10, 10).unwrap();
            term.draw(|f| {
                f.render_widget(Paragraph::new("first"), f.area());
            })
            .unwrap();
            let _ = term.draw(|f| {
                f.render_widget(Paragraph::new("second"), f.area());
                panic!("a panic in the middle of a frame");
            });
        }));
        assert!(outcome.is_err(), "the render closure must have panicked");
        let written = captured.borrow();
        let first_frame_end = written
            .windows(END_SYNCHRONIZED_UPDATE.len())
            .rposition(|w| w == END_SYNCHRONIZED_UPDATE)
            .expect("the first, whole frame must have been handed over")
            + END_SYNCHRONIZED_UPDATE.len();
        assert_eq!(
            &written[first_frame_end..],
            b"\x1b[?25h",
            "after the last whole frame only the show-cursor sequence may arrive; got: {:?}",
            String::from_utf8_lossy(&written[first_frame_end..])
        );
    }
}
