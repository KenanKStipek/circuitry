//! A second Ctrl-C kills a `finally:` step's process and ends this one. The
//! only test of its binary: what it calls leaves the registry locked for good.

// Its step is a shell's `exec`; `windows.rs` of electricity-cli has the like.
#![cfg(unix)]

use electricity_tools::process::{RunOpts, run_tracked};
use electricity_tools::run_processes::kill_every_process;
use electricity_value::CancellationToken;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

#[test]
fn a_step_that_a_second_signal_kills_gets_no_further() {
    let folder = std::env::temp_dir().join(format!("second-signal-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let started = folder.join("started");
    let script = format!("touch '{}'; exec sleep 60", started.display());
    let (went_on, step) = channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let command = ["sh", "-c", &script].map(str::to_string);
        let opts = RunOpts {
            new_session: true,
            ..RunOpts::default()
        };
        let token = CancellationToken::new();
        let run = run_tracked(&command, &opts, &token, None, None, None);
        let done = runtime.block_on(run).map(|done| done.exit_code);
        went_on.send(done.ok()).unwrap();
    });
    let patience = Instant::now() + Duration::from_secs(30);
    while !started.exists() {
        assert!(Instant::now() < patience, "the step didn't start");
        std::thread::sleep(Duration::from_millis(10));
    }
    kill_every_process();
    let answer = step.recv_timeout(Duration::from_millis(500));
    std::fs::remove_dir_all(&folder).ok();
    assert_eq!(answer, Err(RecvTimeoutError::Timeout));
}
