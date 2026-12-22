//! What hangs from a finished phase on the Flow's track
//! (`design/tui-design.md` §2.3, issue #941): its failed steps, its
//! warnings, the `if`s that took `else`, and a count of the others.
//!
//! A named `if`'s branch comes from its `decision` lines on
//! `--events`, else from its node in the state. An unnamed `if` has
//! no node, so only its `decision` lines tell. So do the lines of an
//! `if` whose node has left the state with its `use`.

use crate::diff::parse_instant;
use crate::level::is_under;
use crate::model::StatusKind;
use crate::plan::{Flow, PlanEntryKind, normalize_pass_segments};
use crate::render::{Row, RowKind};
use crate::track::{TrackCtx, children, is_live, later_steps, pass_index};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One of the things hanging from a phase, `times` for the same step
/// saying the same thing more than once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hanger {
    Failed {
        name: String,
        /// The failure stopped at a step that carried on.
        handled: bool,
        times: usize,
    },
    Warning {
        message: String,
        times: usize,
    },
    Else {
        name: String,
        times: usize,
    },
    /// How many `if`s took `then`.
    Routine(usize),
}

impl Hanger {
    pub fn glyph(&self) -> Option<char> {
        match self {
            Hanger::Failed { .. } => Some('✗'),
            Hanger::Warning { .. } => Some('▲'),
            Hanger::Else { .. } => Some('◆'),
            Hanger::Routine(_) => None,
        }
    }

    /// The text after the glyph.
    pub fn words(&self) -> String {
        let (text, times) = match self {
            Hanger::Failed { name, times, .. } => (format!("{name} failed"), *times),
            Hanger::Warning { message, times } => (message.clone(), *times),
            Hanger::Else { name, times } => (format!("{name} → else"), *times),
            Hanger::Routine(count) => return format!("+{count} routine"),
        };
        if times > 1 {
            format!("{text} ×{times}")
        } else {
            text
        }
    }

    fn times_mut(&mut self) -> &mut usize {
        match self {
            Hanger::Failed { times, .. }
            | Hanger::Warning { times, .. }
            | Hanger::Else { times, .. }
            | Hanger::Routine(times) => times,
        }
    }
}

/// Which phase each step of the level belongs to: itself, or for a
/// `report` or an `if` that is no phase, the one before it.
struct Owners<'a> {
    host: &'a str,
    by_step: HashMap<&'a str, usize>,
    /// The level is one parallel section, its own only phase.
    whole: bool,
}

impl Owners<'_> {
    fn of_step(&self, path: &str) -> Option<usize> {
        if self.whole {
            return is_under(self.host, path).then_some(0);
        }
        let rest = path.strip_prefix(self.host)?.strip_prefix('.')?;
        let step = rest.split('.').next().unwrap_or(rest);
        let end = self.host.len() + 1 + step.len();
        self.by_step.get(&path[..end]).copied()
    }

    /// The phase of what an event says at `path`. One without a name
    /// has the path of its container, the level itself here: it comes
    /// after the step that last started.
    fn of_event(&self, path: &str, after: Option<&str>) -> Option<usize> {
        if !is_under(self.host, path) {
            return None;
        }
        self.of_step(path)
            .or_else(|| after.and_then(|step| self.of_step(step)))
            .or(Some(0))
    }
}

/// Each phase's hangers, by what it says and the step that says it.
#[derive(Default)]
struct Hung {
    hangers: Vec<Hanger>,
    seen: BTreeMap<(String, bool, String), usize>,
}

impl Hung {
    fn add(&mut self, step: &str, hanger: Hanger) {
        let handled = matches!(hanger, Hanger::Failed { handled: true, .. });
        let key = (normalize_pass_segments(step), handled, hanger.words());
        if let Some(&at) = self.seen.get(&key) {
            *self.hangers[at].times_mut() += 1;
        } else {
            self.seen.insert(key, self.hangers.len());
            self.hangers.push(hanger);
        }
    }
}

