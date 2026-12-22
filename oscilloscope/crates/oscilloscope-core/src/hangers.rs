//! What hangs from a finished phase on the Flow's track
//! (`design/tui-design.md` §2.3, issue #941): its failed steps, its
//! warnings, the `if`s that took `else`, and a count of the others.
//!
//! A named `if`'s branch comes from its `decision` lines on
//! `--events`, else from its node in the state. An unnamed `if` has
//! no node, so only its `decision` lines tell. So do the lines of an
//! `if` whose node has left the state with its `use`.
//! [`crate::sightings`] keeps them all as they arrive.

use crate::diff::parse_instant;
use crate::level::is_under;
use crate::model::{RunStatus, StatusKind};
use crate::plan::{Flow, PlanEntryKind, normalize_pass_segments};
use crate::render::{Row, RowKind};
use crate::sightings::{Said, SaidAt, Sighting};
use crate::track::{TrackCtx, children, later_steps, pass_index};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// When something was seen; `None` when neither the state nor an event
/// says.
pub type SeenAt = Option<String>;

/// One of the things hanging from a phase, with a time for each time
/// the same step said the same thing, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hanger {
    Failed {
        name: String,
        /// The failure stopped at a step that carried on.
        handled: bool,
        times: Vec<SeenAt>,
    },
    Warning {
        message: String,
        times: Vec<SeenAt>,
    },
    Else {
        name: String,
        times: Vec<SeenAt>,
    },
    /// Every `if` that took `then`, counted together.
    Routine {
        times: Vec<SeenAt>,
    },
}

impl Hanger {
    pub fn glyph(&self) -> Option<char> {
        match self {
            Hanger::Failed { .. } => Some('✗'),
            Hanger::Warning { .. } => Some('▲'),
            Hanger::Else { .. } => Some('◆'),
            Hanger::Routine { .. } => None,
        }
    }

    /// The text after the glyph.
    pub fn words(&self) -> String {
        let times = self.times().len();
        let text = match self {
            Hanger::Failed { name, .. } => format!("{name} failed"),
            Hanger::Warning { message, .. } => message.clone(),
            Hanger::Else { name, .. } => format!("{name} → else"),
            Hanger::Routine { .. } => return format!("+{times} routine"),
        };
        if times > 1 {
            format!("{text} ×{times}")
        } else {
            text
        }
    }

    pub fn times(&self) -> &[SeenAt] {
        match self {
            Hanger::Failed { times, .. }
            | Hanger::Warning { times, .. }
            | Hanger::Else { times, .. }
            | Hanger::Routine { times } => times,
        }
    }

    fn times_mut(&mut self) -> &mut Vec<SeenAt> {
        match self {
            Hanger::Failed { times, .. }
            | Hanger::Warning { times, .. }
            | Hanger::Else { times, .. }
            | Hanger::Routine { times } => times,
        }
    }
}

type Instant = chrono::DateTime<chrono::FixedOffset>;

/// Which phase each step of the level belongs to: itself, or for a
/// `report` or an `if` that is no phase, the one before it.
struct Owners<'a> {
    host: &'a str,
    by_step: HashMap<&'a str, usize>,
    /// When each phase that has started last did.
    starts: Vec<(Instant, usize)>,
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

    /// The phase of what was said. An event without a name has the path
    /// of its container, the level itself here: it belongs to the phase
    /// that had started last by then. The step that started last in the
    /// whole run tells only when it is in this level, and not in a
    /// branch running beside it.
    fn of_heard(&self, heard: &Heard<'_>) -> Option<usize> {
        if !is_under(self.host, heard.path) {
            return None;
        }
        let after = heard.sighting.after.as_deref();
        self.of_step(heard.path)
            .or_else(|| after.and_then(|step| self.of_step(step)))
            .or_else(|| self.last_started_by(heard.sighting.at?))
            .or(Some(0))
    }

    fn last_started_by(&self, at: Instant) -> Option<usize> {
        let started = self.starts.iter().filter(|(start, _)| *start <= at);
        started.max().map(|&(_, phase)| phase)
    }
}

/// When a step last started: by its `start` line, whose clock is that of
/// the other events, else by its node.
fn started_at(row: &Row, ctx: &TrackCtx<'_>) -> Option<Instant> {
    let node = || ctx.flat.get(&row.path)?.created_at.as_deref();
    let ts = ctx.model.event_started_at(&row.path).or_else(node)?;
    parse_instant(ts)
}

