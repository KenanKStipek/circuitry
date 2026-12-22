//! The Signal's Biggest Calls (`design/tui-design.md` §2.2): the run's
//! calls by tokens, a loop's prompts together, and which rows of them
//! show.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::model::StatusKind;
use crate::plan::normalize_pass_segments;
use crate::spending::{Call, CallKind, Spend, SpendingSource, pass_index};

/// One prompt of a row, or the row's only call.
#[derive(Debug, Clone, PartialEq)]
pub struct SingleCall {
    /// Its path, and `#1` and up after it for a step that ran again.
    pub id: String,
    pub path: String,
    /// The passes it is in, `repo-a src/orders/mapper.cs`.
    pub passes: String,
    pub status: StatusKind,
    pub spend: Spend,
    /// The part of its input that was read again from cache.
    pub cached: Option<f64>,
}

/// A row of its own: an agent, or the prompts at one step of a loop.
#[derive(Debug, Clone, PartialEq)]
pub struct BiggestCall {
    pub id: String,
    pub kind: CallKind,
    pub phase: String,
    /// `None` for a phase that is the call itself.
    pub step: Option<String>,
    pub status: StatusKind,
    pub spend: Spend,
    pub cached: Option<f64>,
    /// An agent's context in its first turn and in its last. No first
    /// one when the engine kept only the later turns.
    pub context: Option<(Option<u64>, u64)>,
    /// The average of the finished prompts of a shared row.
    pub each: Option<u64>,
    pub model: Option<String>,
    /// The largest first, those still running last.
    pub calls: Vec<SingleCall>,
}

impl BiggestCall {
    pub fn is_shared(&self) -> bool {
        self.calls.len() > 1
    }

    fn finished(&self) -> usize {
        self.calls.len() - self.spend.running as usize
    }

    /// `build › edit_files ×22`.
    pub fn name(&self) -> String {
        let mut name = self.phase.clone();
        if let Some(step) = &self.step {
            name = format!("{name} › {step}");
        }
        if self.is_shared() {
            name = format!("{name} ×{}", self.calls.len());
        }
        name
    }

    /// `prompts · 8 running · staged/writer`.
    pub fn kind_text(&self) -> String {
        let noun = match self.kind {
            CallKind::Agent => "agent",
            CallKind::Decision => "decision",
            CallKind::Prompt | CallKind::Tool => "prompt",
        };
        let mut text = noun.to_string();
        if self.is_shared() {
            text = format!("{noun}s");
        }
        match self.spend.running {
            0 => {}
            _ if !self.is_shared() => text.push_str(" · running"),
            running => text = format!("{text} · {running} running"),
        }
        if let Some(model) = &self.model {
            text = format!("{text} · {model}");
        }
        text
    }
}

fn cached_share<'a>(calls: impl IntoIterator<Item = &'a &'a Call>) -> Option<f64> {
    let known = calls.into_iter().filter(|call| call.sent > 0);
    let known = known.filter_map(|call| Some((call.cached?, call.sent)));
    let (cached, sent) = known.fold((0, 0), |sum, call| (sum.0 + call.0, sum.1 + call.1));
    (sent > 0).then(|| cached as f64 / sent as f64)
}

/// The calls of the run, the largest first.
pub(crate) fn biggest_calls(
    source: &SpendingSource<'_>,
    calls: &[Call],
    owners: &BTreeMap<String, String>,
    statuses: &HashMap<&str, StatusKind>,
) -> Vec<BiggestCall> {
    let mut groups: Vec<Vec<&Call>> = Vec::new();
    let mut group_of: HashMap<String, usize> = HashMap::new();
    for call in calls {
        if call.kind == CallKind::Tool || call.path == "prime" {
            continue;
        }
        if call.kind == CallKind::Agent {
            groups.push(vec![call]);
            continue;
        }
        let at = *group_of
            .entry(normalize_pass_segments(&call.path))
            .or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
        groups[at].push(call);
    }
    let mut times_seen: HashMap<&str, usize> = HashMap::new();
    let mut rows: Vec<BiggestCall> = groups
        .into_iter()
        .map(|mut group| {
            group.sort_by_key(|call| (call.running, std::cmp::Reverse(call.tokens())));
            let first = group[0];
            let (phase, step) = name_of(source, &first.path, owners);
            let spend = Spend::of(group.iter().copied());
            let singles: Vec<SingleCall> = group
                .iter()
                .map(|&call| {
                    let seen = times_seen.entry(call.path.as_str()).or_default();
                    let id = match *seen {
                        0 => call.path.clone(),
                        n => format!("{}#{n}", call.path),
                    };
                    *seen += 1;
                    let spend = Spend::of([call]);
                    SingleCall {
                        id,
                        passes: passes_of(source, &call.path),
                        status: source.status_of(&call.path, statuses, &spend),
                        spend,
                        cached: cached_share([&call]),
                        path: call.path.clone(),
                    }
                })
                .collect();
            let is_failed = |call: &&SingleCall| call.status == StatusKind::Failed;
            let status = match singles.as_slice() {
                [only] => only.status,
                _ if spend.running > 0 => StatusKind::Running,
                all if all.iter().any(|call| is_failed(&call)) => StatusKind::Failed,
                _ => StatusKind::Done,
            };
            let is_shared = singles.len() > 1;
            let finished: Vec<u64> = group
                .iter()
                .filter(|call| !call.running)
                .map(|call| call.tokens())
                .collect();
            let average = || finished.iter().sum::<u64>() / finished.len().max(1) as u64;
            let turns = &first.turn_lists.sent;
            let has_first_turn = turns.len() as u64 >= first.turns;
            let context = turns
                .last()
                .map(|&last| (turns.first().copied().filter(|_| has_first_turn), last));
            BiggestCall {
                id: if is_shared {
                    normalize_pass_segments(&first.path)
                } else {
                    singles[0].id.clone()
                },
                kind: first.kind,
                phase,
                step,
                status,
                spend,
                cached: cached_share(&group),
                context: context.filter(|_| first.kind == CallKind::Agent),
                each: (is_shared && !finished.is_empty()).then(average),
                model: group.iter().find_map(|call| call.model.clone()),
                calls: singles,
            }
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.spend.tokens));
    rows
}

