//! The Signal's Biggest Calls (`design/tui-design.md` §2.2): the run's
//! calls by tokens, a loop's prompts together, and which rows of them
//! show.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::model::StatusKind;
use crate::plan::normalize_pass_segments;
use crate::rail::pass_number;
use crate::spending::{ANY_PASS, Call, CallKind, Spend, SpendingSource, pass_index};

/// One prompt of a row, or the row's only call.
#[derive(Debug, Clone, PartialEq)]
pub struct SingleCall {
    /// Its path, and `#1` and up after it for a step that ran again.
    pub id: String,
    pub path: String,
    /// The passes it is in, `repo-a src/orders/mapper.cs`. An unnamed
    /// loop's passes write one path, and are `pass 1` and up.
    pub passes: String,
    pub status: StatusKind,
    pub spend: Spend,
    /// The part of its input that was read again from cache.
    pub cached: Option<f64>,
}

/// A row of its own: an agent, or the prompts at one step of a loop.
#[derive(Debug, Clone, PartialEq)]
pub struct BiggestCall {
    /// Its only call's, or the prompts' one path after a `×`, which no
    /// path starts with.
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
    /// How many more there were past the model's log, which keeps the
    /// sum of those alone.
    pub unlisted: u64,
}

impl BiggestCall {
    pub fn count(&self) -> u64 {
        self.calls.len() as u64 + self.unlisted
    }