/// Each phase's hangers, by what it says and the step that says it.
#[derive(Default)]
struct Hung {
    hangers: Vec<Hanger>,
    seen: BTreeMap<(String, bool, String), usize>,
}

impl Hung {
    fn add(&mut self, step: &str, mut hanger: Hanger) {
        let handled = matches!(hanger, Hanger::Failed { handled: true, .. });
        let key = (normalize_pass_segments(step), handled, hanger.words());
        if let Some(&at) = self.seen.get(&key) {
            let times = std::mem::take(hanger.times_mut());
            self.hangers[at].times_mut().extend(times);
        } else {
            self.seen.insert(key, self.hangers.len());
            self.hangers.push(hanger);
        }
    }
}

/// What [`phase_hangers`] last worked out, and what from. A plan can
/// arrive after the state, and the process can exit without a change
/// to either.
#[derive(Debug, Clone)]
pub(crate) struct KeptHangers {
    changes: u64,
    run: RunStatus,
    plan_paths: usize,
    host: String,
    phases: Vec<String>,
    each: Vec<Rc<[Hanger]>>,
}

impl KeptHangers {
    fn holds_for(&self, host: &str, phases: &[&Row], ctx: &TrackCtx<'_>) -> bool {
        self.changes == ctx.model.changes()
            && self.run == ctx.header.status
            && self.plan_paths == ctx.plan.all_paths().len()
            && self.host == host
            && self.phases.iter().eq(phases.iter().map(|p| &p.path))
    }
}

/// The hangers of each of `phases`, the steps of the level `host` that
/// are phases, among all its `steps`, with what a running one has had
/// so far. Worked out once for each new event or state, however often
/// it is drawn.
pub(crate) fn phase_hangers(
    host: &str,
    steps: &[&Row],
    phases: &[&Row],
    ctx: &TrackCtx<'_>,
) -> Vec<Rc<[Hanger]>> {
    if phases.is_empty() {
        return Vec::new();
    }
    if let Some(kept) = ctx.model.hangers.borrow().as_ref() {
        if kept.holds_for(host, phases, ctx) {
            return kept.each.clone();
        }
    }
    let each: Vec<Rc<[Hanger]>> = find_hangers(host, steps, phases, ctx)
        .into_iter()
        .map(Rc::from)
        .collect();
    *ctx.model.hangers.borrow_mut() = Some(KeptHangers {
        changes: ctx.model.changes(),
        run: ctx.header.status,
        plan_paths: ctx.plan.all_paths().len(),
        host: host.to_string(),
        phases: phases.iter().map(|p| p.path.clone()).collect(),
        each: each.clone(),
    });
    each
}

fn find_hangers(
    host: &str,
    steps: &[&Row],
    phases: &[&Row],
    ctx: &TrackCtx<'_>,
) -> Vec<Vec<Hanger>> {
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
        starts: phases
            .iter()
            .enumerate()
            .filter_map(|(at, phase)| Some((started_at(phase, ctx)?, at)))
            .collect(),
        whole: phases[0].path == host,
    };
    let mut hung: Vec<Hung> = phases.iter().map(|_| Hung::default()).collect();
    for (row, handled) in failed_steps(ctx) {
        if let Some(at) = owners.of_step(&row.path) {
            let name = failed_step_name(row, ctx);
            hung[at].add(
                &row.path,
                Hanger::Failed {
                    name,
                    handled,
                    times: vec![failed_at(row, ctx)],
                },
            );
        }
    }
    for heard in in_order(ctx.model.sightings().warnings(), host) {
        let Said::Warning(message) = heard.said else {
            continue;
        };
        let at = owners.of_heard(&heard);
        if let Some(at) = at {
            let message = message.clone();
            let times = vec![heard.sighting.ts.clone()];
            hung[at].add(heard.path, Hanger::Warning { message, times });
        }
    }
    let mut routine: Vec<Vec<SeenAt>> = vec![Vec::new(); phases.len()];
    let mut names = IfNames::default();
    for heard in in_order(ctx.model.sightings().decisions(), host) {
        let (name, named) = names.of(&heard, ctx);
        // A level that is itself a named `if` was decided outside it.
        if named && heard.path == host && !owners.whole {
            continue;
        }
        let at = owners.of_heard(&heard);
        let Some(at) = at else {
            continue;
        };
        let times = vec![heard.sighting.ts.clone()];
        if *heard.said == Said::Else {
            hung[at].add(heard.path, Hanger::Else { name, times });
        } else {
            routine[at].extend(times);
        }
    }
    hung.into_iter()
        .zip(routine)
        .map(|(mut phase, times)| {
            for hanger in &mut phase.hangers {
                if let Hanger::Failed { times, .. } = hanger {
                    times.sort_by_cached_key(|ts| {
                        let at = ts.as_deref().and_then(parse_instant);
                        (at.is_none(), at)
                    });
                }
            }
            if !times.is_empty() {
                phase.hangers.push(Hanger::Routine { times });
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
        if !handled {
            let (failed_with_it, carried_on) = failure_reach(&row.path, ctx);
            explained.extend(failed_with_it);
            handled = carried_on;
        }
        out.push((row, handled));
    }
    out.reverse();
    out
}

/// The containers that failed with the step at `path`, from the inside
/// out, and whether one of them, or one around them, carried on.
fn failure_reach<'a>(path: &str, ctx: &TrackCtx<'a>) -> (Vec<&'a str>, bool) {
    let mut failed: Vec<&'a str> = Vec::new();
    let mut path = path;
    while let Some((container, _)) = path.rsplit_once('.') {
        path = container;
        let Some(&at) = ctx.positions.get(container) else {
            continue;
        };
        let container = &ctx.unfolded_rows[at];
        if container.kind == RowKind::Pass {
            continue;
        }
        match container.status.kind {
            StatusKind::Failed => failed.push(&container.path),
            StatusKind::FailedHandled => {
                failed.push(&container.path);
                return (failed, true);
            }
            // The run's own row is done only once it all is.
            StatusKind::Done => return (failed, true),
            _ => {}
        }
    }
    (failed, false)
}