/// A call's phase and its step. A loop whose passes are one call each
/// is the step, as in the ledger.
fn name_of(
    source: &SpendingSource<'_>,
    path: &str,
    owners: &BTreeMap<String, String>,
) -> (String, Option<String>) {
    let segments: Vec<&str> = path.split('.').skip(1).collect();
    let first = segments.first().copied().unwrap_or(path);
    let phase = owners.get(first).map_or(first, String::as_str);
    let is_pass = |segment: &&str| pass_index(segment).is_some();
    let mut step = segments.iter().rev().find(|segment| !is_pass(segment));
    if let Some(at) = segments.iter().rposition(is_pass) {
        let loop_path = format!("prime.{}", segments[..at].join("."));
        if at > 0 && source.passes_are_single_calls(&loop_path) {
            step = segments.get(at - 1);
        }
    }
    let step = step.filter(|step| **step != phase).map(|s| s.to_string());
    (phase.to_string(), step)
}

fn passes_of(source: &SpendingSource<'_>, path: &str) -> String {
    let mut names = Vec::new();
    let mut at = 0;
    for segment in path.split('.') {
        let end = at + segment.len();
        if let Some(index) = pass_index(segment) {
            names.push(source.pass_name(&path[..at.saturating_sub(1)], index));
        }
        at = end + 1;
    }
    names.join(" ")
}

/// A row of Biggest Calls as drawn, by its index in the list of calls.
#[derive(Debug, Clone, PartialEq)]
pub enum CallLine {
    Call(usize),
    /// A prompt of a shared row, and whether it is the last row there.
    Prompt(usize, usize, bool),
    /// The other prompts of a shared row, from this one on.
    OtherPrompts(usize, usize),
    /// The calls from this one on.
    OtherCalls(usize),
}

/// The rows of `calls` that fit in `height`. A shared row with a prompt
/// in `in_ledger` doesn't open.
pub fn call_lines(
    calls: &[BiggestCall],
    height: usize,
    in_ledger: &HashSet<&str>,
) -> Vec<CallLine> {
    let tokens: u64 = calls.iter().map(|call| call.spend.tokens).sum();
    let large = calls.partition_point(|call| call.spend.tokens * 100 >= tokens.max(1));
    // Many small calls and no large one show as many as fit.
    let large = if large == 0 { calls.len() } else { large };
    let mut shown = large;
    if large + usize::from(large < calls.len()) > height {
        shown = height.saturating_sub(1).min(large);
    }
    let mut spare = height.saturating_sub(shown + usize::from(shown < calls.len()));

    let rows_for = |call: &BiggestCall, prompts: usize| match prompts {
        0 => 0,
        _ => prompts + usize::from(prompts < call.calls.len()),
    };
    let mut opened = vec![0; shown];
    let mut grew = true;
    while std::mem::take(&mut grew) {
        for (at, call) in calls[..shown].iter().enumerate() {
            let is_in_ledger = |single: &SingleCall| in_ledger.contains(single.path.as_str());
            if !call.is_shared()
                || opened[at] == call.finished()
                || call.calls.iter().any(is_in_ledger)
            {
                continue;
            }
            let more = rows_for(call, opened[at] + 1) - rows_for(call, opened[at]);
            if more <= spare {
                spare -= more;
                opened[at] += 1;
                grew = true;
            }
        }
    }

    let mut lines = Vec::new();
    for (at, &prompts) in opened.iter().enumerate() {
        lines.push(CallLine::Call(at));
        let all = calls[at].calls.len();
        lines.extend((0..prompts).map(|i| CallLine::Prompt(at, i, i + 1 == all)));
        if prompts > 0 && prompts < all {
            lines.push(CallLine::OtherPrompts(at, prompts));
        }
    }
    if shown < calls.len() && height > 0 {
        lines.push(CallLine::OtherCalls(shown));
    }
    lines
}

