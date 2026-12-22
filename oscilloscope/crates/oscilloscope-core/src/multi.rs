//! What several runs share on one screen: the newest finished step
//! across them. Terminal- and IO-independent, so a test builds its own
//! inputs with no real run or terminal involved.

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

    fn last_finished(label: &str, ts: &str) -> crate::screens::SignalLastFinished {
        crate::screens::SignalLastFinished {
            name: crate::step_name::StepName::plain(label),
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
        assert_eq!(lf.name, crate::step_name::StepName::plain("y"));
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
}