/// `row`'s status, a failure one of its containers carried on from being
/// a handled one.
pub(crate) fn status_with_containers(row: &Row, ctx: &TrackCtx<'_>) -> StatusKind {
    if row.status.kind == StatusKind::Failed && failure_reach(&row.path, ctx).1 {
        StatusKind::FailedHandled
    } else {
        row.status.kind
    }
}

fn failed_at(row: &Row, ctx: &TrackCtx<'_>) -> SeenAt {
    let node = ctx.flat.get(&row.path);
    node.and_then(|n| n.completed_at.clone())
        .or_else(|| {
            let kept = ctx.model.last_step_interval(&row.path)?;
            Some(kept.end_ts.clone())
        })
        .or_else(|| node?.created_at.clone())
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

struct Heard<'a> {
    said: &'a Said,
    path: &'a str,
    place: usize,
    sighting: &'a Sighting,
}

/// What was said in the level `host`, in the order it was.
fn in_order<'a>(all: &'a SaidAt, host: &str) -> Vec<Heard<'a>> {
    let mut out: Vec<Heard> = all
        .iter()
        .flat_map(|((_, said), times)| {
            times.iter().map(move |((path, place), sighting)| Heard {
                said,
                path,
                place: *place,
                sighting,
            })
        })
        .filter(|heard| is_under(host, heard.path))
        .collect();
    out.sort_by_key(|h| (h.sighting.at.is_none(), h.sighting.at, h.sighting.read));
    out
}

/// The names of `if`s, and whether each is its own. A loop can have
/// decided one thousands of times: its name is looked up once.
#[derive(Default)]
struct IfNames {
    unnamed: HashMap<(String, usize, usize), String>,
}

