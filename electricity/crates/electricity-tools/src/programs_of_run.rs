//! What the programs that a run starts have as their stdin, and in their
//! environment (`core/programs_of_run.py`).
//!
//! They inherit the stdin of the run. But in a run that may ask a question, the
//! lines there are its answers, so every program gets an empty stdin instead:
//! one that reads would take them away. Each finds the id of the run in
//! `CIRCUITRY_RUN_ID`, so that `cof answer` can tell a program from a person.

use std::cell::Cell;
use std::future::Future;
use std::process::{Command, Stdio};

pub const RUN_ID: &str = "CIRCUITRY_RUN_ID";

struct OfRun {
    has_empty_stdin: Cell<bool>,
    run_id: String,
}

tokio::task_local! {
    static OF_RUN: OfRun;
}

/// *run*, whose programs all know its *run_id*, and get an empty stdin if it
/// *may_ask*.
pub fn of_a_run<F: Future>(
    run_id: &str,
    may_ask: bool,
    run: F,
) -> impl Future<Output = F::Output> + use<F> {
    let of_run = OfRun {
        has_empty_stdin: Cell::new(may_ask),
        run_id: run_id.to_string(),
    };
    OF_RUN.scope(of_run, run)
}

/// From here on every program that the run starts gets an empty stdin.
pub fn empty_program_stdin() {
    // Outside of a run there is nobody to ask.
    let _ = OF_RUN.try_with(|run| run.has_empty_stdin.set(true));
}

/// That of a program that is given no input.
pub(crate) fn program_stdin() -> Stdio {
    match OF_RUN.try_with(|run| run.has_empty_stdin.get()) {
        Ok(true) => Stdio::null(),
        _ => Stdio::inherit(),
    }
}

/// Adds the id of the run to the environment of *command*, which is complete.
pub(crate) fn tell(command: &mut Command) {
    let _ = OF_RUN.try_with(|run| {
        command.env(RUN_ID, &run.run_id);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_run_says_nothing_about_another() {
        let said = || {
            let about = |run: &OfRun| (run.has_empty_stdin.get(), run.run_id.clone());
            OF_RUN.try_with(about).ok()
        };
        let inner = of_a_run("b", false, async { said() });
        let both = of_a_run("a", true, async { (inner.await, said()) });
        let of = |is_empty, run_id: &str| Some((is_empty, run_id.to_string()));
        assert_eq!(both.await, (of(false, "b"), of(true, "a")));
        empty_program_stdin();
        assert_eq!(said(), None);
    }
}
