//! What the page's tests and `pnpm dev` run on: each recorded run as the page would hear of it.
//! `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.

mod playback;

use oscilloscope_core::format;
use playback::{Recording, is_committed, line, recorded};
use serde_json::{Value, json};
use studio_core::run_list::{RunLine, RunList, RunListTotals};
use studio_core::run_view::time_text;

/// The runs of the list: all but `release`, which is there only once the page has started it.
fn listed() -> impl Iterator<Item = String> {
    playback::all().into_iter().filter(|name| name != "release")
}

fn totals() -> RunListTotals {
    let runs = listed();
    let runs =
        runs.map(|name| Recording::open(&name).state["runtime"]["last_run"]["totals"].take());
    let runs: Vec<Value> = runs.collect();
    let sum = |name: &str| {
        runs.iter()
            .filter_map(|run| run[name].as_f64())
            .sum::<f64>()
    };
    RunListTotals {
        runs: runs.len() as u32,
        tokens: format::format_tokens((sum("tokens_sent") + sum("tokens_received")) as u64),
        cost: Some(format::format_cost(sum("cost_usd"), true)),
    }
}

#[test]
fn the_pages_recorded_runs_are_these() {
    let runs = playback::all().into_iter().map(|name| {
        let run = recorded(&name);
        (name, run)
    });
    let runs = runs.collect::<serde_json::Map<_, _>>();
    let mut lines: Vec<RunLine> = listed().map(|name| line(&name, None)).collect();
    lines.sort_by(|a, b| b.started.cmp(&a.started));
    let list = RunList {
        totals: totals(),
        lines,
    };
    let running = line("issue", Some(36_000));
    // For the page's clocks, around every place where the rule for a time changes.
    let times = [
        0,
        49,
        50,
        1_250,
        5_449,
        5_450,
        9_950,
        59_949,
        59_950,
        60_000,
        60_500,
        82_005,
        119_499,
        119_500,
        754_000,
        3_599_499,
        3_599_500,
        3_629_999,
        3_630_000,
        86_369_999,
        86_370_000,
        88_200_000,
        200_000_000,
    ];
    let times = times.map(|time| (time, time_text(time)));
    let now = json!({"runs": runs, "list": list, "running": running, "times": times});
    is_committed("recorded-runs.json", &now);
}