/// What a line opens and is selected by: its id, and the path of its
/// call. A shared row opens its largest prompt.
pub fn call_on<'a>(calls: &'a [BiggestCall], line: &CallLine) -> Option<(&'a str, &'a str)> {
    match *line {
        CallLine::Call(at) => {
            let call = calls.get(at)?;
            Some((&call.id, &call.calls.first()?.path))
        }
        CallLine::Prompt(at, prompt, _) => {
            let single = calls.get(at)?.calls.get(prompt)?;
            Some((&single.id, &single.path))
        }
        CallLine::OtherPrompts(..) | CallLine::OtherCalls(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of prompts of these sizes, then `running` more.
    fn row(name: &str, sizes: &[u64], running: usize) -> BiggestCall {
        let spend = |tokens, prompts, running| Spend {
            tokens,
            prompts,
            running,
            ..Default::default()
        };
        let finished = sizes.iter().map(|&tokens| spend(tokens, 1, 0));
        let calls: Vec<SingleCall> = finished
            .chain((0..running).map(|_| spend(0, 1, 1)))
            .enumerate()
            .map(|(i, spend)| SingleCall {
                id: format!("prime.{name}.iter_{i}"),
                path: format!("prime.{name}.iter_{i}"),
                passes: format!("{i}"),
                status: StatusKind::Done,
                spend,
                cached: None,
            })
            .collect();
        BiggestCall {
            id: format!("prime.{name}"),
            kind: CallKind::Prompt,
            phase: name.to_string(),
            step: None,
            status: StatusKind::Done,
            spend: spend(sizes.iter().sum(), calls.len() as u64, running as u64),
            cached: None,
            context: None,
            each: None,
            model: None,
            calls,
        }
    }

    fn lines(calls: &[BiggestCall], height: usize) -> Vec<String> {
        let text = |line: &CallLine| match line {
            CallLine::Call(at) => calls[*at].name(),
            CallLine::Prompt(at, i, _) => format!("- {}", calls[*at].calls[*i].passes),
            CallLine::OtherPrompts(at, from) => format!("+ {}", calls[*at].calls.len() - from),
            CallLine::OtherCalls(from) => format!("+ {} calls", calls.len() - from),
        };
        let lines = call_lines(calls, height, &HashSet::new());
        assert!(lines.len() <= height);
        lines.iter().map(text).collect()
    }

    #[test]
    fn prompts_open_in_the_rows_to_spare_one_more_each_in_turn() {
        let calls = [
            row("edit", &[40, 30, 20], 0),
            row("plan", &[60], 0),
            row("check", &[20, 10], 2),
        ];
        let closed = ["edit ×3", "plan", "check ×4"];
        assert_eq!(lines(&calls, 3), closed);
        assert_eq!(lines(&calls, 4), closed);
        assert_eq!(
            lines(&calls, 5),
            ["edit ×3", "- 0", "+ 2", "plan", "check ×4"]
        );
        // One prompt left is a row as much as its count would be.
        assert_eq!(
            lines(&calls, 7),
            ["edit ×3", "- 0", "+ 2", "plan", "check ×4", "- 0", "+ 3"]
        );
        assert_eq!(
            lines(&calls, 20),
            [
                "edit ×3",
                "- 0",
                "- 1",
                "- 2",
                "plan",
                "check ×4",
                "- 0",
                "- 1",
                "+ 2"
            ]
        );
    }

    #[test]
    fn calls_under_1_percent_share_the_last_row_with_those_that_dont_fit() {
        let calls = [
            row("a", &[600], 0),
            row("b", &[300], 0),
            row("c", &[95], 0),
            row("d", &[4], 0),
            row("e", &[1], 0),
        ];
        assert_eq!(lines(&calls, 9), ["a", "b", "c", "+ 2 calls"]);
        assert_eq!(lines(&calls, 3), ["a", "b", "+ 3 calls"]);
        assert_eq!(lines(&calls, 0), Vec::<String>::new());
        let small: Vec<_> = (0..200).map(|_| row("s", &[1], 0)).collect();
        assert_eq!(lines(&small, 3), ["s", "s", "+ 198 calls"]);
    }

    #[test]
    fn a_shared_row_with_a_prompt_in_the_ledger_stays_closed() {
        let calls = [row("edit", &[40, 30], 0), row("plan", &[20, 10], 0)];
        let in_ledger = HashSet::from(["prime.edit.iter_1"]);
        assert_eq!(
            call_lines(&calls, 9, &in_ledger),
            [
                CallLine::Call(0),
                CallLine::Call(1),
                CallLine::Prompt(1, 0, false),
                CallLine::Prompt(1, 1, true)
            ]
        );
    }

    #[test]
    fn a_shared_row_opens_its_largest_prompt_and_a_count_opens_nothing() {
        let calls = [row("edit", &[40, 30], 0)];
        let on = |line| call_on(&calls, &line);
        assert_eq!(
            on(CallLine::Call(0)),
            Some(("prime.edit", "prime.edit.iter_0"))
        );
        assert_eq!(
            on(CallLine::Prompt(0, 1, true)).map(|(_, path)| path),
            Some("prime.edit.iter_1")
        );
        assert_eq!(on(CallLine::OtherPrompts(0, 1)), None);
    }
}
