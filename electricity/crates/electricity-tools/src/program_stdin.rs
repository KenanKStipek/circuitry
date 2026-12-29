//! What the programs that a run starts have as their stdin
//! (`core/program_stdin.py`).
//!
//! They inherit that of the run. But in a run that may ask a question, the
//! lines there are its answers, so every program gets an empty stdin instead:
//! one that reads would take them away.

use std::cell::Cell;
use std::future::Future;
use std::process::Stdio;

tokio::task_local! {
    static IS_EMPTY: Cell<bool>;
}

/// *run*, whose programs all get an empty stdin if it *may_ask*.
pub fn of_a_run<F: Future>(may_ask: bool, run: F) -> impl Future<Output = F::Output> {
    IS_EMPTY.scope(Cell::new(may_ask), run)
}

/// From here on every program that the run starts gets an empty stdin.
pub fn make_empty() {
    // Outside of a run there is nobody to ask.
    let _ = IS_EMPTY.try_with(|is_empty| is_empty.set(true));
}

/// That of a program that is given no input.
pub(crate) fn program_stdin() -> Stdio {
    match IS_EMPTY.try_with(Cell::get) {
        Ok(true) => Stdio::null(),
        _ => Stdio::inherit(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_run_says_nothing_about_another() {
        let is_empty = || IS_EMPTY.try_with(Cell::get).ok();
        let inner = of_a_run(false, async { is_empty() });
        let both = of_a_run(true, async { (inner.await, is_empty()) });
        assert_eq!(both.await, (Some(false), Some(true)));
        make_empty();
        assert_eq!(is_empty(), None);
    }
}