/// The hangers of each of `phases`, the steps of the level `host` that
/// are phases, among all its `steps`. A phase that is still running
/// or waiting has none.
pub(crate) fn phase_hangers(
    host: &str,
    steps: &[&Row],
    phases: &[&Row],
    run_ended: bool,
    ctx: &TrackCtx<'_>,
) -> Vec<Vec<Hanger>> {
    if phases.is_empty() {
        return Vec::new();
    }
    let mut by_step = HashMap::new();
    let mut before = 0;
    for step in steps {
        if let Some(at) = phases.iter().position(|p| p.path == step.path) {
            before = at;
        }
        by_step.insert(step.path.as_str(), before);
    }
    let owners = Owners {
        host,
        by_step,
        whole: phases[0].path == host,
    };
    let shows: Vec<bool> = phases
        .iter()
        .map(|p| !is_live(p.status.kind) && (run_ended || p.status.kind != StatusKind::Pending))
        .collect();
    let mut hung: Vec<Hung> = phases.iter().map(|_| Hung::default()).collect();
    for (row, handled) in failed_steps(ctx) {
        if let Some(at) = owners.of_step(&row.path).filter(|&at| shows[at]) {
            let name = failed_step_name(row, ctx);
            hung[at].add(
                &row.path,
                Hanger::Failed {
                    name,
                    handled,
                    times: 1,
                },
            );
        }
    }
    for warning in warnings(ctx) {
        let at = owners.of_event(&warning.path, warning.after.as_deref());
        if let Some(at) = at.filter(|&at| shows[at]) {
            let message = warning
                .message
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            hung[at].add(&warning.path, Hanger::Warning { message, times: 1 });
        }
    }
    let mut routine = vec![0; phases.len()];
    for decision in decisions(ctx) {
        // A level that is itself a named `if` was decided outside it.
        if decision.named && decision.path == host && !owners.whole {
            continue;
        }
        let at = owners.of_event(&decision.path, decision.after.as_deref());
        let Some(at) = at.filter(|&at| shows[at]) else {
            continue;
        };
        if decision.took_else {
            let name = decision.name;
            hung[at].add(&decision.path, Hanger::Else { name, times: 1 });
        } else {
            routine[at] += 1;
        }
    }
    hung.into_iter()
        .zip(routine)
        .map(|(mut phase, routine)| {
            if routine > 0 {
                phase.hangers.push(Hanger::Routine(routine));
            }
            phase.hangers
        })
        .collect()
}

/// Every step that failed by itself, in row order, and whether its
/// failure was handled: by its own `on_error`, or by a container that
/// carried on. A container that failed with a step in it is left out.
fn failed_steps<'a>(ctx: &TrackCtx<'a>) -> Vec<(&'a Row, bool)> {
    let mut explained: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    // A container's row comes before those of its steps.
    for row in ctx.unfolded_rows.iter().rev() {
        let mut handled = match row.status.kind {
            StatusKind::Failed => false,
            StatusKind::FailedHandled => true,
            _ => continue,
        };
        if row.kind == RowKind::Pass || explained.contains(row.path.as_str()) {
            continue;
        }
        let mut path = row.path.as_str();
        while let (false, Some((container, _))) = (handled, path.rsplit_once('.')) {
            path = container;
            let Some(&at) = ctx.positions.get(container) else {
                continue;
            };
            let container = &ctx.unfolded_rows[at];
            if container.kind == RowKind::Pass {
                continue;
            }
            match container.status.kind {
                StatusKind::Failed => {
                    explained.insert(&container.path);
                }
                StatusKind::FailedHandled => {
                    explained.insert(&container.path);
                    handled = true;
                }
                // The run's own row is done only once it all is.
                StatusKind::Done => handled = true,
                _ => {}
            }
        }
        out.push((row, handled));
    }
    out.reverse();
    out
}

/// A failed step's name, as a call's row has it: the pass's label when
/// the step is all the pass does, `label › step` when it isn't, else
/// the step's own name.
fn failed_step_name(row: &Row, ctx: &TrackCtx<'_>) -> String {
    let label = row.path.rsplit_once('.').and_then(|(pass, _)| {
        let index = pass_index(pass)?;
        let (section, _) = pass.rsplit_once('.')?;
        let label = crate::rail::pass_label(section, index, ctx.flat)?;
        let alone = children(pass, ctx).len() == 1 && later_steps(&row.path, ctx).is_empty();
        Some((label, alone))
    });
    match label {
        Some((label, true)) => label,
        Some((label, false)) => format!("{label} › {}", row.label),
        None => row.label.clone(),
    }
}

struct Warned {
    path: String,
    message: String,
    after: Option<String>,
}