impl IfNames {
    fn of(&mut self, heard: &Heard<'_>, ctx: &TrackCtx<'_>) -> (String, bool) {
        if heard.sighting.from_state {
            return (step_label(heard.path, ctx), true);
        }
        if let Some(name) = named_if(heard.path, heard.place, ctx) {
            return (name, true);
        }
        let decided = ctx.model.sightings().decided_at(heard.path);
        let key = (normalize_pass_segments(heard.path), heard.place, decided);
        let name = self
            .unnamed
            .entry(key)
            .or_insert_with(|| unnamed_if(heard.path, heard.place, decided, ctx));
        (name.clone(), false)
    }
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
            match &*track.phases[0].hangers {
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

    /// What has no name in one of two branches running beside each other
    /// hangs from that branch's phase, whichever branch started a step
    /// last: the one by then, and not one that started after.
    #[test]
    fn what_has_no_name_hangs_from_its_own_branchs_phase() {
        let branch = |name: &str| {
            let step = |n: u8| tool(&format!("{name}{n}"), "");
            format!(
                "      - type: dynamic\n        name: {name}\n        effects:\n          - {}\n          - {}\n          - {}\n          - {}\n",
                step(1),
                step(2),
                if_of("", "false"),
                step(3)
            )
        };
        let document = format!(
            "name: main\neffects:\n  - type: dynamic\n    name: both\n    flow: tree\n    effects:\n{}{}",
            branch("a"),
            branch("b")
        );
        let steps = |name: &str| {
            let step = |n: u8| (format!("{name}{n}"), done(json!({})));
            holding(running(), Value::Object((1..=3).map(step).collect()))
        };
        let both = holding(running(), json!({"a": steps("a"), "b": steps("b")}));
        let state = json!({"prime": {"meta": {"created_at": AT}, "both": both}});
        let mut model = crate::model::RunModel::new();
        for event in [
            at(1, start("prime.both.a.a1")),
            at(2, start("prime.both.b.b1")),
            at(3, start("prime.both.a.a2")),
            at(4, start("prime.both.b.b2")),
            at(5, report("prime.both.a", "warning", "slow")),
            at(6, decision("prime.both.a", "else")),
            at(7, start("prime.both.a.a3")),
            at(8, decision("prime.both.b", "else")),
            at(9, start("prime.both.b.b3")),
        ] {
            model.observe_event(&crate::observe::parse_event(&event).unwrap());
        }
        let plan = crate::track::tests::plan_of(&document);
        for (branch, want) in [
            ("a", &["▲ slow", "◆ false → else"][..]),
            ("b", &["◆ false → else"]),
        ] {
            let host = format!("prime.both.{branch}");
            let track = crate::track::tests::track_at(&host, &plan, &state, &mut model);
            let of = |n: u8| texts(&track, &format!("{branch}{n}"));
            assert_eq!([of(1), of(3)], [[""; 0], [""; 0]], "{branch}");
            assert_eq!(of(2), want, "{branch}");
        }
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

    /// `event` with its time `s` seconds in.
    fn at(s: u32, mut event: Value) -> Value {
        event["ts"] = json!(format!("2026-01-01T00:00:{s:02}Z"));
        event
    }

    /// Every phase has when each thing happened in it, the running one
    /// too; the track leaves the running one's out.
    #[test]
    fn each_hanger_keeps_its_times_and_a_running_phase_has_its_own() {
        let steps = format!(
            "- type: loop\n  name: each\n  each: {{in: input.items, as: n}}\n  body:\n    - {}\n    - {}\n    - {}",
            if_of("gate", "false"),
            if_of("tidy", "true"),
            tool("lint", "on_error: continue, "),
        );
        let ts = |s: u32| format!("2026-01-01T00:00:{s:02}Z");
        let pass = |end: u32| {
            json!({
                "gate": done(json!({"branch": "else"})),
                "tidy": done(json!({"branch": "then"})),
                "lint": done(json!({"error": "exit 1", "completed_at": ts(end)})),
            })
        };
        // The second pass, run beside the first, failed before it.
        let each = json!({"iter_0": pass(9), "iter_1": pass(7)});
        let work = holding(running(), json!({"each": holding(running(), each)}));
        let state = json!({"prime": {"meta": {"created_at": AT}, "work": work}});
        let path = |n: usize, name: &str| format!("prime.work.each.iter_{n}.{name}");
        let mut model = crate::model::RunModel::new();
        for event in [
            at(1, decision(&path(0, "gate"), "else")),
            at(2, decision(&path(0, "tidy"), "then")),
            at(3, report("prime.work", "warning", "slow")),
            at(4, decision(&path(1, "gate"), "else")),
            at(5, decision(&path(1, "tidy"), "then")),
        ] {
            model.observe_event(&crate::observe::parse_event(&event).unwrap());
        }
        let track = track_with(&work_of(&steps), &state, &mut model);
        assert_eq!(texts(&track, "work"), [""; 0]);
        let kept = model.hangers.borrow();
        let work = &kept.as_ref().unwrap().each[0];
        let got: Vec<(String, Vec<SeenAt>)> = work
            .iter()
            .map(|h| (h.words(), h.times().to_vec()))
            .collect();
        let want = |words: &str, times: &[u32]| {
            let times: Vec<SeenAt> = times.iter().map(|&s| Some(ts(s))).collect();
            (words.to_string(), times)
        };
        assert_eq!(
            got,
            [
                want("lint failed ×2", &[7, 9]),
                want("slow", &[3]),
                want("gate → else ×2", &[1, 4]),
                want("+2 routine", &[2, 5]),
            ]
        );
    }

    fn run_start(run_id: &str) -> Value {
        json!({"v": 1, "ts": AT, "ev": "run_start", "run_id": run_id})
    }

    /// A resumed run's engine decides again what it runs again, after a
    /// `run_start` of its own: each takes the place of the one before,
    /// in its order at that path, and what it doesn't say again stays.
    #[test]
    fn a_resumed_run_deciding_again_counts_nothing_twice() {
        let steps = [
            format!("- {}", if_of("gate", "false")),
            "- type: dynamic\n  name: part\n  effects:".to_string(),
            format!("    - {}", if_of("", "state.input.n > 4")),
            format!("    - {}", if_of("", "state.input.n > 9")),
        ];
        let document = work_of(&steps.join("\n"));
        let work = holding(
            done(json!({})),
            json!({"gate": done(json!({"branch": "else"})), "part": done(json!({}))}),
        );
        let state = state_of(work, running());
        let first = [
            run_start("a"),
            decision("prime.work.gate", "else"),
            report("prime.work", "warning", "slow"),
            report("prime.work", "warning", "slow"),
            decision("prime.work.part", "else"),
            decision("prime.work.part", "then"),
        ];
        let want = [
            "▲ slow ×2",
            "◆ gate → else",
            "◆ state.input.n>4 → else",
            "+1 routine",
        ];
        let track = track_from(&document, &state, &first);
        assert_eq!(texts(&track, "work"), want);
        let mut twice = first.to_vec();
        twice.push(run_start("b"));
        twice.extend_from_slice(&first[1..]);
        let track = track_from(&document, &state, &twice);
        assert_eq!(texts(&track, "work"), want);
        // Only the first warning and the first of `part` said again,
        // and that one took the other branch this time.
        let mut again = first.to_vec();
        again.extend([
            run_start("b"),
            report("prime.work", "warning", "slow"),
            decision("prime.work.part", "then"),
        ]);
        let track = track_from(&document, &state, &again);
        assert_eq!(
            texts(&track, "work"),
            ["▲ slow ×2", "◆ gate → else", "+2 routine"]
        );
    }

    /// The saved state of a resumed run already has the branch and the
    /// warning its engine then sends again.
    #[test]
    fn what_the_state_said_first_counts_once_with_its_event() {
        let document = work_of(&format!(
            "- {}\n- {{type: report, name: note, level: warning, message: low disk}}",
            if_of("gate", "false")
        ));
        let plan = crate::track::tests::plan_of(&document);
        let mut note = done(json!({}));
        note["value"] = json!({"message": "low disk", "level": "warning", "data": null});
        let work = holding(
            done(json!({})),
            json!({"gate": done(json!({"branch": "else"})), "note": note}),
        );
        let state = state_of(work, running());
        let mut model = crate::model::RunModel::new();
        let want = ["▲ low disk", "◆ gate → else"];
        let track = crate::track::tests::track_of_plan(&plan, &state, &mut model);
        assert_eq!(texts(&track, "work"), want);
        for event in [
            decision("prime.work.gate", "else"),
            report("prime.work.note", "warning", "low disk"),
        ] {
            model.observe_event(&crate::observe::parse_event(&event).unwrap());
            let track = crate::track::tests::track_of_plan(&plan, &state, &mut model);
            assert_eq!(texts(&track, "work"), want);
        }
    }

    /// A redraw reads what the last event or state left: the same
    /// list, not another one made from the same things.
    #[test]
    fn the_hangers_are_worked_out_again_only_for_a_new_event_or_state() {
        let document = work_of(&format!("- {}", if_of("gate", "false")));
        let plan = crate::track::tests::plan_of(&document);
        let gate = |branch: &str| {
            let gate = json!({"gate": done(json!({"branch": branch}))});
            state_of(holding(done(json!({})), gate), running())
        };
        let mut model = crate::model::RunModel::new();
        let mut hangers = |state: &Value, event: Option<Value>| {
            if let Some(event) = event {
                model.observe_event(&crate::observe::parse_event(&event).unwrap());
            }
            let track = crate::track::tests::track_of_plan(&plan, state, &mut model);
            track.phases[0].hangers.clone()
        };
        let first = hangers(&gate("else"), None);
        assert!(Rc::ptr_eq(&first, &hangers(&gate("else"), None)));
        let new_state = hangers(&gate("then"), None);
        assert_eq!(new_state[0].words(), "+1 routine");
        let new_event = hangers(&gate("then"), Some(report("prime.work", "warning", "slow")));
        assert_eq!(new_event.len(), 2);
        assert!(Rc::ptr_eq(&new_event, &hangers(&gate("then"), None)));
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
