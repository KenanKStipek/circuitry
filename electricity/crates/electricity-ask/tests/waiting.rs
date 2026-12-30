//! A run that waits for a person's answer (`tests/ask/test_waiting.py`).

use electricity_ask::{Countdown, PausedTime};
use std::time::Duration;

const fn seconds(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[test]
fn a_countdown_when_the_computer_sleeps() {
    let mut countdown = Countdown::new(60_000, seconds(100));
    assert!(countdown.has_to_be_written(false, seconds(0)));
    countdown.tick(seconds(110), false);
    assert_eq!(countdown.remaining_ms(), 50_000);
    assert!(!countdown.has_to_be_written(false, seconds(10)));
    // An hour asleep: only the time of day has gone on.
    assert!(countdown.has_to_be_written(false, seconds(3610)));
    assert!(!countdown.has_to_be_written(false, seconds(3610)));
    countdown.tick(seconds(210), true);
    assert_eq!(countdown.remaining_ms(), 50_000);
    assert!(countdown.has_to_be_written(true, seconds(3710)));
    assert!(!countdown.has_to_be_written(true, seconds(9999)));
    // It goes on: nothing is off yet, and a reader has to know.
    assert!(countdown.has_to_be_written(false, seconds(3710)));
}

#[test]
fn what_runs_beside_a_question_is_no_pause() {
    let paused = PausedTime::default();
    let mut before = Duration::ZERO;
    let mut goes_on = || {
        std::thread::sleep(Duration::from_millis(20));
        // It is added up at the next change.
        paused.on_start("zz");
        paused.on_complete("zz");
        let so_far = paused.so_far();
        let went_on = so_far > before + Duration::from_millis(15);
        before = so_far;
        went_on
    };
    paused.on_start("prime");
    paused.on_start("prime.go");
    let first = paused.asking("prime.go");
    assert!(goes_on());
    paused.on_start("prime.other");
    paused.on_start("prime.go2");
    assert!(!goes_on(), "prime.go2 isn't inside prime.go, and runs");
    paused.on_complete("prime.go2");
    paused.on_start("prime.other.asks");
    assert!(!goes_on());
    let second = paused.asking("prime.other.asks");
    assert!(goes_on());
    drop(second);
    assert!(!goes_on());
    drop(first);
    assert!(!goes_on());
}

#[test]
fn a_countdown_is_written_now_and_then_for_whoever_goes_on_after_a_restart() {
    let mut countdown = Countdown::new(60_000, seconds(0));
    let is_written = |second: &u64| {
        // It stands from 24 on, and nothing about it changes then.
        let stands = *second > 23;
        countdown.tick(seconds(*second), stands);
        countdown.has_to_be_written(stands, seconds(*second))
    };
    let written: Vec<u64> = (0..35).filter(is_written).collect();
    assert_eq!(written, [0, 11, 22, 24]);
}