/// Every warning of the run: those on `--events`, then those only the
/// state has, which only a named `report` leaves there.
fn warnings(ctx: &TrackCtx<'_>) -> Vec<Warned> {
    let from_events = ctx.model.warnings().iter().map(|w| Warned {
        path: w.path.clone(),
        message: w.message.clone(),
        after: w.after.clone(),
    });
    let from_state = ctx
        .unfolded_rows
        .iter()
        .filter(|r| r.kind == RowKind::Report && ctx.model.report_at(&r.path).is_none())
        .filter_map(|r| {
            let value = ctx.flat.get(&r.path)?.value;
            (value.get("level")?.as_str()? == "warning").then_some(())?;
            Some(Warned {
                path: r.path.clone(),
                message: value.get("message")?.as_str()?.to_string(),
                after: None,
            })
        });
    from_events.chain(from_state).collect()
}

struct Decided {
    path: String,
    name: String,
    named: bool,
    took_else: bool,
    after: Option<String>,
}

/// Every `if` the run decided, in the order it did.
fn decisions(ctx: &TrackCtx<'_>) -> Vec<Decided> {
    let mut by_path: BTreeMap<&str, Vec<&crate::model::DecisionSighting>> = BTreeMap::new();
    for decision in ctx.model.decisions() {
        by_path.entry(&decision.path).or_default().push(decision);
    }
    let mut out: Vec<(Option<&str>, Decided)> = Vec::new();
    for (path, decided) in &by_path {
        for (nth, decision) in decided.iter().enumerate() {
            let own_name = named_if(path, nth, ctx);
            let named = own_name.is_some();
            let name = own_name.unwrap_or_else(|| unnamed_if(path, nth, decided.len(), ctx));
            out.push((
                Some(&decision.ts),
                Decided {
                    path: path.to_string(),
                    name,
                    named,
                    took_else: decision.took_else,
                    after: decision.after.clone(),
                },
            ));
        }
    }
    for (path, node) in ctx.flat {
        let Some(branch) = node.branch.as_deref() else {
            continue;
        };
        if by_path.contains_key(path.as_str()) {
            continue;
        }
        out.push((
            node.created_at.as_deref(),
            Decided {
                path: path.clone(),
                name: step_label(path, ctx),
                named: true,
                took_else: branch == "else",
                after: None,
            },
        ));
    }
    out.sort_by_cached_key(|(ts, _)| ts.and_then(parse_instant));
    out.into_iter().map(|(_, decided)| decided).collect()
}

fn step_label(path: &str, ctx: &TrackCtx<'_>) -> String {
    match ctx.positions.get(path) {
        Some(&at) => ctx.unfolded_rows[at].label.clone(),
        None => path.rsplit('.').next().unwrap_or(path).to_string(),
    }
}

/// The name of the `nth` decision at `path`, when it is the one of the
/// named `if` there. The unnamed ones in its branches share its path
/// and come after its own.
fn named_if(path: &str, nth: usize, ctx: &TrackCtx<'_>) -> Option<String> {
    let entries = ctx.plan.match_path(path).map(|m| m.entries);
    let is_if = match entries {
        Some(entries) if !entries.is_empty() => entries
            .iter()
            .any(|e| matches!(e.kind, PlanEntryKind::If { named: true, .. })),
        // Without a plan for it, only its node tells.
        _ => ctx.flat.get(path).is_some_and(|n| n.branch.is_some()),
    };
    let only_its_own = nth == 0 || unnamed_ifs(path, ctx).next().is_none();
    (is_if && only_its_own).then(|| step_label(path, ctx))
}

fn unnamed_ifs<'a>(
    path: &str,
    ctx: &TrackCtx<'a>,
) -> impl Iterator<Item = &'a crate::plan::UnnamedIfDecision> + use<'a> {
    let host = normalize_pass_segments(path);
    ctx.plan
        .unnamed_if_decisions()
        .iter()
        .filter(move |d| d.host_path == host)
}

