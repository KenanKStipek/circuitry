use super::{SIGHUP, SIGINT, SIGTERM};
use tokio::signal::unix::{Signal, SignalKind, signal};

/// The signals that stop a run.
pub struct Signals {
    interrupt: Signal,
    terminate: Signal,
    /// `None` when it is ignored.
    hangup: Option<Signal>,
}

impl Signals {
    /// From here on, none of them ends the process by itself.
    pub fn watch() -> Self {
        let install = |kind, name: &str| {
            signal(kind).unwrap_or_else(|_| panic!("could not install a {name} handler"))
        };
        Signals {
            interrupt: install(SignalKind::interrupt(), "SIGINT"),
            terminate: install(SignalKind::terminate(), "SIGTERM"),
            hangup: (!sighup_is_already_ignored()).then(|| install(SignalKind::hangup(), "SIGHUP")),
        }
    }

    /// The next one that arrives.
    pub async fn next(&mut self) -> i32 {
        match self.hangup.as_mut() {
            Some(hangup) => tokio::select! {
                _ = self.interrupt.recv() => SIGINT,
                _ = self.terminate.recv() => SIGTERM,
                _ = hangup.recv() => SIGHUP,
            },
            None => tokio::select! {
                _ = self.interrupt.recv() => SIGINT,
                _ = self.terminate.recv() => SIGTERM,
            },
        }
    }
}

/// Whether SIGHUP is already ignored (`SIG_IGN`) on entry -- a caller
/// that launched `electricity` under `nohup` means it, and nothing here
/// must ever install a handler over that (issue #431's Signals
/// section: "honours `SIG_IGN` at start"). Queried directly via
/// `sigaction`, never changing the disposition itself (the *old*
/// argument is `null`).
fn sighup_is_already_ignored() -> bool {
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut current) != 0 {
            return false;
        }
        current.sa_sigaction == libc::SIG_IGN
    }
}
