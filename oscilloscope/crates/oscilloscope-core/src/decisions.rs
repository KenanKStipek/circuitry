//! What a phase of the Flow decided and what went wrong in it
//! (`design/tui-design.md` §2.3, "Decisions under their phase", issue
//! #941): each at its own moment, and the few words that name them.

use crate::level::is_under;
use crate::model::{NodeMeta, StatusKind};
use crate::observe::duration_seconds;
use crate::render::{Row, RowKind};
use crate::track::{PhaseRows, TrackCtx, call_name, is_leaf, subtree};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MomentKind {
    /// Handled when the run went on past it.
    Failed {
        handled: bool,
    },
    Warned,
    /// An `if` that took `else`.
    Else,
    /// An `if` that took `then`.
    Then,
}

/// One failure, warning or decision.
#[derive(Debug, Clone, PartialEq)]
pub struct Moment {
    pub kind: MomentKind,
    /// The step's name, or a warning's message.
    pub name: String,
    pub ts: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKind {
    Failed { handled: bool },
    Warned,
    Else,
    Routine,
}

/// One entry of a phase's decisions, without its glyph.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionWords {
    pub kind: WordKind,
    pub text: String,
}

/// Failures first, then warnings, then the `if`s that took `else`, each
/// by name and once (`×2` for the same one twice), and last how many
/// took `then`: `+1 routine`.
pub fn decision_words(moments: &[Moment]) -> Vec<DecisionWords> {
    let mut named: Vec<(WordKind, String, usize)> = Vec::new();
    let mut routine = 0;
    for moment in moments {
        let (kind, text) = match moment.kind {
            MomentKind::Failed { handled } => (
                WordKind::Failed { handled },
                format!("{} failed", moment.name),
            ),
            MomentKind::Warned => (WordKind::Warned, moment.name.clone()),
            MomentKind::Else => (WordKind::Else, format!("{} → else", moment.name)),
            MomentKind::Then => {
                routine += 1;
                continue;
            }
        };
        match named.iter_mut().find(|(k, t, _)| *k == kind && *t == text) {
            Some((_, _, times)) => *times += 1,
            None => named.push((kind, text, 1)),
        }
    }
    named.sort_by_key(|(kind, _, _)| match kind {
        WordKind::Failed { .. } => 0,
        WordKind::Warned => 1,
        WordKind::Else => 2,
        WordKind::Routine => 3,
    });
    let mut out: Vec<DecisionWords> = named
        .into_iter()
        .map(|(kind, text, times)| DecisionWords {
            kind,
            text: if times > 1 {
                format!("{text} ×{times}")
            } else {
                text
            },
        })
        .collect();
    if routine > 0 {
        out.push(DecisionWords {
            kind: WordKind::Routine,
            text: format!("+{routine} routine"),
        });
    }
    out
}

