//! What the page's tests and `pnpm dev` run on: each recorded run as the page would hear of it.
//! `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.

mod playback;

use oscilloscope_core::format;
use playback::{Player, Recording};
use serde_json::{Value, json};
use studio_core::document;
use studio_core::run_list::{RunLine, RunList, RunListTotals};
use studio_core::run_view::time_text;

/// When a page is told: at most ten times a second, and never faster than something happens.
fn told(moments: &[i64]) -> Vec<i64> {
    let mut told: Vec<i64> = Vec::new();
    for at in moments {
        // What comes in between is in the next one.
        let next = (at + 99) / 100 * 100;
        if told.last() != Some(&next) {
            told.push(next);
        }
    }
    told
}

fn recorded(name: &str) -> Value {
    let mut player = Player::new(name);
    let mut moments = told(&player.recording.moments()).into_iter();
    let first = player.at(moments.next().unwrap()).view();
    let mut shown = first.clone();
    let mut changes = Vec::new();
    for at in moments {
        let view = player.at(at).view();
        if let Some(change) = shown.change_to(&view) {
            changes.push(json!([at, change]));
        }
        shown = view;
    }
    let end = player.end();
    let now = "2026-12-28T00:00:00Z";
    let steps = shown.steps.iter();
    let steps = steps.filter_map(|step| Some((step.id.clone(), json!(end.detail(&step.id)?))));
    let steps = steps.collect::<serde_json::Map<_, _>>();
    let did = end.last_steps(now);
    let values = end.values(None, now);
    let ids = values.rows.iter().filter_map(|row| row.id.as_ref());
    let each = ids.filter_map(|id| Some((id.clone(), json!(end.value(id, now)?))));
    let each = each.collect::<serde_json::Map<_, _>>();
    let document = player.recording.document();
    let text = std::fs::read_to_string(&document).unwrap();
    let file = document.file_name().unwrap().to_string_lossy();
    let folder = document.parent().unwrap();
    let outline = document::check(folder, &file, &text, None).outline;
    json!({
        "outline": outline, "did": did,
        "first": first, "changes": changes, "last": shown,
        "steps": steps, "values": values, "value": each,
    })
}

/// The run in the list, at a moment of it or at its end.
fn line(name: &str, at: Option<i64>) -> RunLine {
    let mut player = Player::new(name);
    let moment = match at {
        Some(at) => player.at(at),
        None => player.end(),
    };
    let head = moment.head();
    RunLine {
        name: head.name,
        document: head.document,
        can_stop: head.status.is_going(),
        // Only the clock of when it ended.
        ended: head.ended.map(|at| at[11..19].to_string()),
        ..moment.line()
    }
}

fn totals() -> RunListTotals {
    let runs = playback::all().into_iter();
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
    let lines = playback::all().into_iter().map(|name| line(&name, None));
    let mut lines: Vec<RunLine> = lines.collect();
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
    let now = now.to_string() + "\n";
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../app/src/core/recorded-runs.json"
    );
    if std::env::var_os("UPDATE_RECORDED").is_some() {
        std::fs::write(path, &now).unwrap();
    }
    let recorded = std::fs::read_to_string(path).unwrap_or_default();
    // Not the two texts themselves: they are long.
    assert!(
        recorded.replace("\r\n", "\n") == now,
        "recorded-runs.json is old"
    );
}
