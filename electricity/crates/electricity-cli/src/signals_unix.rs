use super::{SIGHUP, SIGINT, SIGTERM};
use electricity_value::CancellationToken;
use signal_hook_registry::SigId;
use tokio::signal::unix::{Signal, SignalKind, signal};

/// The signals that stop a run.
pub struct Signals {
    interrupt: Signal,
    terminate: Signal,
    /// `None` when it is ignored.
    hangup: Option<Signal>,
    /// The handlers that mark a signal in the run's token.
    marks: Vec<SigId>,
    /// What each of them did before.
    before: Vec<(i32, libc::sigaction)>,
}

impl Signals {
    /// From here on, none of them ends the process by itself, and *token* tells
    /// of one as soon as its handler has run. For the thread that waits for
    /// [`Signals::next`], and gets no signal itself from here on. So the thread
    /// that runs the steps handles one before it goes on. On Linux, a helper
    /// thread of a tool can still get it while another signal waits for that one.
    pub fn watch(token: &CancellationToken) -> Self {
        let install = |kind, name: &str| {
            signal(kind).unwrap_or_else(|_| panic!("could not install a {name} handler"))
        };
        let before = [SIGINT, SIGTERM, SIGHUP].map(|signum| (signum, action_of(signum)));
        let watches_hangup = before[2].1.sa_sigaction != libc::SIG_IGN;
        let mut signals = Signals {
            interrupt: install(SignalKind::interrupt(), "SIGINT"),
            terminate: install(SignalKind::terminate(), "SIGTERM"),
            hangup: watches_hangup.then(|| install(SignalKind::hangup(), "SIGHUP")),
            marks: Vec::new(),
            before: before.into(),
        };
        // After tokio's: whatever is marked, `next` hears of it.
        for signum in [SIGINT, SIGTERM, SIGHUP] {
            if signum != SIGHUP || watches_hangup {
                signals.marks.push(mark_on_arrival(signum, token.clone()));
            }
        }
        leave_signals_to_the_other_threads();
        signals
    }

    /// The next one that arrives. Of several that wait, SIGHUP is the last: it
    /// must not make a second signal of the SIGINT or SIGTERM beside it.
    pub async fn next(&mut self) -> i32 {
        match self.hangup.as_mut() {
            Some(hangup) => tokio::select! {
                biased;
                _ = self.interrupt.recv() => SIGINT,
                _ = self.terminate.recv() => SIGTERM,
                _ = hangup.recv() => SIGHUP,
            },
            None => tokio::select! {
                biased;
                _ = self.interrupt.recv() => SIGINT,
                _ = self.terminate.recv() => SIGTERM,
            },
        }
    }

    /// From here on, each of them does what it did before, which for most is to
    /// end the process: tokio's handler, and so ours, would stay for as long as
    /// the process does. Nothing in this process can watch again after that: the
    /// handler is only installed once.
    pub fn give_back(self) {
        for (signum, action) in &self.before {
            // SAFETY: a plain call, with an action that the system gave us.
            unsafe { libc::sigaction(*signum, action, std::ptr::null_mut()) };
        }
        // The marks go only now, with `self`: each signal until here is in the token.
    }
}

impl Drop for Signals {
    /// The token hears of nothing that comes later.
    fn drop(&mut self) {
        for mark in self.marks.drain(..) {
            signal_hook_registry::unregister(mark);
        }
    }
}

fn mark_on_arrival(signum: i32, token: CancellationToken) -> SigId {
    // SAFETY: the action only stores into an atomic, which a signal's handler may.
    let mark = unsafe { signal_hook_registry::register(signum, move || token.mark(signum)) };
    mark.unwrap_or_else(|err| panic!("could not install a handler for signal {signum}: {err}"))
}

/// The system can give a signal to any thread that doesn't block it. This one
/// would have to get its turn first.
fn leave_signals_to_the_other_threads() {
    // SAFETY: plain calls on a set that is initialized first. They only change
    // which signals the calling thread takes.
    unsafe {
        let mut stops: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut stops);
        for signum in [SIGINT, SIGTERM, SIGHUP] {
            libc::sigaddset(&mut stops, signum);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &stops, std::ptr::null_mut());
    }
}

/// What *signum* does now. A SIGHUP that is ignored stays so for the whole run: a
/// caller that launched `electricity` under `nohup` means it (issue #431's Signals
/// section: "honours `SIG_IGN` at start").
fn action_of(signum: i32) -> libc::sigaction {
    // SAFETY: only asks, and an action of zeros is the default one.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signum, std::ptr::null(), &mut current);
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc::channel};

    /// Every signal reaches all tests of this process.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Ctrl+C in a terminal, which is then closed, before anybody has looked.
    #[test]
    fn a_hangup_is_told_of_after_the_interrupt_beside_it() {
        let _alone = ONE_AT_A_TIME.lock().unwrap();
        if action_of(SIGHUP).sa_sigaction == libc::SIG_IGN {
            return;
        }
        for first in [SIGINT, SIGTERM].repeat(10) {
            let (ready, is_ready) = channel();
            let (raised, are_raised) = channel();
            let waiting = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let mut signals = Signals::watch(&CancellationToken::new());
                    ready.send(()).unwrap();
                    are_raised.recv().unwrap();
                    [signals.next().await, signals.next().await]
                })
            });
            is_ready.recv().unwrap();
            for signum in [SIGHUP, first] {
                // SAFETY: `watch` has replaced what would end this process.
                assert_eq!(unsafe { libc::raise(signum) }, 0);
            }
            raised.send(()).unwrap();
            assert_eq!(waiting.join().unwrap(), [first, SIGHUP]);
        }
    }

    #[test]
    fn a_runs_token_hears_of_a_signal_at_once_and_of_no_other_runs() {
        let _alone = ONE_AT_A_TIME.lock().unwrap();
        let (first, second) = (CancellationToken::new(), CancellationToken::new());
        // SAFETY: `mark_on_arrival` has replaced what would end this process, and
        // that stays when the mark is gone. `raise` returns after the handler has.
        let raise = || assert_eq!(unsafe { libc::raise(SIGTERM) }, 0);

        let mark = mark_on_arrival(SIGTERM, first.clone());
        raise();
        assert_eq!(first.signum(), Some(SIGTERM));
        signal_hook_registry::unregister(mark);
        raise();

        let mark = mark_on_arrival(SIGTERM, second.clone());
        assert!(!second.is_set());
        raise();
        assert_eq!(second.signum(), Some(SIGTERM));
        signal_hook_registry::unregister(mark);
    }
}