    pub fn is_shared(&self) -> bool {
        self.count() > 1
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
            name = format!("{name} ×{}", self.count());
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
    (sent > 0).then_some(cached as f64 / sent as f64)
}

/// The calls of the run, the largest first.
pub(crate) fn biggest_calls(
    source: &SpendingSource<'_>,
    calls: &[Call],
    owners: &BTreeMap<String, String>,
    statuses: &HashMap<&str, StatusKind>,
) -> Vec<BiggestCall> {
    // The calls at a path that several passes ran at are numbered.
    let numbered = calls.iter().filter(|call| call.nth > 0);
    let numbered: HashSet<&str> = numbered.map(|call| &*call.path).collect();
    let number_of = |call: &Call| {
        let is_numbered = numbered.contains(&*call.path) || source.model.ran_again(&call.path);
        is_numbered.then_some(call.nth)
    };
    let mut groups: Vec<Vec<&Call>> = Vec::new();
    let mut group_of: HashMap<String, usize> = HashMap::new();
    for call in calls {
        if call.kind == CallKind::Tool || call.path == "prime" {
            continue;
        }
        if call.kind == CallKind::Agent && call.summed.is_none() {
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
    let mut single_call_loops = HashMap::new();
    let mut rows: Vec<BiggestCall> = groups
        .into_iter()
        .map(|mut group| {
            group.sort_by_key(|call| {
                let tokens = std::cmp::Reverse(call.tokens());
                (call.summed.is_some(), call.running, tokens)
            });
            let first = group[0];
            let (phase, step) = name_of(source, &first.path, owners, &mut single_call_loops);
            let spend = Spend::of(group.iter().copied());
            let singles: Vec<SingleCall> = group
                .iter()
                .filter(|call| call.summed.is_none())
                .map(|&call| {
                    let number = number_of(call);
                    let mut passes = passes_of(source, &call.path);
                    if let Some(n) = number {
                        passes = format!("{passes} {}", pass_number(n));
                    }
                    let id = match number {
                        None | Some(0) => call.path.clone(),
                        Some(n) => format!("{}#{n}", call.path),
                    };
                    let spend = Spend::of([call]);
                    SingleCall {
                        id,
                        path: call.path.clone(),
                        passes: passes.trim_start().to_string(),
                        status: source.status_of(&call.path, statuses, &spend),
                        spend,
                        cached: cached_share([&call]),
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
            let unlisted = group.iter().filter_map(|call| call.summed).sum();
            let is_shared = singles.len() as u64 + unlisted > 1;
            let finished = || group.iter().filter(|call| !call.running);
            let finished_count: u64 = finished().map(|call| call.count()).sum();
            let average =
                || finished().map(|call| call.tokens()).sum::<u64>() / finished_count.max(1);
            let turns = &first.turn_lists.sent;
            let has_first_turn = turns.len() as u64 >= first.turns;
            let context = turns
                .last()
                .map(|&last| (turns.first().copied().filter(|_| has_first_turn), last));
            BiggestCall {
                id: match singles.as_slice() {
                    [only] if !is_shared => only.id.clone(),
                    _ => format!("×{}", normalize_pass_segments(&first.path)),
                },
                kind: first.kind,
                phase,
                step,
                status,
                spend,
                cached: cached_share(&group),
                context: context.filter(|_| first.kind == CallKind::Agent),
                each: (is_shared && finished_count > 0).then(average),
                model: group.iter().find_map(|call| call.model.clone()),
                calls: singles,
                unlisted,
            }
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.spend.tokens));
    rows
}

/// A call's phase and its step. A loop whose passes are one call each
/// is the step, as in the ledger. `single_call_loops` has the loops
/// looked up so far: it takes the whole plan, and is the same for every
/// pass of the loops around one.
fn name_of(
    source: &SpendingSource<'_>,
    path: &str,
    owners: &BTreeMap<String, String>,
    single_call_loops: &mut HashMap<String, bool>,
) -> (String, Option<String>) {
    let segments: Vec<&str> = path.split('.').skip(1).collect();
    let first = segments.first().copied().unwrap_or(path);
    let phase = owners.get(first).map_or(first, String::as_str);
    let is_pass = |segment: &&str| *segment == ANY_PASS || pass_index(segment).is_some();
    let mut step = segments.iter().rev().find(|segment| !is_pass(segment));
    if let Some(at) = segments.iter().rposition(is_pass) {
        let loop_path = format!("prime.{}", segments[..at].join("."));
        let loop_path = normalize_pass_segments(&loop_path);
        let is_step = |path: &String| source.passes_are_single_calls(path);
        if at > 0
            && *single_call_loops
                .entry(loop_path)
                .or_insert_with_key(is_step)
        {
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
    /// The other prompts of a shared row, from this one on, with those
    /// it has no call of.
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
        _ => prompts + usize::from((prompts as u64) < call.count()),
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
        let all = calls[at].count() as usize;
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
    use crate::observe::Event;
    use crate::plan::PlanTree;
    use std::time::Duration;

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
            unlisted: 0,
        }
    }

    fn lines(calls: &[BiggestCall], height: usize) -> Vec<String> {
        let text = |line: &CallLine| match line {
            CallLine::Call(at) => calls[*at].name(),
            CallLine::Prompt(at, i, _) => format!("- {}", calls[*at].calls[*i].passes),
            CallLine::OtherPrompts(at, from) => format!("+ {}", calls[*at].count() - *from as u64),
            CallLine::OtherCalls(from) => format!("+ {} calls", calls.len() - from),
        };
        let lines = call_lines(calls, height, &HashSet::new());
        assert!(lines.len() <= height);
        lines.iter().map(text).collect()
    }

    fn rows_of(kind: CallKind, calls: &[(&str, f64, u64)]) -> Vec<BiggestCall> {
        timed_rows_of(&PlanTree::empty(), kind, calls).0
    }

    /// The rows of `calls`, each a path, its start and its tokens, and
    /// the time they took.
    fn timed_rows_of(
        plan: &PlanTree,
        kind: CallKind,
        calls: &[(&str, f64, u64)],
    ) -> (Vec<BiggestCall>, Duration) {
        let ahead = |path: &str, start_s: f64| {
            let at_path = calls.iter().filter(|call| call.0 == path);
            at_path.filter(|call| call.1 < start_s).count() as u64
        };
        let calls: Vec<Call> = calls
            .iter()
            .map(|&(path, start_s, sent)| Call {
                path: path.to_string(),
                summed: None,
                kind,
                running: false,
                nth: ahead(path, start_s),
                start_s,
                end_s: 9.0,
                sent,
                received: 0,
                cached: None,
                cost_usd: None,
                turns: 0,
                turn_lists: Default::default(),
                model: None,
            })
            .collect();
        let mut model = crate::model::RunModel::new();
        let screen = crate::render::build_folded(
            "main.yml",
            "watch",
            plan,
            &mut model,
            None,
            crate::model::ProcessState::Running,
            0.0,
            "",
            &[],
            true,
            &Default::default(),
        );
        let source = SpendingSource {
            rows: &[],
            flat: &BTreeMap::new(),
            plan,
            header: &screen.header,
            state: None,
            model: &model,
            now: "",
        };
        let from = std::time::Instant::now();
        let rows = biggest_calls(&source, &calls, &BTreeMap::new(), &HashMap::new());
        (rows, from.elapsed())
    }

    /// An agent has a row of its own, and looking its loop up in the
    /// plan for each one takes hundreds of times as long.
    #[test]
    fn the_plan_is_read_once_for_all_the_agents_of_a_loop() {
        let steps: String = (0..200)
            .map(|n| format!("      - {{type: prompt, name: s{n}, template: hi}}\n"))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.yml");
        let document = format!(
            "name: main\ninterface:\n  inputs:\n    files: {{type: array}}\neffects:\n  - type: loop\n    name: edit\n    each: {{in: input.files, as: file}}\n    body:\n{steps}"
        );
        std::fs::write(&file, document).unwrap();
        let program = crate::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program(&program);
        let paths: Vec<String> = (0..2000)
            .map(|n| format!("prime.edit.iter_{n}.s0"))
            .collect();
        let calls: Vec<_> = paths.iter().map(|path| (path.as_str(), 1.0, 9)).collect();
        let fastest = |kind, rows| {
            let runs = (0..3).map(|_| {
                let (built, took) = timed_rows_of(&plan, kind, &calls);
                assert_eq!(built.len(), rows);
                took.as_secs_f64()
            });
            runs.fold(f64::MAX, f64::min)
        };
        let prompts = fastest(CallKind::Prompt, 1);
        let agents = fastest(CallKind::Agent, 2000);
        eprintln!("prompts: {prompts:.4}s, agents: {agents:.4}s");
        assert!(agents < 10.0 * prompts, "{:.1} times", agents / prompts);
    }

    /// Its passes have one path, so they are told apart by their start.
    #[test]
    fn an_unnamed_loops_prompts_keep_their_ids_and_names_while_the_order_changes() {
        let on = |second: u64| -> Vec<(String, String)> {
            let ask = "prime.ask";
            let calls = [(ask, 2.0, second), (ask, 1.0, 30), (ask, 3.0, 10)];
            let calls = rows_of(CallKind::Prompt, &calls);
            let lines = call_lines(&calls, 9, &HashSet::new());
            assert_eq!(lines.len(), 4);
            let id = |line| call_on(&calls, line).unwrap().0.to_string();
            let passes = |line: &CallLine| match line {
                CallLine::Prompt(at, i, _) => calls[*at].calls[*i].passes.clone(),
                _ => calls[0].name(),
            };
            lines.iter().map(|line| (id(line), passes(line))).collect()
        };
        let row = |id: &str, name: &str| (id.to_string(), name.to_string());
        let shared = row("×prime.ask", "ask ×3");
        let first = row("prime.ask", "pass 1");
        let second = row("prime.ask#1", "pass 2");
        let third = row("prime.ask#2", "pass 3");
        let as_started = [&shared, &first, &second, &third].map(Clone::clone);
        assert_eq!(on(20), as_started);
        assert_eq!(on(40), [shared, second, first, third]);
    }

    const ASK: &str = "prime.ask";

    fn at(second: u64) -> String {
        format!("2026-01-01T00:00:{second:02}Z")
    }

    /// An unnamed loop over one prompt, `prime.ask` in every pass.
    struct UnnamedLoop {
        plan: PlanTree,
        model: crate::model::RunModel,
        ask: serde_json::Value,
    }

    impl UnnamedLoop {
        fn new(flow: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("main.yml");
            let document = format!(
                "name: main\ninterface:\n  inputs:\n    files: {{type: array}}\neffects:\n  - type: loop\n    flow: {flow}\n    each: {{in: input.files, as: file}}\n    body:\n      - {{type: prompt, name: ask, template: hi}}\n"
            );
            std::fs::write(&file, document).unwrap();
            let program = crate::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
            let mut model = crate::model::RunModel::new();
            model.observe_event(&Event::RunStart {
                ts: at(0),
                run_id: "run-1".to_string(),
                pid: None,
                engine: None,
                config: None,
                label: None,
            });
            UnnamedLoop {
                plan: PlanTree::from_program(&program),
                model,
                ask: serde_json::Value::Null,
            }
        }

        fn start(&mut self, id: i64, second: u64) {
            self.model.observe_event(&Event::Start {
                ts: at(second),
                id: Some(id),
                path: ASK.to_string(),
                label: None,
            });
            self.ask = serde_json::json!({"created_at": at(second), "adapter": "openai"});
        }

        fn end(&mut self, id: i64, second: u64, sent: u64) {
            self.model.observe_event(&Event::End {
                ts: at(second),
                id: Some(id),
                path: ASK.to_string(),
                ok: true,
                ms: None,
                error: None,
                tokens_sent: Some(sent),
                tokens_received: Some(0),
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd: None,
            });
            self.ask["completed_at"] = at(second).into();
            self.ask["tokens_sent"] = sent.into();
        }

        fn end_run(&mut self, second: u64, error: &str) {
            self.model.observe_event(&Event::RunEnd {
                ts: at(second),
                ok: false,
                error: Some(error.to_string()),
                signal: None,
            });
        }

        fn spending(&mut self, now: u64) -> crate::spending::Spending {
            let state = serde_json::json!({
                "input": {"files": [1, 2, 3]},
                "prime": {
                    "value": null,
                    "meta": {"created_at": at(0)},
                    "ask": {"value": null, "meta": self.ask},
                },
            });
            let now = at(now);
            let screen = crate::render::build_folded(
                "main.yml",
                "watch",
                &self.plan,
                &mut self.model,
                Some(&state),
                crate::model::ProcessState::Running,
                0.0,
                &now,
                &[],
                true,
                &Default::default(),
            );
            let source = SpendingSource {
                rows: &screen.unfolded_rows,
                flat: &crate::model::flatten_state(&state),
                plan: &self.plan,
                header: &screen.header,
                state: Some(&state),
                model: &self.model,
                now: &now,
            };
            source.build()
        }

        /// The id, the pass and the tokens of every call, `None` for
        /// the running one's.
        fn calls(&mut self, now: u64) -> Vec<(String, String, Option<u64>)> {
            let rows = self.spending(now).calls;
            assert_eq!(rows.len(), 1);
            let singles = rows.into_iter().flat_map(|row| row.calls);
            singles
                .map(|call| {
                    let sent = (call.spend.running == 0).then_some(call.spend.tokens);
                    (call.id, call.passes, sent)
                })
                .collect()
        }
    }

    fn numbered(id: &str, pass: &str, sent: Option<u64>) -> (String, String, Option<u64>) {
        (id.to_string(), pass.to_string(), sent)
    }

    /// The state has the last pass's node, which an earlier pass with as
    /// many tokens sent looks like.
    #[test]
    fn passes_with_the_same_tokens_are_numbered_by_their_own_start() {
        let mut run = UnnamedLoop::new("chain");
        run.start(1, 0);
        run.end(1, 4, 100);
        run.start(2, 5);
        run.end(2, 9, 50);
        let first = numbered("prime.ask", "pass 1", Some(100));
        let second = numbered("prime.ask#1", "pass 2", Some(50));
        assert_eq!(run.calls(9), [first.clone(), second.clone()]);
        run.start(3, 10);
        let running = numbered("prime.ask#2", "pass 3", None);
        assert_eq!(run.calls(11), [first.clone(), second.clone(), running]);
        run.end(3, 14, 100);
        let third = numbered("prime.ask#2", "pass 3", Some(100));
        assert_eq!(run.calls(14), [first, third, second]);
    }

    /// Each input drawn on the chart: its start, its end and its tokens.
    fn drawn(run: &mut UnnamedLoop, now: u64) -> Vec<(f64, f64, f64)> {
        let spans = run.spending(now).spans;
        let mut drawn: Vec<_> = spans.iter().map(|s| (s.start_s, s.end_s, s.new)).collect();
        drawn.sort_by(|a, b| a.0.total_cmp(&b.0));
        drawn
    }

    #[test]
    fn passes_with_the_same_tokens_are_drawn_at_their_own_times() {
        let mut run = UnnamedLoop::new("chain");
        for (id, start) in [(1, 0), (2, 10), (3, 20)] {
            run.start(id, start);
            run.end(id, start + 4, 100);
        }
        let own = [(0.0, 4.0, 100.0), (10.0, 14.0, 100.0), (20.0, 24.0, 100.0)];
        assert_eq!(drawn(&mut run, 24), own);
        // The node is the running pass's until that one has ended.
        run.start(4, 30);
        assert_eq!(drawn(&mut run, 31), own);

        // In parallel, the node can be of a pass that isn't the last to end.
        let mut run = UnnamedLoop::new("tree");
        run.start(1, 0);
        run.start(2, 1);
        run.end(2, 3, 100);
        let of_second = run.ask.clone();
        run.end(1, 9, 100);
        run.ask = of_second;
        assert_eq!(drawn(&mut run, 9), [(0.0, 9.0, 100.0), (1.0, 3.0, 100.0)]);
    }

    /// Its `end` line has the tokens of all its attempts, and those of
    /// the model that checked it.
    #[test]
    fn a_call_whose_node_has_fewer_tokens_has_its_model() {
        let mut run = UnnamedLoop::new("chain");
        run.start(1, 0);
        run.end(1, 4, 100);
        run.ask["model"] = "m".into();
        run.ask["tokens_sent"] = 60.into();
        assert_eq!(run.spending(4).calls[0].model.as_deref(), Some("m"));
    }

    /// A start is read as soon as it is written, the state now and then.
    #[test]
    fn a_pass_that_isnt_in_the_state_yet_doesnt_take_the_last_ones_tokens() {
        let mut run = UnnamedLoop::new("chain");
        run.start(1, 0);
        run.end(1, 4, 100);
        let of_first = run.ask.clone();
        run.start(2, 4);
        run.ask = of_first;
        let first = numbered("prime.ask", "pass 1", Some(100));
        let second = numbered("prime.ask#1", "pass 2", None);
        assert_eq!(run.calls(5), [first, second]);
        assert_eq!(run.spending(5).tokens(), 100);
    }

    /// All of them are within a second of the node, which has its times
    /// to the microsecond.
    #[test]
    fn of_quick_passes_the_closest_one_has_the_node() {
        for last in 0..4 {
            let mut run = UnnamedLoop::new("tree");
            for id in 0..4 {
                let at = |ms: i64| format!("2026-01-01T00:00:00.{ms:03}Z");
                run.model.observe_event(&Event::Start {
                    ts: at(200 * id),
                    id: Some(id),
                    path: ASK.to_string(),
                    label: None,
                });
                run.model.observe_event(&Event::End {
                    ts: at(200 * id + 150),
                    id: Some(id),
                    path: ASK.to_string(),
                    ok: true,
                    ms: None,
                    error: None,
                    tokens_sent: Some(100),
                    tokens_received: Some(0),
                    tokens_cached_in: None,
                    tokens_cache_write: None,
                    cost_usd: None,
                });
            }
            let finer = |ms: i64| format!("2026-01-01T00:00:00.{ms:03}400Z");
            run.ask = serde_json::json!({
                "created_at": finer(200 * last),
                "completed_at": finer(200 * last + 150),
                "tokens_sent": 100,
            });
            let own = |n: i64| 0.2 * n as f64 + if n == last { 0.0004 } else { 0.0 };
            let starts = drawn(&mut run, 1).into_iter().map(|span| span.0);
            let apart = starts
                .zip(0..4)
                .map(|(start_s, n)| (start_s - own(n)).abs());
            assert!(apart.fold(0.0, f64::max) < 1e-6, "{last}");
        }
    }

    #[test]
    fn passes_that_run_at_once_keep_their_numbers_as_others_start_and_finish() {
        let mut run = UnnamedLoop::new("tree");
        run.start(1, 0);
        assert_eq!(run.calls(0), [numbered("prime.ask", "", None)]);
        run.start(2, 1);
        run.start(3, 2);
        assert_eq!(run.calls(3), [numbered("prime.ask", "pass 1", None)]);
        run.end(2, 4, 50);
        let second = numbered("prime.ask#1", "pass 2", Some(50));
        let first_running = numbered("prime.ask", "pass 1", None);
        assert_eq!(run.calls(4), [second.clone(), first_running]);
        run.end(1, 5, 30);
        let first = numbered("prime.ask", "pass 1", Some(30));
        let third_running = numbered("prime.ask#2", "pass 3", None);
        assert_eq!(run.calls(5), [second.clone(), first.clone(), third_running]);
        run.end(3, 6, 40);
        let third = numbered("prime.ask#2", "pass 3", Some(40));
        assert_eq!(run.calls(6), [second, third, first]);
    }

    #[test]
    fn the_last_pass_to_start_can_finish_first() {
        let mut run = UnnamedLoop::new("tree");
        run.start(1, 0);
        run.start(2, 1);
        run.end(2, 2, 50);
        let second = numbered("prime.ask#1", "pass 2", Some(50));
        let first = numbered("prime.ask", "pass 1", None);
        assert_eq!(run.calls(3), [second, first]);
    }

    #[test]
    fn a_pass_the_runs_end_cut_off_still_counts_whatever_the_error_says() {
        for error in ["Interrupted (Ctrl-C/SIGINT)", "prime: ask: exit 3"] {
            let mut run = UnnamedLoop::new("tree");
            run.start(1, 0);
            run.start(2, 1);
            run.start(3, 2);
            run.end(2, 4, 50);
            run.end_run(5, error);
            let second = numbered("prime.ask#1", "pass 2", Some(50));
            assert_eq!(run.calls(5), [second], "{error}");
        }
    }

    #[test]
    fn only_calls_at_one_path_are_numbered() {
        let calls = [
            ("prime.a", 2.0, 30),
            ("prime.a", 1.0, 20),
            ("prime.b", 3.0, 10),
        ];
        let rows = rows_of(CallKind::Agent, &calls);
        let calls: Vec<_> = rows.iter().flat_map(|row| &row.calls).collect();
        let passes: Vec<&str> = calls.iter().map(|call| call.passes.as_str()).collect();
        assert_eq!(passes, ["pass 2", "pass 1", ""]);
        assert!(rows.iter().all(|row| row.id == row.calls[0].id));
        assert_eq!(rows[0].id, "prime.a#1");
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
