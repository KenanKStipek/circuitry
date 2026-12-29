//! A console tells the programs in it of Ctrl+C, of its own closing and of the
//! system going down. Any other program can ask through
//! [`electricity_platform::stop`], which is the same as Ctrl+C.

use super::{SIGHUP, SIGINT, SIGTERM};
use electricity_platform::stop::{ConsoleEvent, ConsoleEvents, Requests};
use electricity_value::CancellationToken;
use std::sync::Arc;
use tokio::signal::windows::{
    CtrlBreak, CtrlC, CtrlClose, CtrlLogoff, CtrlShutdown, ctrl_break, ctrl_c, ctrl_close,
    ctrl_logoff, ctrl_shutdown,
};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// What stops a run.
pub struct Signals {
    ctrl_c: CtrlC,
    ctrl_break: CtrlBreak,
    close: CtrlClose,
    logoff: CtrlLogoff,
    shutdown: CtrlShutdown,
    requests: Option<Asked>,
    /// Marks the console's events in the run's token.
    _marks: Option<ConsoleEvents>,
}

/// The requests of other programs, waited for on a thread of their own.
struct Asked {
    requests: Arc<Requests>,
    arrived: UnboundedReceiver<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Signals {
    /// From here on, none of them ends the process by itself, and *token* tells
    /// of one as soon as the thread that the system wakes for it has run.
    pub fn watch(token: &CancellationToken) -> Self {
        const FAILED: &str = "could not install a console handler";
        Signals {
            ctrl_c: ctrl_c().expect(FAILED),
            ctrl_break: ctrl_break().expect(FAILED),
            close: ctrl_close().expect(FAILED),
            logoff: ctrl_logoff().expect(FAILED),
            shutdown: ctrl_shutdown().expect(FAILED),
            requests: Asked::listen(token.clone())
                .inspect_err(|err| log::warn!("No other program can stop this run: {err}"))
                .ok(),
            // After tokio's: whatever is marked, `next` hears of it.
            _marks: mark_console_events(token.clone()),
        }
    }

    /// The next one that arrives. Of several that wait, the ones that count as
    /// SIGHUP are the last: they must not make a second signal of another.
    pub async fn next(&mut self) -> i32 {
        let requests = &mut self.requests;
        let asked = async {
            let arrived = match requests {
                Some(asked) => asked.arrived.recv().await,
                None => None,
            };
            if arrived.is_none() {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            _ = self.ctrl_c.recv() => SIGINT,
            _ = self.ctrl_break.recv() => SIGINT,
            () = asked => SIGINT,
            _ = self.shutdown.recv() => SIGTERM,
            _ = self.close.recv() => SIGHUP,
            _ = self.logoff.recv() => SIGHUP,
        }
    }

    /// From here on, each of them ends the process again. tokio's handler stays, but
    /// passes an event on once nobody waits for it any more, and so does ours.
    pub fn give_back(self) {}
}

/// Without it the token only hears of an event through [`Signals::next`].
fn mark_console_events(token: CancellationToken) -> Option<ConsoleEvents> {
    let mark = move |event| {
        token.mark(match event {
            ConsoleEvent::Interrupt => SIGINT,
            ConsoleEvent::Close => SIGHUP,
            ConsoleEvent::Shutdown => SIGTERM,
        });
    };
    ConsoleEvents::listen(mark).ok()
}

impl Asked {
    fn listen(token: CancellationToken) -> std::io::Result<Self> {
        let requests = Arc::new(Requests::listen()?);
        let (arrive, arrived) = unbounded_channel();
        let waiting = requests.clone();
        let thread = std::thread::Builder::new()
            .name("electricity-stop-requests".to_string())
            .spawn(move || {
                while waiting.wait() {
                    token.mark(SIGINT);
                    if arrive.send(()).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Asked {
            requests,
            arrived,
            thread: Some(thread),
        })
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.requests.end();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
