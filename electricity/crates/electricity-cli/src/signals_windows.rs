//! A console tells the programs in it of Ctrl+C, of its own closing and of the
//! system going down. Any other program can ask through
//! [`electricity_platform::stop`], which is the same as Ctrl+C.

use super::{SIGHUP, SIGINT, SIGTERM};
use electricity_platform::stop::Requests;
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
}

/// The requests of other programs, waited for on a thread of their own.
struct Asked {
    requests: Arc<Requests>,
    arrived: UnboundedReceiver<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Signals {
    /// From here on, none of them ends the process by itself.
    pub fn watch() -> Self {
        const FAILED: &str = "could not install a console handler";
        Signals {
            ctrl_c: ctrl_c().expect(FAILED),
            ctrl_break: ctrl_break().expect(FAILED),
            close: ctrl_close().expect(FAILED),
            logoff: ctrl_logoff().expect(FAILED),
            shutdown: ctrl_shutdown().expect(FAILED),
            requests: Asked::listen()
                .inspect_err(|err| log::warn!("No other program can stop this run: {err}"))
                .ok(),
        }
    }

    /// The next one that arrives.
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
            _ = self.ctrl_c.recv() => SIGINT,
            _ = self.ctrl_break.recv() => SIGINT,
            () = asked => SIGINT,
            _ = self.close.recv() => SIGHUP,
            _ = self.logoff.recv() => SIGHUP,
            _ = self.shutdown.recv() => SIGTERM,
        }
    }
}

impl Asked {
    fn listen() -> std::io::Result<Self> {
        let requests = Arc::new(Requests::listen()?);
        let (arrive, arrived) = unbounded_channel();
        let waiting = requests.clone();
        let thread = std::thread::Builder::new()
            .name("electricity-stop-requests".to_string())
            .spawn(move || while waiting.wait() && arrive.send(()).is_ok() {})?;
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