/// The moments of each of a level's phases, oldest first. A phase has
/// those of every step under it and of the decisions and reports beside
/// it on the level. An unnamed `if` has none: the engine writes nothing
/// for it.
pub(crate) fn phase_moments(
    host: &str,
    phases: &[PhaseRows<'_>],
    ctx: &TrackCtx<'_>,
) -> Vec<Vec<Moment>> {
    let mut out: Vec<Vec<Moment>> = phases
        .iter()
        .map(|phase| {
            std::iter::once(phase.row)
                .chain(phase.beside.iter().copied())
                .flat_map(|step| step_moments(step, ctx))
                .collect()
        })
        .collect();
    if out.is_empty() {
        return out;
    }
    for (path, report) in ctx.model.warnings() {
        if !is_under(host, path) {
            continue;
        }
        // An unnamed report has its container's path. The level's own is
        // the phase's that was the last to start by then.
        let at = phases
            .iter()
            .position(|p| {
                is_under(&p.row.path, path) || p.beside.iter().any(|r| is_under(&r.path, path))
            })
            .or_else(|| {
                phases.iter().rposition(|p| {
                    crate::track::started_at(p.row, ctx)
                        .and_then(|ts| duration_seconds(&ts, &report.ts))
                        .is_some_and(|s| s >= 0.0)
                })
            })
            .unwrap_or(0);
        out[at].push(warning(&report.message, Some(report.ts.clone())));
    }
    for moments in &mut out {
        moments.sort_by_cached_key(|m| {
            m.ts.as_deref()
                .and_then(crate::diff::parse_instant)
                .map_or((true, None), |at| (false, Some(at)))
        });
    }
    out
}

fn warning(message: &str, ts: Option<String>) -> Moment {
    Moment {
        kind: MomentKind::Warned,
        name: message.lines().next().unwrap_or_default().to_string(),
        ts,
    }
}

fn step_moments(step: &Row, ctx: &TrackCtx<'_>) -> Vec<Moment> {
    let rows = subtree(&step.path, ctx);
    let mut out = Vec::new();
    let mut failed: Vec<&str> = Vec::new();
    // From the innermost out: a container that failed because of a step
    // in it isn't named beside that step.
    for row in rows.iter().rev() {
        let node = ctx.flat.get(&row.path);
        let handled = match row.status.kind {
            StatusKind::Failed => Some(false),
            StatusKind::FailedHandled => Some(true),
            _ => None,
        };
        if let Some(handled) = handled {
            let because = failed
                .iter()
                .any(|path| is_under(&row.path, path));
            if !because && row.kind != RowKind::Pass {
                failed.push(&row.path);
                let name = if is_leaf(row) {
                    call_name(row, ctx).name
                } else {
                    row.label.clone()
                };
                out.push(Moment {
                    kind: MomentKind::Failed { handled },
                    name,
                    ts: ended_at(row, node, ctx),
                });
            }
        }
        if let (RowKind::If, Some(node)) = (row.kind, node) {
            if let Some(branch) = node.branch.as_deref() {
                out.push(Moment {
                    kind: if branch == "else" {
                        MomentKind::Else
                    } else {
                        MomentKind::Then
                    },
                    name: row.label.clone(),
                    ts: node.created_at.clone(),
                });
            }
        }
        if let (RowKind::Report, Some(node)) = (row.kind, node) {
            let level = node.value.get("level").and_then(|l| l.as_str());
            let seen = ctx.model.report_at(&row.path).is_some();
            let message = node.value.get("message").and_then(|m| m.as_str());
            if let (Some("warning"), false, Some(message)) = (level, seen, message) {
                out.push(warning(message, node.created_at.clone()));
            }
        }
    }
    out
}

fn ended_at(row: &Row, node: Option<&NodeMeta<'_>>, ctx: &TrackCtx<'_>) -> Option<String> {
    node.and_then(|n| n.completed_at.clone())
        .or_else(|| {
            let kept = ctx.model.last_step_interval(&row.path)?;
            Some(kept.end_ts.clone())
        })
        .or_else(|| node.and_then(|n| n.created_at.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moment(kind: MomentKind, name: &str) -> Moment {
        Moment {
            kind,
            name: name.to_string(),
            ts: None,
        }
    }

    fn words(moments: &[Moment]) -> Vec<String> {
        decision_words(moments)
            .into_iter()
            .map(|w| w.text)
            .collect()
    }

    #[test]
    fn failures_and_warnings_come_before_the_ifs_that_took_else() {
        let moments = [
            moment(MomentKind::Then, "needs_plan"),
            moment(MomentKind::Else, "clean_first"),
            moment(MomentKind::Warned, "Too many repositories."),
            moment(MomentKind::Else, "regenerate_client"),
            moment(MomentKind::Failed { handled: true }, "coverage"),
            moment(MomentKind::Then, "anything_to_fix"),
        ];
        assert_eq!(
            words(&moments),
            [
                "coverage failed",
                "Too many repositories.",
                "clean_first → else",
                "regenerate_client → else",
                "+2 routine",
            ]
        );
    }

    #[test]
    fn the_same_one_twice_is_named_once_with_its_count() {
        let moments = [
            moment(MomentKind::Else, "regenerate_client"),
            moment(MomentKind::Failed { handled: true }, "lint"),
            moment(MomentKind::Else, "regenerate_client"),
            moment(MomentKind::Failed { handled: true }, "lint"),
        ];
        assert_eq!(
            words(&moments),
            ["lint failed ×2", "regenerate_client → else ×2"]
        );
    }

    /// One the run went on past reads in the warning colour, the other
    /// in the error colour.
    #[test]
    fn a_handled_failure_is_never_counted_with_one_that_wasnt() {
        let moments = [
            moment(MomentKind::Failed { handled: true }, "lint"),
            moment(MomentKind::Failed { handled: false }, "lint"),
        ];
        assert_eq!(words(&moments), ["lint failed", "lint failed"]);
    }

    #[test]
    fn a_phase_that_decided_nothing_has_no_words() {
        assert_eq!(decision_words(&[]), []);
    }
}
