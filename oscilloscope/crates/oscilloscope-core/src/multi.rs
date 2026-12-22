//! What several runs share on one screen: the Combined Signal's
//! scale, each run's colour role, and the newest finished step across
//! the runs. Terminal- and IO-independent, so a test builds its own
//! inputs with no real run or terminal involved.

/// The shared scale's own series: the smallest of `{1, 2, 2.5, 4,
/// 5, 8} × 10^n` at or above `need`, growing only and only by
/// whole steps from whatever `floor` already is (never sliding back
/// down, and never skipping a step on the way up). Starting at `n =
/// 1` (10, 20, ...), not `n = 2`, so the received axis's own 80 t
/// no-history start is itself a member -- a single-run axis's own
/// doubling series is unrelated, starting wherever its own history
/// (or lack of it) does.
fn round_top_series_min(floor: u64, need: u64) -> u64 {
    const STEPS: [f64; 6] = [1.0, 2.0, 2.5, 4.0, 5.0, 8.0];
    if need <= floor {
        return floor;
    }
    let mut candidates: Vec<u64> = Vec::new();
    let mut magnitude = 10u64;
    while magnitude <= need.max(100) * 10 {
        for step in STEPS {
            let value = (step * magnitude as f64).round() as u64;
            if value >= floor {
                candidates.push(value);
            }
        }
        magnitude *= 10;
    }
    candidates
        .into_iter()
        .filter(|&v| v >= need)
        .min()
        .unwrap_or(need)
}

/// The Combined Signal's and the Signal tiles' own shared scale: one
/// round top for the largest 100 ms-bucketed column (finished tokens
/// plus a running prompt's own live estimate, the same figure a
/// single run's own axis already sizes itself from --
/// [`crate::screens::SignalScreen::largest_col_sent`]/
/// `largest_col_received`) across every run, at or above 1.5× that
/// largest column, growing only. `floor` is the previous frame's own
/// top (the single-run Signal's own no-history starting axis, 600
/// sent or 80 received, for a first computation -- so the scale is
/// never 0 even before any column exists), so the scale only ever
/// grows across a live run's own redraws.
pub fn shared_signal_axis_top(largest_column: u64, floor: u64) -> u64 {
    let need = (largest_column as f64 * 1.5).ceil() as u64;
    round_top_series_min(floor, need)
}

/// The shared scale's own starting floor, before any column exists
/// anywhere (so the scale is never 0): the smallest value in the
/// shared scale's own series at or above the single-run Signal's
/// own no-history starting axis (600 sent, 80 received) -- 800 and
/// 80 respectively.
pub fn shared_signal_axis_starting_top(no_history_start: u64) -> u64 {
    round_top_series_min(0, no_history_start)
}

/// The Signal axis label (issue #698, shared by a single run's own
/// axis and the shared/Combined Signal scale alike, issue #715): one
/// decimal place in `k` from 1,000 up (`5.0k`, `8.0k`), the plain
/// token figure below it (`400 t`).
pub fn format_shared_axis_label(n: u64) -> String {
    if n >= 1_000 {
        // The arrows' own one-letter form, so a top past a million
        // reads `1.5M`, not a run of thousands.
        crate::format::format_tokens_arrow(n)
    } else {
        format!("{n} t")
    }
}

/// Six roles (`run.1`..`run.6`, issue #698) -- past six runs the
/// set repeats (issue #677, §9.5, for the Combined Signal; a tile
/// itself only ever needs one role per run, never a full palette of
/// its own).
pub fn run_role_index(run_position: usize) -> usize {
    run_position % 6
}