/// An unnamed `if`'s name is its condition. Several in one container
/// share its path: they are told apart by their order, when each ran
/// once, one after the other, and are plain `if` otherwise.
fn unnamed_if(path: &str, nth: usize, decided: usize, ctx: &TrackCtx<'_>) -> String {
    let ifs: Vec<_> = unnamed_ifs(path, ctx).collect();
    let entries = ctx.plan.match_path(path).map_or(&[][..], |m| m.entries);
    let own = usize::from(
        entries
            .iter()
            .any(|e| matches!(e.kind, PlanEntryKind::If { named: true, .. })),
    );
    let in_order = !entries.iter().any(|e| {
        matches!(
            e.kind,
            PlanEntryKind::Loop { named: false, .. } | PlanEntryKind::Dynamic { flow: Flow::Tree }
        )
    });
    let found = match ifs.as_slice() {
        [only] => Some(only),
        several if in_order && several.len() + own == decided => several.get(nth - own),
        _ => None,
    };
    found
        .and_then(|d| d.condition.as_ref())
        .map_or_else(|| "if".to_string(), crate::rail::condense_condition)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track::Track;
    use crate::track::tests::track_with;
    use serde_json::{Value, json};

    const AT: &str = "2026-01-01T00:00:00Z";

    /// `work`, holding `steps`, and then `after`.
    fn work_of(steps: &str) -> String {
        let steps: String = steps.lines().map(|l| format!("      {l}\n")).collect();
        format!(
            "name: main\ninterface: {{inputs: {{items: {{type: array}}}}}}\neffects:\n  - type: dynamic\n    name: work\n    effects:\n{steps}  - {}\n",
            tool("after", "")
        )
    }

    fn tool(name: &str, more: &str) -> String {
        format!(
            "{{type: tool, name: {name}, provider: shell, {more}params: {{command: \"true\", allowed_commands: [\"true\"]}}}}"
        )
    }

    fn if_of(name: &str, expr: &str) -> String {
        let name = if name.is_empty() {
            String::new()
        } else {
            format!("name: {name}, ")
        };
        format!(
            "{{type: if, {name}if: {{mode: cel, expr: \"{expr}\"}}, then: [{{type: report, message: going on}}]}}"
        )
    }

    fn done(meta: Value) -> Value {
        let mut node = json!({"value": null, "meta": {"created_at": AT, "completed_at": AT}});
        let all = node["meta"].as_object_mut().unwrap();
        all.extend(meta.as_object().unwrap().clone());
        node
    }

    fn running() -> Value {
        json!({"value": null, "meta": {"created_at": AT, "completed_at": null}})
    }

    /// `node` with `steps` in it.
    fn holding(mut node: Value, steps: Value) -> Value {
        let all = node.as_object_mut().unwrap();
        all.extend(steps.as_object().unwrap().clone());
        node
    }

    /// The state while `after` runs, or once the run has ended.
    fn state_of(work: Value, after: Value) -> Value {
        json!({"prime": {"meta": {"created_at": AT}, "work": work, "after": after}})
    }

    fn track_from(document: &str, state: &Value, events: &[Value]) -> Track {
        let mut model = crate::model::RunModel::new();
        for event in events {
            model.observe_event(&crate::observe::parse_event(event).unwrap());
        }
        track_with(document, state, &mut model)
    }

    fn decision(path: &str, branch: &str) -> Value {
        json!({"v": 1, "ts": AT, "ev": "decision", "path": path, "kind": "if", "mode": "cel",
            "branch": branch, "values": {}})
    }

    fn report(path: &str, level: &str, message: &str) -> Value {
        json!({"v": 1, "ts": AT, "ev": "report", "path": path, "level": level, "message": message})
    }

    fn start(path: &str) -> Value {
        json!({"v": 1, "ts": AT, "ev": "start", "id": 1, "path": path, "type": "tool"})
    }

    fn end(path: &str) -> Value {
        json!({"v": 1, "ts": AT, "ev": "end", "id": 1, "path": path, "type": "tool", "ok": true,
            "ms": 0})
    }

    /// The hangers of the phase `name`, as they read.
    fn texts(track: &Track, name: &str) -> Vec<String> {
        let phase = track.phases.iter().find(|p| p.name == name).unwrap();
        let text = |h: &Hanger| match h.glyph() {
            Some(glyph) => format!("{glyph} {}", h.words()),
            None => h.words(),
        };
        phase.hangers.iter().map(text).collect()
    }

    /// Failures, warnings, the `if`s that took `else`, and a count of
    /// those that took `then`, whichever came first.
    #[test]
    fn failures_come_first_then_warnings_then_else_and_the_routine_count_last() {
        let steps = [
            format!("- {}", if_of("fast", "true")),
            format!("- {}", if_of("gate", "false")),
            "- {type: report, level: warning, message: low disk}".to_string(),
            format!("- {}", tool("lint", "on_error: continue, ")),
            format!("- {}", if_of("tidy", "true")),
        ];
        let work = holding(
            done(json!({})),
            json!({
                "fast": done(json!({"branch": "then"})),
                "gate": done(json!({"branch": "else"})),
                "lint": done(json!({"error": "exit 1"})),
                "tidy": done(json!({"branch": "then"})),
            }),
        );
        let events = [
            decision("prime.work.fast", "then"),
            decision("prime.work.gate", "else"),
            report("prime.work", "warning", "low\ndisk"),
            report("prime.work", "info", "still going"),
            decision("prime.work.tidy", "then"),
        ];
        let document = work_of(&steps.join("\n"));
        let track = track_from(&document, &state_of(work, running()), &events);
        assert_eq!(
            texts(&track, "work"),
            ["✗ lint failed", "▲ low disk", "◆ gate → else", "+2 routine"]
        );
    }

    /// The same `if` in two passes is one text; another one isn't.
    /// Without `decision` lines the state's nodes say the same.
    #[test]
    fn the_same_if_taking_else_in_two_passes_reads_times_two() {
        let steps = format!(
            "- type: loop\n  name: each\n  each: {{in: input.items, as: n}}\n  body:\n    - {}\n    - {}",
            if_of("gate", "false"),
            if_of("tidy", "false"),
        );
        let pass = |tidy: &str| json!({"gate": done(json!({"branch": "else"})), "tidy": done(json!({"branch": tidy}))});
        let each = holding(
            done(json!({})),
            json!({"iter_0": pass("else"), "iter_1": pass("then")}),
        );
        let state = state_of(holding(done(json!({})), json!({"each": each})), running());
        let at = |n: usize, name: &str| format!("prime.work.each.iter_{n}.{name}");
        let events = [
            decision(&at(0, "gate"), "else"),
            decision(&at(0, "tidy"), "else"),
            decision(&at(1, "gate"), "else"),
            decision(&at(1, "tidy"), "then"),
        ];
        let want = ["◆ gate → else ×2", "◆ tidy → else", "+1 routine"];
        for events in [&events[..], &[]] {
            let track = track_from(&work_of(&steps), &state, events);
            assert_eq!(texts(&track, "work"), want);
        }
    }

    /// Every failed step and every warning is there by name, however
    /// many: only the same one again is a `×N`.
    #[test]
    fn failures_and_warnings_are_never_in_the_routine_count() {
        let names = ["a", "b", "c", "d", "e", "f"];
        let steps: Vec<String> = names
            .iter()
            .map(|n| format!("- {}", tool(n, "on_error: skip, ")))
            .collect();
        let mut failed = serde_json::Map::new();
        for name in names {
            failed.insert(name.to_string(), done(json!({"error": "exit 1"})));
        }
        let events = [
            report("prime.work", "warning", "slow"),
            report("prime.work", "warning", "slower"),
            report("prime.work", "warning", "slow"),
        ];
        let work = holding(done(json!({})), Value::Object(failed));
        let state = state_of(work, running());
        let track = track_from(&work_of(&steps.join("\n")), &state, &events);
        let mut want: Vec<String> = names.iter().map(|n| format!("✗ {n} failed")).collect();
        want.extend(["▲ slow ×2".to_string(), "▲ slower".to_string()]);
        assert_eq!(texts(&track, "work"), want);
    }

    /// A step's failure is handled by its own `on_error` or by its
    /// container's; the container it brought down isn't one more.
    #[test]
    fn a_failure_is_handled_when_it_or_what_it_is_in_carries_on() {
        let handled = |steps: &str, work: Value, after: Value| {
            let track = track_from(&work_of(steps), &state_of(work, after), &[]);
            match track.phases[0].hangers.as_slice() {
                [Hanger::Failed { name, handled, .. }] => (name.clone(), *handled),
                other => panic!("one failure, not {other:?}"),
            }
        };
        let failed = || done(json!({"error": "exit 1"}));
        let lint = |more: &str| format!("- {}", tool("lint", more));
        assert_eq!(
            handled(
                &lint("on_error: continue, "),
                holding(done(json!({})), json!({"lint": failed()})),
                running()
            ),
            ("lint".to_string(), true)
        );
        assert_eq!(
            handled(
                &lint(""),
                holding(failed(), json!({"lint": failed()})),
                json!({})
            ),
            ("lint".to_string(), false)
        );
        let group = format!(
            "- type: dynamic\n  name: group\n  on_error: continue\n  effects:\n    - {}",
            tool("lint", "")
        );
        let inner = holding(failed(), json!({"lint": failed()}));
        assert_eq!(
            handled(
                &group,
                holding(done(json!({})), json!({"group": inner})),
                running()
            ),
            ("lint".to_string(), true)
        );
    }

    #[test]
    fn a_running_phase_has_none_until_it_finishes() {
        let document = work_of(&format!(
            "- {}\n- {}",
            if_of("gate", "false"),
            tool("b", "")
        ));
        let events = [decision("prime.work.gate", "else")];
        let steps = json!({"gate": done(json!({"branch": "else"}))});
        let state = json!({"prime": {"meta": {"created_at": AT},
            "work": holding(running(), steps.clone())}});
        let track = track_from(&document, &state, &events);
        assert_eq!(texts(&track, "work"), [""; 0]);
        let state = state_of(holding(done(json!({})), steps), running());
        let track = track_from(&document, &state, &events);
        assert_eq!(texts(&track, "work"), ["◆ gate → else"]);
    }

    /// An `if` that only reports, and a report without a name, belong
    /// to the phase before them, or to the first when none comes before.
    #[test]
    fn what_is_no_phase_hangs_from_the_phase_before_it() {
        let document = format!(
            "name: main\neffects:\n  - {}\n  - {}\n  - {}\n  - {}\n  - {}\n",
            if_of("early", "false"),
            tool("one", ""),
            if_of("late", "false"),
            tool("two", ""),
            tool("three", ""),
        );
        let state = json!({"prime": {
            "meta": {"created_at": AT},
            "early": done(json!({"branch": "else"})),
            "one": done(json!({})),
            "late": done(json!({"branch": "else"})),
            "two": done(json!({})),
            "three": running(),
        }});
        let events = [
            decision("prime.early", "else"),
            start("prime.one"),
            end("prime.one"),
            decision("prime.late", "else"),
            start("prime.two"),
            end("prime.two"),
            report("prime", "warning", "slow"),
        ];
        let track = track_from(&document, &state, &events);
        let names: Vec<&str> = track.phases.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["one", "two", "three"]);
        assert_eq!(texts(&track, "one"), ["◆ early → else", "◆ late → else"]);
        assert_eq!(texts(&track, "two"), ["▲ slow"]);
    }

    /// An `if` without a name leaves no node: its `decision` lines
    /// tell of it, by its condition.
    #[test]
    fn an_if_without_a_name_reads_its_condition() {
        let document = work_of(&format!(
            "- {}\n- {}",
            if_of("", "state.input.n > 4"),
            if_of("", "state.input.n > 9"),
        ));
        let state = state_of(done(json!({})), running());
        let events = [
            decision("prime.work", "then"),
            decision("prime.work", "else"),
        ];
        let track = track_from(&document, &state, &events);
        assert_eq!(
            texts(&track, "work"),
            ["◆ state.input.n>9 → else", "+1 routine"]
        );
        let track = track_from(&document, &state, &[]);
        assert_eq!(texts(&track, "work"), [""; 0]);
    }

    /// Both engines' runs of the same document, from their events and
    /// from their state alone.
    #[test]
    fn both_engines_hang_the_same_decisions() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/fixtures/lanes");
        let config = dir.join("config.json");
        let program = crate::plan::compile(
            &dir.join("change.yml"),
            Some(&config),
            &indexmap::IndexMap::new(),
        )
        .unwrap();
        let plan = crate::plan::PlanTree::from_program(&program);
        for engine in ["cof", "electricity"] {
            let moment = dir.join(engine).join("verify");
            let read = |name: &str| std::fs::read_to_string(moment.join(name)).unwrap();
            let state: Value = serde_json::from_str(&read("state.live.json")).unwrap();
            let events: Vec<Value> = read("events.jsonl")
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            let mut model = crate::model::RunModel::new();
            for event in events.iter().filter_map(crate::observe::parse_event) {
                model.observe_event(&event);
            }
            let track = crate::track::tests::track_of_plan(&plan, &state, &mut model);
            let hung: Vec<Vec<String>> = ["intake", "plan", "setup", "build", "check", "fix"]
                .iter()
                .map(|name| texts(&track, name))
                .collect();
            let want: [&[&str]; 6] = [
                &["+1 routine"],
                &["◆ reuse_checkout → else"],
                &[],
                &[
                    "◆ clean_first → else",
                    "◆ regenerate_client → else ×2",
                    "+1 routine",
                ],
                &["✗ coverage failed"],
                &["+1 routine"],
            ];
            assert_eq!(hung, want, "{engine}");
        }
    }
}
