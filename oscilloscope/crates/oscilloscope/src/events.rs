//! What somebody types, read on a thread of its own.

use std::io;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crossterm::event::{self, Event, KeyEvent};

use crate::keys::take_esc_read_with;

/// How long the thread waits for a key before it looks whether it has to rest.
const READS: Duration = Duration::from_millis(100);
/// Longer than that, it hangs in a terminal that is gone.
const RESTS_WITHIN: Duration = Duration::from_secs(2);

/// The events of the terminal. One is there for the whole process, whichever screen is open.
pub struct EventReader {
    events: Receiver<io::Result<Event>>,
    rest: Arc<Rest>,
    /// The key that came in one with an `esc`.
    after_esc: Option<KeyEvent>,
}

/// Whether another program has the terminal.
#[derive(Default)]
struct Rest {
    state: Mutex<Resting>,
    changed: Condvar,
}

#[derive(Default)]
struct Resting {
    is_wanted: bool,
    rests: bool,
}

impl Rest {
    fn state(&self) -> MutexGuard<'_, Resting> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn here(&self) {
        let mut state = self.state();
        while state.is_wanted {
            state.rests = true;
            self.changed.notify_all();
            let woken = self.changed.wait(state);
            state = woken.unwrap_or_else(PoisonError::into_inner);
        }
        state.rests = false;
    }
}

impl EventReader {
    /// From a real `sample` of a
    /// still-spinning `osi`: `stdin_hung_up`'s own pre-check, run between
    /// crossterm calls, never gets another turn once the main thread is
    /// actually *inside* `event::poll`/`event::read` when the hang-up
    /// happens -- the overwhelmingly common case, since that call blocks
    /// for up to `KEY_POLL_INTERVAL` out of every tick. Crossterm 0.29's
    /// own mio-based event source (`event::source::unix::mio::try_read`)
    /// has an inner `read()` loop with no `Ok(0)` (EOF) arm at all: once
    /// a hung-up pty slave starts returning zero bytes, every attempt
    /// takes the same `Ok(read_count)` branch forever (`read_count == 0`
    /// skips the parser, finds nothing new, and the `loop` just tries
    /// `read()` again) -- it never reaches the outer poll-timeout check
    /// again, so `try_read`, and therefore `event::poll`, never returns
    /// at all once this state is hit. No pre-check on the *same* thread
    /// can ever get a chance to run again either.
    ///
    /// The only fix is not letting the main thread sit inside crossterm
    /// in the first place: this spawns crossterm's own blocking
    /// `event::read()` loop onto its own thread, forwarding whatever it
    /// eventually produces (or never does, if it gets stuck exactly as
    /// above) over a channel the main loop only ever waits on with its
    /// own bounded `recv_timeout`, checking `stdin_hung_up()` itself on
    /// every one of *its own* ticks regardless of whether the reader
    /// thread ever answers again. A reader thread stuck forever inside
    /// crossterm after a hang-up is harmless: nothing ever joins it, and
    /// every caller of this function ends the whole process outright
    /// (`std::process::exit`, after its own normal cleanup) the moment
    /// its own main loop decides to leave, taking the stuck thread down
    /// with it without needing any cooperation from it at all.
    pub fn spawn() -> Self {
        let (tx, events) = channel();
        let rest = Arc::new(Rest::default());
        let its_rest = Arc::clone(&rest);
        std::thread::spawn(move || {
            loop {
                its_rest.here();
                let event = match event::poll(READS) {
                    Ok(false) => continue,
                    Ok(true) => event::read(),
                    Err(err) => Err(err),
                };
                let stop = event.is_err();
                if tx.send(event).is_err() || stop {
                    break;
                }
            }
        });
        EventReader {
            events,
            rest,
            after_esc: None,
        }
    }

    #[cfg(test)]
    pub fn without_a_terminal() -> Self {
        EventReader {
            events: channel().1,
            rest: Arc::default(),
            after_esc: None,
        }
    }

    /// With *has_alt*, a key with Alt is one. Else it is an `esc` and then the key: osi's own
    /// screens know no Alt.
    pub fn next(
        &mut self,
        wait: Duration,
        has_alt: bool,
    ) -> Result<io::Result<Event>, RecvTimeoutError> {
        if let Some(key) = self.after_esc.take() {
            return Ok(Ok(Event::Key(key)));
        }
        let mut event = self.events.recv_timeout(wait)?;
        if has_alt {
            return Ok(event);
        }
        if let Ok(Event::Key(key)) = &mut event {
            if let Some(esc) = take_esc_read_with(key) {
                self.after_esc = Some(*key);
                return Ok(Ok(Event::Key(esc)));
            }
        }
        Ok(event)
    }

    /// What was typed until now counts for nothing.
    pub fn discard(&mut self) {
        self.after_esc = None;
        while matches!(self.events.try_recv(), Ok(Ok(_))) {}
    }

    /// Nothing is read any more until [`Self::go_on`]. False if that can't be.
    pub fn rest(&mut self) -> bool {
        let mut state = self.rest.state();
        state.is_wanted = true;
        let rests = self
            .rest
            .changed
            .wait_timeout_while(state, RESTS_WITHIN, |it| !it.rests);
        let (mut state, _) = rests.unwrap_or_else(PoisonError::into_inner);
        let rests = state.rests;
        state.is_wanted = rests;
        drop(state);
        self.discard();
        rests
    }

    pub fn go_on(&mut self) {
        self.rest.state().is_wanted = false;
        self.rest.changed.notify_all();
    }
}