/// The newest finished (or handled-failed) row across every run
/// (DESIGN.md §3.2: "the status line shows the newest finished
/// step across every run"), ties broken by run order (`entries`'
/// own order, which the caller already keeps in launch order) then
/// by plan order (already resolved inside each run's own
/// [`crate::screens::last_finished_row`], which keeps the earlier of
/// two exactly-tied rows in plan-walk order, not `Iterator::max_by`'s
/// own later-one-wins rule).
pub fn newest_finished_across_runs(
    entries: &[(String, Option<crate::screens::SignalLastFinished>)],
) -> Option<(String, crate::screens::SignalLastFinished)> {
    let mut best: Option<(i64, usize)> = None;
    for (i, (_, lf)) in entries.iter().enumerate() {
        let Some(lf) = lf else { continue };
        let Some(ts) = lf.ts.as_deref() else { continue };
        let Some(parsed) = crate::diff::parse_instant(ts) else {
            continue;
        };
        let numeric = parsed.timestamp_millis();
        let replace = match best {
            Some((best_ts, _)) => numeric > best_ts,
            None => true,
        };
        if replace {
            best = Some((numeric, i));
        }
    }
    best.map(|(_, i)| (entries[i].0.clone(), entries[i].1.clone().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StatusKind;
    use crate::render::RowKind;

    #[test]
    fn shared_signal_axis_top_rounds_15x_the_largest_column_up() {
        // 1.5 x 3,160 -> 4,740 -> 5.0k; 1.5 x 4,912 -> 7,368 -> 8.0k.
        assert_eq!(shared_signal_axis_top(3_160, 0), 5_000);
        assert_eq!(shared_signal_axis_top(4_912, 0), 8_000);
    }

    #[test]
    fn shared_signal_axis_top_never_shrinks() {
        let top = shared_signal_axis_top(4_912, 0);
        assert_eq!(shared_signal_axis_top(100, top), top);
    }

    #[test]
    fn shared_signal_axis_top_grows_by_whole_steps() {
        let first = shared_signal_axis_top(1_000, 0);
        let grown = shared_signal_axis_top(10_000, first);
        assert!(grown > first);
    }

    fn last_finished(label: &str, ts: &str) -> crate::screens::SignalLastFinished {
        crate::screens::SignalLastFinished {
            label: label.to_string(),
            kind: RowKind::Tool,
            status: StatusKind::Done,
            tokens: None,
            ts: Some(ts.to_string()),
        }
    }

    #[test]
    fn newest_finished_across_runs_picks_the_latest_ts() {
        let entries = vec![
            (
                "a.yml".to_string(),
                Some(last_finished("x", "2026-01-01T00:00:01Z")),
            ),
            (
                "b.yml".to_string(),
                Some(last_finished("y", "2026-01-01T00:00:02Z")),
            ),
        ];
        let (doc, lf) = newest_finished_across_runs(&entries).unwrap();
        assert_eq!(doc, "b.yml");
        assert_eq!(lf.label, "y");
    }

    #[test]
    fn newest_finished_across_runs_breaks_a_tie_by_run_order() {
        let entries = vec![
            (
                "a.yml".to_string(),
                Some(last_finished("x", "2026-01-01T00:00:01Z")),
            ),
            (
                "b.yml".to_string(),
                Some(last_finished("y", "2026-01-01T00:00:01Z")),
            ),
        ];
        let (doc, _) = newest_finished_across_runs(&entries).unwrap();
        assert_eq!(doc, "a.yml", "the earlier run order wins an exact tie");
    }

    #[test]
    fn newest_finished_across_runs_skips_runs_with_nothing_finished_yet() {
        let entries = vec![
            ("a.yml".to_string(), None),
            (
                "b.yml".to_string(),
                Some(last_finished("y", "2026-01-01T00:00:01Z")),
            ),
        ];
        let (doc, _) = newest_finished_across_runs(&entries).unwrap();
        assert_eq!(doc, "b.yml");
    }

    #[test]
    fn shared_signal_axis_top_reaches_below_1_000_for_a_small_column() {
        // The received top (`400 t`) is below 1,000 -- the label
        // format starts using `k` at 1,000, but the value itself is
        // never floored there.
        assert_eq!(shared_signal_axis_top(206, 0), 400);
    }

    #[test]
    fn shared_signal_axis_starting_top_is_never_0() {
        assert_eq!(shared_signal_axis_starting_top(600), 800);
        assert_eq!(shared_signal_axis_starting_top(80), 80);
    }

    #[test]
    fn format_shared_axis_label_matches_the_frames() {
        assert_eq!(format_shared_axis_label(5_000), "5.0k");
        assert_eq!(format_shared_axis_label(8_000), "8.0k");
        assert_eq!(format_shared_axis_label(2_500), "2.5k");
        assert_eq!(format_shared_axis_label(400), "400 t");
    }

    #[test]
    fn format_shared_axis_label_scales_past_thousands() {
        assert_eq!(format_shared_axis_label(250_000), "250k");
        assert_eq!(format_shared_axis_label(1_500_000), "1.5M");
        assert_eq!(format_shared_axis_label(2_000_000_000), "2.0G");
    }

    #[test]
    fn run_role_index_repeats_past_six_runs() {
        assert_eq!(run_role_index(0), 0);
        assert_eq!(run_role_index(5), 5);
        assert_eq!(run_role_index(6), 0);
        assert_eq!(run_role_index(7), 1);
    }
}
