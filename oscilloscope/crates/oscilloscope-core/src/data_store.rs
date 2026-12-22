//! The Store screen (`design/tui-design.md` §2.4): what each step of
//! the run has stored, as a tree by phase and step, and the selected
//! entry with its value whole.

use crate::format::{format_bytes, format_tokens};
use crate::model::{NodeMeta, StatusKind};
use crate::plan::normalize_pass_segments;
use crate::rail::Ctx;
use crate::render::{Row, RowKind};
use crate::track::{Doing, TrackCtx, is_live, pass_index};
use serde_json::Value;
use std::collections::BTreeMap;

/// The groups opened (`true`) or folded by hand, by path.
pub type GroupsByHand = BTreeMap<String, bool>;

/// The tool providers whose steps are the run's calls out.
const CALLS_OUT_PROVIDERS: [&str; 4] = ["http", "mcp", "postgres", "surrealdb"];

/// For how long after its write a value's time is an age.
pub const FRESH_S: f64 = 10.0;

/// The longest one-line value kept: more than any terminal's column.
const LINE_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A stored value: it finished, so it needs none.
    Stored,
    Running,
    Failed {
        handled: bool,
    },
    Decision,
    Folded,
    Opened,
}

/// How a part of a row's `VALUE` is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Value,
    Quiet,
    Running,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoreRow {
    /// `None` for the row that counts a loop's calls at work, which
    /// can't be selected.
    pub path: Option<String>,
    pub depth: usize,
    pub name: String,
    pub mark: Mark,
    pub written: Option<String>,
    pub size: Option<u64>,
    pub value: Vec<(Tone, String)>,
    /// Whether the group is open; `None` for a value.
    pub open: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Nothing,
    Text(String),
    Json(Value),
}

/// The selected entry, beside or below the list.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedEntry {
    pub path: String,
    /// Its path by name: passes by their label or item.
    pub names: Vec<String>,
    pub by: Option<String>,
    pub written: Option<String>,
    pub took_s: Option<f64>,
    pub failed: bool,
    pub holds: String,
    pub reference: Option<String>,
    /// Whether `reference` is an expression because no template can
    /// name the value.
    pub only_in_expressions: bool,
    /// The running phase a later step has to wait for.
    pub usable_after: Option<String>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataStoreScreen {
    pub rows: Vec<StoreRow>,
    /// The cursor's row: the selected entry's, or the folded group's
    /// that holds it.
    pub cursor: Option<usize>,
    pub values: usize,
    pub size: u64,
    pub calls_out: usize,
    /// Whether the plan has a step that could call out.
    pub plan_calls_out: bool,
    pub following: bool,
    pub selected: Option<SelectedEntry>,
    /// The selected value's step, for `enter`.
    pub step: Option<crate::screens::FocusedStep>,
    pub last_finished: Option<crate::screens::SignalLastFinished>,
    pub head: crate::screens::TapeHead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Value,
    Decision,
    Failed {
        handled: bool,
        /// A container that failed itself and holds entries: it folds
        /// like any group.
        holds: bool,
    },
    Running,
    Group,
}

#[derive(Debug, Clone)]
struct Entry {
    path: String,
    name: String,
    kind: EntryKind,
    running: bool,
    written: Option<String>,
    /// A value's own size; a group's is its entries'.
    size: u64,
    line: String,
    /// `3 of 10 written`, for a running loop named on its own row.
    progress: Option<String>,
    /// `+ 4 running · 3 waiting`.
    at_work: Option<String>,
    children: Vec<Entry>,
}

/// What a group's row sums up.
#[derive(Debug, Default, Clone)]
struct Sum {
    values: usize,
    failed: usize,
    size: u64,
    written: Option<String>,
}

fn later(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => {
            let newer = crate::observe::duration_seconds(&a, &b).is_none_or(|s| s >= 0.0);
            Some(if newer { b } else { a })
        }
        (a, b) => a.or(b),
    }
}

impl Entry {
    fn own_sum(&self) -> Sum {
        let stored = matches!(self.kind, EntryKind::Value | EntryKind::Decision)
            && !(self.kind == EntryKind::Decision && self.written.is_none());
        Sum {
            values: usize::from(stored),
            failed: usize::from(matches!(self.kind, EntryKind::Failed { .. })),
            size: self.size,
            written: self.written.clone(),
        }
    }

    fn sum(&self) -> Sum {
        let mut sum = self.own_sum();
        for child in &self.children {
            let child = child.sum();
            sum.values += child.values;
            sum.failed += child.failed;
            sum.size += child.size;
            sum.written = later(sum.written, child.written);
        }
        sum
    }

    /// A decision inside a phase keeps its branch in sight; one that
    /// is a phase itself folds like any other.
    fn folds(&self, depth: usize) -> bool {
        matches!(
            self.kind,
            EntryKind::Group | EntryKind::Failed { holds: true, .. }
        ) || (self.kind == EntryKind::Decision && depth == 0 && !self.children.is_empty())
    }

    fn is_open(&self, depth: usize, by_hand: &GroupsByHand) -> bool {
        !self.folds(depth) || by_hand.get(&self.path).copied().unwrap_or(self.running)
    }

    /// The value written last. A decision ends with its branch, whose
    /// own last value is the news; a failed container's own error is.
    fn newest(&self) -> Option<&Entry> {
        let stored = match self.kind {
            EntryKind::Group => false,
            EntryKind::Failed { holds: true, .. } => true,
            _ => self.children.is_empty(),
        };
        let own = (stored && self.written.is_some()).then_some(self);
        self.children
            .iter()
            .filter_map(Entry::newest)
            .chain(own)
            .reduce(newer)
    }
}

/// How long after `a` `b` was written.
fn written_gap_s(a: &Entry, b: &Entry) -> Option<f64> {
    crate::observe::duration_seconds(a.written.as_deref()?, b.written.as_deref()?)
}

fn newer<'e>(a: &'e Entry, b: &'e Entry) -> &'e Entry {
    match written_gap_s(a, b) {
        Some(gap) if gap < 0.0 => a,
        _ => b,
    }
}

/// Counts what `serde_json` writes, spaced the way both engines write
/// a state file: `{"a": 1, "b": 2}`.
struct Spaced;

impl serde_json::ser::Formatter for Spaced {
    fn begin_array_value<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        writer.write_all(if first { b"" } else { b", " })
    }

    fn begin_object_key<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        writer.write_all(if first { b"" } else { b", " })
    }

    fn begin_object_value<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
    ) -> std::io::Result<()> {
        writer.write_all(b": ")
    }
}

struct ByteCount(u64);

impl std::io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A value's size: a text as it is, anything else as JSON.
pub fn value_size(value: &Value) -> u64 {
    if let Value::String(text) = value {
        return text.len() as u64;
    }
    let mut count = ByteCount(0);
    let mut writer = serde_json::Serializer::with_formatter(&mut count, Spaced);
    // Counting never fails, and a parsed value always serializes.
    let _ = serde::Serialize::serialize(value, &mut writer);
    count.0
}

fn spaced_json(value: &Value) -> String {
    let mut out = Vec::new();
    let mut writer = serde_json::Serializer::with_formatter(&mut out, Spaced);
    let _ = serde::Serialize::serialize(value, &mut writer);
    String::from_utf8(out).unwrap_or_default()
}

/// `text` without the escapes a command colours its output with.
fn plain(text: &str) -> std::borrow::Cow<'_, str> {
    match text.contains('\u{1b}') {
        true => crate::engine::strip_ansi_escapes(text).into(),
        false => text.into(),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn value_line(value: &Value, is_output: bool) -> String {
    let line = match value {
        Value::String(text) if text.contains('\u{1b}') => {
            return value_line(&Value::String(plain(text).into()), is_output);
        }
        Value::String(text) if is_output && !crate::summary::is_json_shaped(value) => {
            crate::track::last_line(text).unwrap_or_default()
        }
        _ => crate::summary::json_value_summary(value, LINE_CHARS),
    };
    one_line(&line)
}

/// A step's error with its command by name, not by its place on disk.
fn error_text(error: &str) -> String {
    let error = &*plain(error);
    let command = error
        .find(" failed (exit ")
        .map(|end| &error[..end])
        .filter(|c| !c.contains(char::is_whitespace));
    match command.and_then(|c| c.rfind('/')) {
        Some(slash) => error[slash + 1..].to_string(),
        None => error.to_string(),
    }
}

/// The error on one line: what the command said, when it said something.
fn error_line(error: &str) -> String {
    let error = &*plain(error);
    let said = error
        .split_once(" failed (exit ")
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(_, rest)| rest.trim_start_matches(':').trim())
        .filter(|rest| !rest.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| error_text(error));
    let line = said.lines().map(str::trim).find(|l| !l.is_empty());
    one_line(line.unwrap_or_default())
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// A row with the rows under it.
struct Step<'a> {
    row: &'a Row,
    steps: Vec<Step<'a>>,
}

fn steps_from<'a>(
    rows: &'a [Row],
    at: &mut usize,
    depth: usize,
    ctx: &TrackCtx<'_>,
) -> Vec<Step<'a>> {
    let mut out: Vec<Step<'a>> = Vec::new();
    while let Some(row) = rows.get(*at).filter(|r| r.depth >= depth) {
        *at += 1;
        let steps = steps_from(rows, at, row.depth + 1, ctx);
        out.push(Step { row, steps });
    }
    // Rows come in the order they started, which parallel branches
    // needn't share with the plan.
    if out.iter().all(|s| s.row.kind != RowKind::Pass) {
        out.sort_by_cached_key(|s| ctx.plan.position(&s.row.path).unwrap_or(usize::MAX));
    }
    out
}

fn is_container(row: &Row) -> bool {
    matches!(
        row.kind,
        RowKind::Use
            | RowKind::Loop
            | RowKind::Dynamic
            | RowKind::TryFinally
            | RowKind::Pass
            | RowKind::Root
            | RowKind::QuickSteps
    )
}

struct Builder<'a> {
    ctx: TrackCtx<'a>,
    /// The named reports by the path they are in: they are stored
    /// like any value, and have no row on the other screens.
    reports: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> Builder<'a> {
    fn node(&self, path: &str) -> Option<&'a NodeMeta<'a>> {
        self.ctx.flat.get(path)
    }

    fn is_failed(row: &Row) -> bool {
        matches!(
            row.status.kind,
            StatusKind::Failed | StatusKind::FailedHandled
        )
    }

    /// The entries of the steps in `path`; those under a step the
    /// state has no node for (an unnamed `if`) take its place.
    fn entries(&self, path: &str, steps: &[Step<'a>]) -> Vec<Entry> {
        let mut out: Vec<Entry> = steps.iter().flat_map(|step| self.entry(step)).collect();
        for &report in self.reports.get(path).into_iter().flatten() {
            let place = self.ctx.plan.position(&normalize_pass_segments(report));
            let at = out
                .iter()
                .position(|e| self.ctx.plan.position(&normalize_pass_segments(&e.path)) > place);
            out.insert(at.unwrap_or(out.len()), self.report(report));
        }
        out
    }

    fn report(&self, path: &str) -> Entry {
        let node = self.node(path);
        let value = node.map_or(&Value::Null, |n| n.value);
        Entry {
            path: path.to_string(),
            name: path.rsplit('.').next().unwrap_or(path).to_string(),
            kind: EntryKind::Value,
            running: false,
            written: node.and_then(|n| n.completed_at.clone()),
            size: value_size(value),
            line: value_line(value, false),
            progress: None,
            at_work: None,
            children: Vec::new(),
        }
    }

    fn entry(&self, step: &Step<'a>) -> Vec<Entry> {
        let row = step.row;
        let node = self.node(&row.path);
        if row.kind == RowKind::Pass {
            return self.pass(step).into_iter().collect();
        }
        let Some(node) = node else {
            return self.entries(&row.path, &step.steps);
        };
        if row.kind == RowKind::If {
            return vec![self.decision(step, node)];
        }
        if is_container(row) || !step.steps.is_empty() {
            return self.container(step, node).into_iter().collect();
        }
        self.leaf(row, node).into_iter().collect()
    }

    fn leaf(&self, row: &Row, node: &NodeMeta<'_>) -> Option<Entry> {
        let running = is_live(row.status.kind);
        let value = Some(node.value).filter(|v| !v.is_null());
        let is_output = row.kind == RowKind::Tool
            && !crate::screens::is_agent_row(row, self.ctx.flat, self.ctx.plan);
        let (kind, size, line) = if Self::is_failed(row) {
            let handled = row.status.kind == StatusKind::FailedHandled;
            let error = node.error.as_deref().unwrap_or("failed");
            let holds = false;
            (EntryKind::Failed { handled, holds }, 0, error_line(error))
        } else if running {
            let doing = crate::track::call(row, String::new(), &self.ctx).doing;
            let mut line = "nothing stored yet".to_string();
            if let Doing::Call(what, parts) = doing {
                for part in std::iter::once(what.to_string()).chain(parts) {
                    line.push_str(" · ");
                    line.push_str(&one_line(&part));
                }
            }
            (EntryKind::Running, 0, line)
        } else {
            let value = value?;
            let size = value_size(value);
            (EntryKind::Value, size, value_line(value, is_output))
        };
        Some(Entry {
            path: row.path.clone(),
            name: row.label.clone(),
            kind,
            running,
            written: node.completed_at.clone().filter(|_| !running),
            size,
            line,
            progress: None,
            at_work: None,
            children: Vec::new(),
        })
    }

    fn decision(&self, step: &Step<'a>, node: &NodeMeta<'_>) -> Entry {
        let row = step.row;
        let running = is_live(row.status.kind);
        let children = self.entries(&row.path, &step.steps);
        let failed = Self::is_failed(row) && children.iter().all(|c| c.sum().failed == 0);
        let value = Some(node.value).filter(|v| !v.is_null());
        let error = node.error.as_deref().filter(|_| failed);
        Entry {
            path: row.path.clone(),
            name: row.label.clone(),
            kind: match failed {
                true => EntryKind::Failed {
                    handled: row.status.kind == StatusKind::FailedHandled,
                    holds: false,
                },
                false => EntryKind::Decision,
            },
            running,
            written: node.completed_at.clone().filter(|_| !running),
            size: value.map_or(0, value_size),
            line: match (error, node.branch.as_deref()) {
                (Some(error), _) => error_line(error),
                (None, Some(branch)) => format!("→ {branch}"),
                (None, None) => String::new(),
            },
            progress: None,
            at_work: None,
            children,
        }
    }

    /// Whether the plan has nothing after the steps already here.
    fn is_all(&self, step: &Step<'a>) -> bool {
        !is_live(step.row.status.kind)
            || step
                .steps
                .last()
                .is_none_or(|last| crate::track::later_steps(&last.row.path, &self.ctx).is_empty())
    }

    fn container(&self, step: &Step<'a>, node: &NodeMeta<'_>) -> Option<Entry> {
        let row = step.row;
        let running = is_live(row.status.kind);
        let mut group = Entry {
            path: row.path.clone(),
            name: row.label.clone(),
            kind: EntryKind::Group,
            running,
            written: None,
            size: 0,
            line: String::new(),
            progress: None,
            at_work: None,
            children: self.entries(&row.path, &step.steps),
        };
        if row.kind == RowKind::Loop {
            self.loop_entries(&mut group, step, node);
        } else if (row.kind == RowKind::Use && !running)
            || step.steps.iter().all(|s| self.node(&s.row.path).is_none())
        {
            // A `use` that declares `outputs:` keeps those alone: its
            // steps, where the state has them, are only a record.
            if let Value::Object(outputs) = node.value {
                group.children = outputs
                    .iter()
                    .map(|(name, value)| Entry {
                        path: format!("{}.value.{name}", row.path),
                        name: name.clone(),
                        kind: EntryKind::Value,
                        running: false,
                        written: node.completed_at.clone(),
                        size: value_size(value),
                        line: value_line(value, false),
                        progress: None,
                        at_work: None,
                        children: Vec::new(),
                    })
                    .collect();
            }
        }
        if Self::is_failed(row) && !Self::failed_inside(step, &group.children) {
            let error = node.error.as_deref().unwrap_or("failed");
            group.kind = EntryKind::Failed {
                handled: row.status.kind == StatusKind::FailedHandled,
                holds: !group.children.is_empty(),
            };
            group.line = error_line(error);
            group.written = node.completed_at.clone();
            return Some(group);
        }
        if group.children.is_empty() && group.at_work.is_none() {
            return None;
        }
        Some(self.sharing_a_row(group, step))
    }

    /// Whether an entry inside a failed container has the failure that
    /// ended it. A handled one ends nothing.
    fn failed_inside(step: &Step<'a>, children: &[Entry]) -> bool {
        // A pass has no node: its row's status is worked out from the
        // leaves under it, whatever handled their failures.
        fn ended_it(s: &Step<'_>) -> bool {
            match s.row.kind {
                RowKind::Pass => s.steps.iter().any(ended_it),
                _ => s.row.status.kind == StatusKind::Failed,
            }
        }
        step.steps.iter().any(ended_it) && children.iter().any(|c| c.sum().failed > 0)
    }

    /// A container that holds one thing shares its row with it, and a
    /// loop or a parallel section that is all of its container isn't
    /// named.
    fn sharing_a_row(&self, mut group: Entry, step: &Step<'a>) -> Entry {
        if step.row.kind == RowKind::Loop || group.children.len() != 1 || !self.is_all(step) {
            return group;
        }
        let only = &group.children[0];
        let is_section = step.steps.iter().any(|s| {
            s.row.path == only.path && matches!(s.row.kind, RowKind::Loop | RowKind::Dynamic)
        });
        if is_section && only.kind == EntryKind::Group {
            let only = group.children.remove(0);
            group.children = only.children;
            group.at_work = only.at_work;
            return group;
        }
        if only.kind == EntryKind::Decision && (!only.children.is_empty() || only.running) {
            return group;
        }
        let mut only = group.children.remove(0);
        only.running |= group.running;
        if step.row.kind != RowKind::Pass {
            only.name = format!("{} › {}", group.name, only.name);
        } else if !matches!(
            only.kind,
            EntryKind::Group | EntryKind::Failed { holds: true, .. }
        ) {
            only.name = group.name;
        } else {
            only.name = format!("{} › {}", group.name, only.name);
        }
        only
    }

    fn pass(&self, step: &Step<'a>) -> Option<Entry> {
        let row = step.row;
        let (loop_path, _) = row.path.rsplit_once('.')?;
        let index = pass_index(&row.path)?;
        let group = Entry {
            path: row.path.clone(),
            name: crate::rail::pass_display_name(loop_path, index, &self.ctx),
            kind: EntryKind::Group,
            running: is_live(row.status.kind),
            written: None,
            size: 0,
            line: String::new(),
            progress: None,
            at_work: None,
            children: self.entries(&row.path, &step.steps),
        };
        (!group.children.is_empty()).then(|| self.sharing_a_row(group, step))
    }

    /// A running loop's own rows: values newest first, and one row for
    /// the calls at work. A pass that holds something has its own row.
    fn loop_entries(&self, group: &mut Entry, step: &Step<'a>, node: &NodeMeta<'_>) {
        if !group.running {
            return;
        }
        group.children.retain(|c| {
            let sum = c.sum();
            sum.values + sum.failed > 0
        });
        // Each pass is one call, so what it stores is one value.
        let one_call = |pass: &Step<'a>| {
            self.is_all(pass) && matches!(&pass.steps[..], [only] if !is_container(only.row))
        };
        let single = group.children.iter().all(|c| c.children.is_empty());
        if single {
            group
                .children
                .sort_by(|a, b| written_gap_s(a, b).unwrap_or(0.0).total_cmp(&0.0));
        }
        let shown = |pass: &Row| {
            let under = format!("{}.", pass.path);
            group
                .children
                .iter()
                .any(|c| c.path == pass.path || c.path.starts_with(&under))
        };
        let passes = || step.steps.iter().filter(|s| s.row.kind == RowKind::Pass);
        let running = passes()
            .filter(|s| is_live(s.row.status.kind) && !shown(s.row))
            .count();
        let started = passes()
            .filter(|s| s.row.status.kind != StatusKind::Pending)
            .count() as u64;
        let total = node.progress_total;
        let waiting = total.map_or(0, |t| t.saturating_sub(started));
        let parts: Vec<String> = [(running as u64, "running"), (waiting, "waiting")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
        group.at_work = (!parts.is_empty()).then(|| format!("+ {}", parts.join(" · ")));
        if let (true, Some(total)) = (single && passes().all(one_call), total) {
            group.progress = Some(format!("{} of {total} written", group.children.len()));
        }
    }
}

fn input_entry(state: Option<&Value>) -> Option<Entry> {
    let input = state?.get("input")?.as_object().filter(|i| !i.is_empty())?;
    let children = input
        .iter()
        .map(|(name, value)| Entry {
            path: format!("input.{name}"),
            name: name.clone(),
            kind: EntryKind::Value,
            running: false,
            written: None,
            size: value_size(value),
            line: value_line(value, false),
            progress: None,
            at_work: None,
            children: Vec::new(),
        })
        .collect();
    Some(Entry {
        path: "input".to_string(),
        name: "input".to_string(),
        kind: EntryKind::Group,
        running: false,
        written: None,
        size: 0,
        line: String::new(),
        progress: None,
        at_work: None,
        children,
    })
}

fn row_of(entry: &Entry, depth: usize, by_hand: &GroupsByHand) -> StoreRow {
    let open = entry.is_open(depth, by_hand);
    let folds = entry.folds(depth);
    let sum = entry.sum();
    let mark = match entry.kind {
        EntryKind::Failed { handled, .. } => Mark::Failed { handled },
        _ if entry.running => Mark::Running,
        EntryKind::Decision => Mark::Decision,
        EntryKind::Group if open => Mark::Opened,
        EntryKind::Group => Mark::Folded,
        _ => Mark::Stored,
    };
    let mut value = Vec::new();
    let summed = entry.kind == EntryKind::Group || (folds && !open);
    if entry.kind != EntryKind::Group {
        let tone = match entry.kind {
            EntryKind::Failed { .. } => Tone::Failed,
            _ => Tone::Value,
        };
        let (says, does) = match (entry.kind, entry.line.split_once(" · ")) {
            (EntryKind::Running, Some((says, does))) => (says, Some(does)),
            _ => (entry.line.as_str(), None),
        };
        if let Some(does) = does {
            value.push((Tone::Running, says.to_string()));
            value.push((tone, format!(" · {does}")));
        } else {
            value.push((tone, says.to_string()));
        }
    }
    if summed {
        if !value.is_empty() {
            value.push((Tone::Quiet, " · ".to_string()));
        }
        let inside = sum.failed - entry.own_sum().failed;
        if inside > 0 {
            value.push((Tone::Failed, format!("✗ {inside} failed ")));
            value.push((Tone::Quiet, "· ".to_string()));
        }
        let tone = if entry.running {
            Tone::Running
        } else {
            Tone::Value
        };
        let count = entry
            .progress
            .clone()
            .unwrap_or_else(|| plural(sum.values, "value"));
        value.push((tone, count));
        if !open {
            let names: Vec<&str> = entry.children.iter().map(|c| c.name.as_str()).collect();
            value.push((Tone::Quiet, format!(" · {}", names.join(", "))));
        }
    }
    let has_size = match entry.kind {
        EntryKind::Failed { holds, .. } => holds,
        EntryKind::Running => false,
        EntryKind::Decision => entry.size > 0,
        _ => true,
    };
    StoreRow {
        path: Some(entry.path.clone()),
        depth,
        name: entry.name.clone(),
        mark,
        written: match summed {
            true if open => None,
            true => sum.written,
            false => entry.written.clone(),
        },
        size: has_size.then_some(match entry.kind {
            EntryKind::Failed { .. } => sum.size,
            _ if summed => sum.size,
            _ => entry.size,
        }),
        value,
        open: folds.then_some(open),
    }
}

fn push_rows(entries: &[Entry], depth: usize, by_hand: &GroupsByHand, out: &mut Vec<StoreRow>) {
    for entry in entries {
        out.push(row_of(entry, depth, by_hand));
        if !entry.is_open(depth, by_hand) {
            continue;
        }
        push_rows(&entry.children, depth + 1, by_hand, out);
        if let Some(at_work) = &entry.at_work {
            out.push(StoreRow {
                path: None,
                depth: depth + 1,
                name: at_work.clone(),
                mark: Mark::Stored,
                written: None,
                size: None,
                value: Vec::new(),
                open: None,
            });
        }
    }
}

fn find<'e>(entries: &'e [Entry], path: &str) -> Option<&'e Entry> {
    entries.iter().find_map(|e| {
        if e.path == path {
            return Some(e);
        }
        find(&e.children, path)
    })
}

/// The path at `path` or the nearest one outward from it that `has`.
fn nearest_outward(path: &str, has: impl Fn(&str) -> bool) -> Option<&str> {
    std::iter::successors(Some(path), |p| p.rsplit_once('.').map(|(outer, _)| outer))
        .find(|p| has(p))
}

fn names_of(path: &str, ctx: &Ctx<'_>) -> Vec<String> {
    if let Some(name) = path.strip_prefix("input.") {
        return vec!["input".to_string(), name.to_string()];
    }
    let mut at = String::new();
    let mut out = Vec::new();
    for (i, part) in path.split('.').enumerate() {
        let parent = at.clone();
        if i > 0 {
            at.push('.');
        }
        at.push_str(part);
        match pass_index(&at) {
            _ if i == 0 && part == "prime" => {}
            Some(index) if ctx.flat.contains_key(&parent) => {
                out.push(crate::rail::pass_display_name(&parent, index, ctx));
            }
            // An output of a `use` is named without the `value` it is in.
            None if part == "value" && !ctx.flat.contains_key(&at) => {}
            _ => out.push(part.to_string()),
        }
    }
    out
}

fn holds(value: &Value) -> String {
    let what = match value {
        Value::String(_) => "text".to_string(),
        Value::Array(items) => format!("JSON list, {}", plural(items.len(), "item")),
        Value::Object(map) => format!("JSON object, {}", plural(map.len(), "key")),
        Value::Number(_) => "JSON number".to_string(),
        Value::Bool(_) => "JSON true or false".to_string(),
        Value::Null => return "nothing".to_string(),
    };
    format!("{what} · {}", format_bytes(value_size(value)))
}

fn body_of(value: &Value) -> Body {
    match value {
        Value::Null => Body::Nothing,
        Value::String(text) => Body::Text(plain(text).into()),
        other => Body::Json(other.clone()),
    }
}

fn written_by(row: &Row, node: &NodeMeta<'_>, ctx: &TrackCtx<'_>) -> String {
    let text = |key: &str| node.meta.get(key).and_then(Value::as_str);
    let param = |key: &str| {
        let params = node.meta.get("params_rendered")?;
        params.get(key)?.as_str()
    };
    let planned = |of: fn(&crate::plan::PlanEntry) -> Option<&String>| {
        let found = ctx.plan.match_path(&row.path)?;
        found.entries.iter().find_map(of).cloned()
    };
    let mut parts: Vec<String> = Vec::new();
    match row.kind {
        RowKind::If => parts.push("decision".to_string()),
        RowKind::Report => parts.push("report".to_string()),
        RowKind::Prompt | RowKind::Reflector => {
            let what = match row.kind {
                RowKind::Prompt => "prompt",
                _ => "reflector",
            };
            parts.push(what.to_string());
            parts.extend(text("model").or(text("adapter")).map(str::to_string));
            parts
                .extend(crate::rail::row_tokens(&row.path, ctx.flat, ctx.model).map(format_tokens));
        }
        RowKind::Tool if crate::screens::is_agent_row(row, ctx.flat, ctx.plan) => {
            parts.push("agent".to_string());
            parts.extend(
                param("model")
                    .map(str::to_string)
                    .or_else(|| planned(|e| e.model.as_ref())),
            );
        }
        RowKind::Tool => {
            let provider = text("provider")
                .map(str::to_string)
                .or_else(|| planned(|e| e.provider.as_ref()))
                .unwrap_or_else(|| "tool".to_string());
            let call = match provider.as_str() {
                "http" => {
                    param("url").and_then(|url| crate::plan::format_http_call(param("method"), url))
                }
                "shell" => crate::track::rendered_command(node),
                _ => None,
            };
            parts.push(provider);
            parts.extend(call);
        }
        RowKind::Loop => {
            parts.push("loop".to_string());
            if let (Some(done), Some(total)) = (node.progress_done, node.progress_total) {
                parts.push(format!("{done} of {total} passes"));
            }
        }
        kind => parts.push(kind.label().to_string()),
    }
    one_line(&parts.join(" · "))
}

/// The entry at `entry` whole, read from the state.
fn select(entry: &Entry, ctx: &TrackCtx<'_>) -> SelectedEntry {
    let path = entry.path.as_str();
    let mut out = SelectedEntry {
        path: path.to_string(),
        names: names_of(path, ctx),
        by: None,
        written: entry.written.clone(),
        took_s: None,
        failed: matches!(entry.kind, EntryKind::Failed { .. }),
        holds: String::new(),
        reference: None,
        only_in_expressions: false,
        usable_after: None,
        body: Body::Nothing,
    };
    let sum = entry.sum();
    let counted = format!(
        "{} · {}",
        plural(sum.values, "value"),
        format_bytes(sum.size)
    );
    if path == "input" {
        out.by = Some("the run's input".to_string());
        out.holds = counted;
        return out;
    }
    if let Some(name) = path.strip_prefix("input.") {
        out.by = Some("the run's input".to_string());
        let input = ctx.state.and_then(|s| s.get("input"));
        if let Some(value) = input.and_then(|i| i.get(name)) {
            out.holds = holds(value);
            out.body = body_of(value);
        }
        // Both engines split a template's name at every dot.
        out.only_in_expressions = name.contains('.');
        out.reference = Some(match out.only_in_expressions {
            true => format!("state.input[{}]", Value::from(name)),
            false => format!("{{{{{path}}}}}"),
        });
        return out;
    }
    let row = ctx.unfolded_rows.iter().find(|r| r.path == path);
    let node = ctx.flat.get(path);
    if row.is_none() && ctx.plan.is_report_path(path) {
        out.by = Some("report".to_string());
    }
    if let (Some(row), Some(node)) = (row, node) {
        out.by = Some(written_by(row, node, ctx));
        out.took_s = row.duration_s.filter(|_| !entry.running);
    }
    let value = node.map(|n| n.value).filter(|v| !v.is_null());
    match entry.kind {
        EntryKind::Failed { holds, .. } => {
            let error = node.and_then(|n| n.error.as_deref()).unwrap_or("failed");
            out.holds = match holds {
                true => counted,
                false => "nothing: the step failed".to_string(),
            };
            out.body = Body::Text(error_text(error));
            out.reference = Some(format!("{{{{{path}.meta.error}}}}"));
        }
        EntryKind::Running => out.holds = "nothing yet: the step is running".to_string(),
        EntryKind::Group => {
            out.written = sum.written;
            out.holds = counted;
            // A loop's own record: its passes and why it stopped.
            if let (Some(RowKind::Loop), Some(value)) = (row.map(|r| r.kind), value) {
                out.body = body_of(value);
            }
        }
        EntryKind::Value | EntryKind::Decision => {
            let output = || {
                let (used, name) = path.rsplit_once(".value.")?;
                ctx.flat.get(used)?.value.get(name)
            };
            match value.or_else(output) {
                Some(value) => {
                    out.holds = holds(value);
                    out.body = body_of(value);
                    out.reference = Some(match node {
                        Some(_) => format!("{{{{{path}.value}}}}"),
                        None => format!("{{{{{path}}}}}"),
                    });
                }
                None => out.holds = "nothing yet".to_string(),
            }
        }
    }
    if out.reference.is_some() {
        let phase = path.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
        out.usable_after = ctx
            .unfolded_rows
            .iter()
            .find(|r| r.path == phase && r.path != path && is_live(r.status.kind))
            .map(|r| r.label.clone());
    }
    out
}

fn calls_out(provider: Option<&str>) -> bool {
    provider.is_some_and(|p| CALLS_OUT_PROVIDERS.contains(&p))
}

/// `selected` is the entry the cursor is on, unless `follow` keeps it
/// on the newest value.
#[allow(clippy::too_many_arguments)]
pub fn build_data_store(
    rows: &[Row],
    header: &crate::render::Header,
    flat: &BTreeMap<String, NodeMeta<'_>>,
    plan: &crate::plan::PlanTree,
    model: &crate::model::RunModel,
    state: Option<&Value>,
    now: &str,
    selected: Option<&str>,
    follow: bool,
    by_hand: &GroupsByHand,
) -> DataStoreScreen {
    let known: std::collections::HashSet<&str> = rows.iter().map(|r| r.path.as_str()).collect();
    let mut reports: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for path in flat.keys().filter(|p| !known.contains(p.as_str())) {
        if let (true, Some((within, _))) = (plan.is_report_path(path), path.rsplit_once('.')) {
            reports.entry(within).or_default().push(path);
        }
    }
    let builder = Builder {
        reports,
        ctx: TrackCtx::new(
            Ctx {
                flat,
                plan,
                unfolded_rows: rows,
                header,
                state,
                model,
                now,
            },
            "prime",
        ),
    };
    let mut at = 0;
    let top = steps_from(rows, &mut at, 0, &builder.ctx);
    let mut entries: Vec<Entry> = input_entry(state).into_iter().collect();
    for step in &top {
        match step.row.kind {
            RowKind::Root => entries.extend(builder.entries(&step.row.path, &step.steps)),
            _ => entries.extend(builder.entry(step)),
        }
    }
    let running = header.status == crate::model::RunStatus::Running;
    let newest = || {
        let newest = entries
            .iter()
            .filter_map(Entry::newest)
            .reduce(newer)
            .or(entries.first())?;
        Some(newest.path.clone())
    };
    let chosen = selected
        .filter(|_| !follow)
        .and_then(|path| nearest_outward(path, |p| find(&entries, p).is_some()))
        .map(str::to_string)
        .or_else(newest);
    let mut shown = Vec::new();
    push_rows(&entries, 0, by_hand, &mut shown);
    let holder = chosen.as_deref().and_then(|path| {
        fn holder<'e>(
            entries: &'e [Entry],
            path: &str,
            depth: usize,
            by_hand: &GroupsByHand,
        ) -> Option<&'e Entry> {
            let entry = entries
                .iter()
                .find(|e| find(std::slice::from_ref(e), path).is_some())?;
            if entry.path == path || !entry.is_open(depth, by_hand) {
                return Some(entry);
            }
            holder(&entry.children, path, depth + 1, by_hand).or(Some(entry))
        }
        holder(&entries, path, 0, by_hand)
    });
    let cursor = holder.and_then(|e| {
        shown
            .iter()
            .position(|r| r.path.as_deref() == Some(e.path.as_str()))
    });
    let entry = chosen.as_deref().and_then(|path| find(&entries, path));
    let step = entry
        .filter(|e| e.kind != EntryKind::Group)
        .and_then(|e| rows.iter().find(|r| r.path == e.path))
        .map(|row| {
            crate::screens::build_focused_step(
                row,
                flat,
                plan,
                model,
                state,
                now,
                header.run_end_ts.as_deref(),
                header,
            )
        });
    let sums: Vec<Sum> = entries.iter().map(Entry::sum).collect();
    let run_start = header.run_start_ts.as_deref();
    DataStoreScreen {
        cursor,
        values: sums.iter().map(|s| s.values).sum(),
        size: sums.iter().map(|s| s.size).sum(),
        calls_out: rows
            .iter()
            .filter_map(|r| flat.get(&r.path))
            .filter(|n| calls_out(n.meta.get("provider").and_then(Value::as_str)))
            .count(),
        plan_calls_out: plan.all_paths().iter().any(|path| {
            plan.match_path(path)
                .is_some_and(|m| m.entries.iter().any(|e| calls_out(e.provider.as_deref())))
        }),
        following: follow && running,
        selected: entry.map(|e| select(e, &builder.ctx)),
        step,
        rows: shown,
        last_finished: crate::screens::last_finished_row(rows, flat, plan, model, state, run_start),
        head: crate::screens::build_run_head(run_start, header, rows, flat),
    }
}

/// How a part of a JSON value is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonTone {
    Key,
    Value,
    Punctuation,
}

pub type JsonLine = Vec<(JsonTone, String)>;

/// A JSON value over lines of `width` cells: indented by two, with
/// what fits on one line kept on one.
pub fn json_lines(value: &Value, width: usize) -> Vec<JsonLine> {
    let mut out = Vec::new();
    push_json(value, 0, Vec::new(), "", width, &mut out);
    out
}

/// `value` on the line in `out`, which has `left` cells; `None` as soon
/// as it is longer than that, and `out` is then a part of it.
fn inline_json(value: &Value, left: &mut usize, out: &mut JsonLine) -> Option<()> {
    fn put(tone: JsonTone, text: String, left: &mut usize, out: &mut JsonLine) -> Option<()> {
        *left = left.checked_sub(text.chars().count())?;
        out.push((tone, text));
        Some(())
    }
    let mark = |text: &str, left: &mut usize, out: &mut JsonLine| {
        put(JsonTone::Punctuation, text.to_string(), left, out)
    };
    match value {
        Value::Array(items) => {
            mark("[", left, out)?;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    mark(", ", left, out)?;
                }
                inline_json(item, left, out)?;
            }
            mark("]", left, out)
        }
        Value::Object(map) => {
            mark("{", left, out)?;
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    mark(", ", left, out)?;
                }
                let key = spaced_json(&Value::from(key.as_str()));
                put(JsonTone::Key, key, left, out)?;
                mark(": ", left, out)?;
                inline_json(item, left, out)?;
            }
            mark("}", left, out)
        }
        // A text has a cell or more for each of its characters.
        Value::String(text) if text.chars().nth(*left).is_some() => None,
        other => put(JsonTone::Value, spaced_json(other), left, out),
    }
}

fn push_json(
    value: &Value,
    indent: usize,
    lead: JsonLine,
    comma: &str,
    width: usize,
    out: &mut Vec<JsonLine>,
) {
    let mark = |text: String| (JsonTone::Punctuation, text);
    let cells = |line: &JsonLine| -> usize { line.iter().map(|(_, t)| t.chars().count()).sum() };
    let mut line: JsonLine = vec![mark(" ".repeat(indent))];
    line.extend(lead);
    let (open, close, len) = match value {
        Value::Array(items) => ("[", "]", items.len()),
        Value::Object(map) => ("{", "}", map.len()),
        _ => ("", "", 0),
    };
    // One with nothing to indent is on its line whatever its length.
    let mut left = match len {
        0 => usize::MAX,
        _ => width.saturating_sub(cells(&line) + comma.len()),
    };
    let mut short = line.clone();
    if inline_json(value, &mut left, &mut short).is_some() {
        short.push(mark(comma.to_string()));
        out.push(short);
        return;
    }
    line.push(mark(open.to_string()));
    out.push(line);
    let comma_after = |i: usize| if i + 1 < len { "," } else { "" };
    match value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                push_json(item, indent + 2, Vec::new(), comma_after(i), width, out);
            }
        }
        Value::Object(map) => {
            for (i, (key, item)) in map.iter().enumerate() {
                let lead = vec![
                    (JsonTone::Key, spaced_json(&Value::from(key.as_str()))),
                    mark(": ".to_string()),
                ];
                push_json(item, indent + 2, lead, comma_after(i), width, out);
            }
        }
        _ => {}
    }
    out.push(vec![mark(format!("{}{close}{comma}", " ".repeat(indent)))]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProcessState, RunModel, flatten_state};
    use serde_json::json;

    fn lanes_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/fixtures/lanes")
    }

    fn lanes_state(engine: &str, which: &str) -> (Value, String) {
        let dir = lanes_dir().join(engine).join(which);
        let state = match which {
            "ended" => "state.json",
            _ => "state.live.json",
        };
        let state = std::fs::read_to_string(dir.join(state)).unwrap();
        let taken = std::fs::read_to_string(dir.join("taken-at")).unwrap();
        let millis = (taken.trim().parse::<f64>().unwrap() * 1000.0).round() as i64;
        let now = chrono::DateTime::from_timestamp_millis(millis).unwrap();
        (serde_json::from_str(&state).unwrap(), now.to_rfc3339())
    }

    fn lanes_plan() -> crate::plan::PlanTree {
        let dir = lanes_dir();
        let program = crate::plan::compile(
            &dir.join("change.yml"),
            Some(&dir.join("config.json")),
            &indexmap::IndexMap::new(),
        );
        crate::plan::PlanTree::from_program(&program.unwrap())
    }

    fn screen(
        plan: &crate::plan::PlanTree,
        state: &Value,
        now: &str,
        selected: Option<&str>,
        by_hand: &[(&str, bool)],
    ) -> DataStoreScreen {
        let mut model = RunModel::new();
        let ended = !state["prime"]["meta"]["completed_at"].is_null();
        let process = match ended {
            true => ProcessState::exited(false),
            false => ProcessState::Running,
        };
        let rendered = crate::render::build_folded(
            "doc.yml",
            "watch",
            plan,
            &mut model,
            Some(state),
            process,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        let by_hand = by_hand.iter().map(|(p, o)| (p.to_string(), *o)).collect();
        build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &flatten_state(state),
            plan,
            &model,
            Some(state),
            now,
            selected,
            selected.is_none(),
            &by_hand,
        )
    }

    fn text(screen: &DataStoreScreen) -> Vec<String> {
        let row = |(i, r): (usize, &StoreRow)| {
            let mark = match r.mark {
                Mark::Stored => ' ',
                Mark::Running => '●',
                Mark::Failed { .. } => '✗',
                Mark::Decision => '◆',
                Mark::Folded => '▹',
                Mark::Opened => '▾',
            };
            let cursor = if screen.cursor == Some(i) { '❯' } else { ' ' };
            let value: String = r.value.iter().map(|(_, t)| t.as_str()).collect();
            let size = r.size.map(format_bytes).unwrap_or_default();
            let indent = "  ".repeat(r.depth);
            format!("{cursor}{indent}{mark} {} | {size} | {value}", r.name)
        };
        screen.rows.iter().enumerate().map(row).collect()
    }

    #[test]
    fn a_running_phase_is_open_to_its_lanes_and_a_finished_one_is_one_row() {
        let plan = lanes_plan();
        for engine in ["cof", "electricity"] {
            let (state, now) = lanes_state(engine, "build");
            let shown = screen(&plan, &state, &now, None, &[]);
            let rows = text(&shown);
            let row = |start: &str| {
                rows.iter()
                    .filter(|r| r.trim_start().starts_with(start))
                    .count()
            };
            assert_eq!(
                row("▹ setup | 78 B | 3 values · checkout, restore, baseline"),
                1,
                "{rows:#?}"
            );
            assert_eq!(row("intake › brief | 27 B | brief.md written, 14 lines"), 1);
            assert_eq!(row("◆ needs_plan | 103 B | → then"), 1);
            assert_eq!(row("● repo-"), 2);
            assert_eq!(row("check"), 0, "a phase not reached has no row");
            assert_eq!(shown.values, 21);
        }
    }

    #[test]
    fn a_running_loop_is_newest_first_and_counts_its_calls_at_work() {
        let (state, now) = lanes_state("cof", "build");
        let shown = screen(&lanes_plan(), &state, &now, None, &[]);
        let rows = text(&shown);
        let at = rows
            .iter()
            .position(|r| r.contains("● edit_files"))
            .unwrap();
        let names: Vec<&str> = rows[at..at + 5]
            .iter()
            .map(|r| r.split(" | ").next().unwrap().trim())
            .collect();
        assert_eq!(
            names,
            [
                "● edit_files",
                "❯        src/orders/mapper.cs",
                "src/orders/repository.cs",
                "src/orders/window.cs",
                "+ 4 running · 3 waiting",
            ]
        );
        assert!(rows[at].ends_with("3 of 10 written"));
        assert_eq!(shown.rows[at + 4].path, None);
    }

    /// `check` holds one parallel section, whose loops hold one each.
    #[test]
    fn a_failure_is_on_every_group_down_to_it_and_opens_none() {
        let plan = lanes_plan();
        let (state, now) = lanes_state("cof", "verify");
        let folded = text(&screen(&plan, &state, &now, None, &[]));
        let check = folded.iter().find(|r| r.contains("check |")).unwrap();
        assert_eq!(
            check,
            " ▹ check | 3.9 kB | ✗ 1 failed · 30 values · inspect, checks, typed"
        );
        let checks = "prime.check.sweep.checks";
        let coverage = format!("{checks}.iter_1.each_check.iter_3.run_check");
        let by_hand = [
            ("prime.check", true),
            (checks, true),
            (&format!("{checks}.iter_1"), true),
        ];
        let shown = screen(&plan, &state, &now, Some(&coverage), &by_hand);
        let rows = text(&shown);
        let at = rows.iter().position(|r| r.contains("▾ check |")).unwrap();
        assert_eq!(
            rows[at..at + 10],
            [
                " ▾ check | 3.9 kB | ✗ 1 failed · 30 values",
                "   ▹ inspect | 3.6 kB | 22 values · repo-a, repo-b",
                "   ▾ checks | 259 B | ✗ 1 failed · 7 values",
                "     ▹ repo-a | 157 B | 4 values · format, lint, links, coverage",
                "     ▾ repo-b | 102 B | ✗ 1 failed · 3 values",
                "         format | 19 B | 61 files formatted",
                "         lint | 55 B | 61 of 61 files, 0 problems",
                "         links | 28 B | 44 links, 0 broken",
                "❯      ✗ coverage |  | coverage: repo-b is under its floor",
                "     typed | 46 B | 0 type errors",
            ]
        );
        let failed = shown.selected.unwrap();
        assert_eq!(failed.holds, "nothing: the step failed");
        assert_eq!(failed.by.as_deref(), Some("shell · task coverage repo-b"));
        assert_eq!(
            failed.body,
            Body::Text("task failed (exit 1): coverage: repo-b is under its floor".into())
        );
        assert_eq!(
            failed.reference,
            Some(format!("{{{{{coverage}.meta.error}}}}"))
        );
    }

    #[test]
    fn a_named_report_is_a_value_in_its_plan_place() {
        let (state, now) = lanes_state("cof", "ended");
        let plan = lanes_plan();
        let shown = screen(&plan, &state, &now, Some("prime.report.outcome"), &[]);
        let rows = text(&shown);
        assert_eq!(shown.values, 85);
        assert_eq!(
            rows.last().unwrap(),
            "❯▹ report | 96 B | 2 values · outcome, save_summary"
        );
        assert_eq!(shown.selected.unwrap().by.as_deref(), Some("report"));
    }

    #[test]
    fn following_stays_on_the_newest_value_even_inside_a_folded_phase() {
        let (state, now) = lanes_state("cof", "verify");
        let shown = screen(&lanes_plan(), &state, &now, None, &[]);
        assert!(shown.following);
        assert_eq!(
            shown.selected.unwrap().path,
            "prime.fix.anything_to_fix.recheck"
        );
        assert_eq!(shown.rows[shown.cursor.unwrap()].name, "fix");
    }

    #[test]
    fn the_selected_entry_says_who_wrote_it_and_when_a_later_step_can_use_it() {
        let (state, now) = lanes_state("cof", "build");
        let entry = screen(&lanes_plan(), &state, &now, None, &[])
            .selected
            .unwrap();
        assert_eq!(
            entry.names.join(" › "),
            "build › repos › repo-a › edit_files › src/orders/mapper.cs › edit"
        );
        assert_eq!(
            entry.by.as_deref(),
            Some("prompt · staged/writer · 28.8 kt")
        );
        assert_eq!(entry.holds, "text · 479 B");
        assert_eq!(entry.usable_after.as_deref(), Some("build"));
        assert_eq!(
            entry.reference.as_deref(),
            Some("{{prime.build.repos.iter_0.edit_files.iter_3.edit.value}}")
        );
        let input = screen(&lanes_plan(), &state, &now, Some("input.request"), &[]);
        let input = input.selected.unwrap();
        assert_eq!(input.reference.as_deref(), Some("{{input.request}}"));
        assert!(!input.only_in_expressions);
        assert_eq!(input.usable_after, None);
    }

    #[test]
    fn an_input_with_a_dot_in_its_name_is_read_by_an_expression() {
        let state = json!({
            "input": {"a.b": "hello"},
            "prime": {"value": null, "meta": {"completed_at": null}},
        });
        let plan = crate::plan::PlanTree::empty();
        let shown = screen(&plan, &state, TIME, Some("input.a.b"), &[]);
        let entry = shown.selected.unwrap();
        assert_eq!(entry.names, ["input", "a.b"]);
        assert_eq!(entry.holds, "text · 5 B");
        assert_eq!(entry.body, Body::Text("hello".to_string()));
        assert_eq!(entry.reference.as_deref(), Some(r#"state.input["a.b"]"#));
        assert!(entry.only_in_expressions);
    }

    /// The plan of `d.yml`, whose `files` are written beside it.
    fn plan_of(files: &[(&str, &str)]) -> crate::plan::PlanTree {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let doc = dir.path().join("d.yml");
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new());
        crate::plan::PlanTree::from_program(&program.unwrap())
    }

    /// A `use` of a child that declares two outputs.
    fn use_with_outputs() -> crate::plan::PlanTree {
        let child = "name: c\ninterface:\n  outputs:\n    total: prime.sum.value\n    kind: prime.sum.value\neffects:\n  - {type: prompt, name: sum, template: hi}\n";
        let doc = "name: d\neffects:\n  - {type: use, name: count, path: c.yml}\n";
        plan_of(&[("c.yml", child), ("d.yml", doc)])
    }

    const TIME: &str = "2026-12-22T01:47:26.000000+00:00";

    fn done() -> Value {
        json!({"created_at": TIME, "completed_at": TIME})
    }

    fn failed(error: &str) -> Value {
        json!({"created_at": TIME, "completed_at": TIME, "error": error})
    }

    #[test]
    fn a_use_child_with_outputs_holds_only_those_once_it_has_ended() {
        let plan = use_with_outputs();
        let outputs = json!({"kind": "small", "total": [1, 2]});
        // With `runtime.state.record_children` its steps stay in the state.
        for count in [
            json!({"value": outputs, "meta": done()}),
            json!({"value": outputs, "meta": done(), "sum": {"value": "3", "meta": done()}}),
        ] {
            let state = json!({"prime": {
                "value": null,
                "meta": {"created_at": TIME, "completed_at": null},
                "count": count,
            }});
            let by_hand = [("prime.count", true)];
            let total = Some("prime.count.value.total");
            let shown = screen(&plan, &state, TIME, total, &by_hand);
            assert_eq!(
                text(&shown),
                [
                    " ▾ count | 11 B | 2 values",
                    "     kind | 5 B | small",
                    "❯    total | 6 B | 2 items",
                ]
            );
            assert_eq!(
                shown.selected.unwrap().reference.as_deref(),
                Some("{{prime.count.value.total}}")
            );
        }
    }

    #[test]
    fn by_names_the_kind_of_the_step() {
        let doc = "name: d\neffects:\n  - {type: yield, name: note, template: hi}\n  - type: dynamic\n    name: both\n    effects:\n      - {type: yield, name: a, template: hi}\n      - {type: yield, name: b, template: hi}\n";
        let plan = plan_of(&[("d.yml", doc)]);
        let hi = json!({"value": "hi", "meta": done()});
        let state = json!({"prime": {
            "value": true,
            "meta": done(),
            "note": hi,
            "both": {"value": true, "meta": done(), "a": hi, "b": hi},
        }});
        for (path, by) in [("prime.note", "yield"), ("prime.both", "dynamic")] {
            let shown = screen(&plan, &state, TIME, Some(path), &[]);
            let entry = shown.selected.unwrap();
            assert_eq!((&*entry.path, entry.by.as_deref()), (path, Some(by)));
        }
    }

    #[test]
    fn a_running_use_lists_its_childs_steps() {
        let state = json!({"prime": {
            "value": null,
            "meta": {"created_at": TIME, "completed_at": null},
            "count": {
                "value": null,
                "meta": {"created_at": TIME, "completed_at": null},
                "sum": {"value": "3", "meta": done()},
            },
        }});
        let shown = screen(&use_with_outputs(), &state, TIME, None, &[]);
        assert!(text(&shown)[0].contains("sum | 1 B | 3"), "{shown:#?}");
    }

    #[test]
    fn a_container_that_failed_itself_shows_its_error_and_what_it_holds() {
        let expect = "expect failed: value.total == '4'";
        let state = json!({"prime": {
            "value": false,
            "meta": failed("prime.count failed"),
            "count": {"value": {"kind": "small", "total": [1, 2]}, "meta": failed(expect)},
        }});
        let shown = screen(&use_with_outputs(), &state, TIME, None, &[]);
        assert_eq!(
            text(&shown),
            [format!(
                "❯✗ count | 11 B | {expect} · 2 values · kind, total"
            )],
            "following stops on the failure"
        );
        let entry = shown.selected.unwrap();
        assert!(entry.failed);
        assert_eq!(entry.holds, "2 values · 11 B");
        assert_eq!(entry.body, Body::Text(expect.to_string()));
        assert_eq!(entry.written.as_deref(), Some(TIME));
        assert_eq!(
            entry.reference.as_deref(),
            Some("{{prime.count.meta.error}}")
        );
        let opened = [("prime.count", true)];
        let shown = screen(&use_with_outputs(), &state, TIME, None, &opened);
        assert_eq!(
            text(&shown),
            [
                &format!("❯✗ count | 11 B | {expect}"),
                "     kind | 5 B | small",
                "     total | 6 B | 2 items",
            ]
        );
    }

    #[test]
    fn a_loop_whose_condition_failed_shows_its_error_over_its_passes() {
        let doc = "name: d\neffects:\n  - type: loop\n    name: again\n    max_passes: 3\n    while: {mode: cel, expr: 'state.prime.again.last.say.value.size() > 0'}\n    body:\n      - {type: prompt, name: say, on_error: continue, template: hi}\n";
        let plan = plan_of(&[("d.yml", doc)]);
        let pass = |say: Value| json!({"say": say});
        let state = |second: Value| {
            json!({"prime": {
                "value": false,
                "meta": failed("prime.again failed"),
                "again": {
                    "value": {"iterations": 2, "termination": {"reason": "error"}},
                    "meta": failed("no such key: size"),
                    "iter_0": pass(json!({"value": "hello", "meta": done()})),
                    "iter_1": pass(second),
                },
            }})
        };
        let stored = state(json!({"value": "again", "meta": done()}));
        let shown = screen(&plan, &stored, TIME, Some("prime.again"), &[]);
        let row = text(&shown).remove(0);
        assert!(
            row.starts_with("❯✗ again | 10 B | no such key: size · 2 values"),
            "{row}"
        );
        assert!(shown.selected.unwrap().failed);
        // A failure the document handles isn't the one that ended it.
        let handled = state(json!({"value": null, "meta": failed("no reply")}));
        let shown = screen(&plan, &handled, TIME, Some("prime.again"), &[]);
        let row = text(&shown).remove(0);
        assert!(
            row.starts_with("❯✗ again | 5 B | no such key: size · ✗ 1 failed · 1 value"),
            "{row}"
        );
    }

    const DIVISION: &str = "CEL evaluation failed for '10 / state.input.z > 0': division by zero";

    /// A loop `again` that failed with `error` in its first pass,
    /// which holds `step` as `name`.
    fn failed_loop(body: &str, error: &str, name: &str, step: Value) -> DataStoreScreen {
        let doc = format!(
            "name: d\neffects:\n  - type: loop\n    name: again\n    max_passes: 2\n    while: {{mode: cel, expr: 'state.iter.index < 5'}}\n    body:\n      - {{type: prompt, name: say, template: hi}}\n{body}"
        );
        let state = json!({"prime": {
            "value": false,
            "meta": failed(&format!("prime.again: {error}")),
            "again": {
                "value": {"iterations": 0, "termination": {"reason": "error"}},
                "meta": failed(error),
                "iter_0": {"say": {"value": "hello", "meta": done()}, name: step},
            },
        }});
        let opened = [
            ("prime.again", true),
            ("prime.again.iter_0", true),
            ("prime.again.iter_0.both", true),
        ];
        screen(&plan_of(&[("d.yml", &doc)]), &state, TIME, None, &opened)
    }

    #[test]
    fn a_failed_if_in_a_pass_is_marked_and_not_the_loop() {
        let body = "      - type: if\n        name: check\n        if: {mode: cel, expr: '10 / state.input.z > 0'}\n        then:\n          - {type: prompt, name: after, template: hi}\n";
        let check = json!({"value": null, "meta": failed(DIVISION)});
        let shown = failed_loop(body, &format!("check: {DIVISION}"), "check", check);
        assert_eq!(
            text(&shown),
            [
                " ▾ again | 5 B | ✗ 1 failed · 1 value",
                "   ▾ pass 1 | 5 B | ✗ 1 failed · 1 value",
                "       say | 5 B | hello",
                &format!("❯    ✗ check |  | {DIVISION}"),
            ]
        );
    }

    #[test]
    fn a_failed_loop_in_a_pass_is_marked_and_not_the_loop_around_it() {
        let body = "      - type: loop\n        name: inner\n        max_passes: 2\n        while: {mode: cel, expr: '10 / state.input.z > 0'}\n        body:\n          - {type: prompt, name: after, template: hi}\n";
        let inner = json!({
            "value": {"iterations": 0, "termination": {"reason": "error"}},
            "meta": failed(DIVISION),
        });
        let shown = failed_loop(body, &format!("inner: {DIVISION}"), "inner", inner);
        assert_eq!(
            text(&shown),
            [
                " ▾ again | 5 B | ✗ 1 failed · 1 value",
                "   ▾ pass 1 | 5 B | ✗ 1 failed · 1 value",
                "       say | 5 B | hello",
                &format!("❯    ✗ inner |  | {DIVISION}"),
            ]
        );
    }

    #[test]
    fn a_loop_that_failed_after_a_handled_failure_shows_its_own_error() {
        let body = "      - type: dynamic\n        name: both\n        on_error: continue\n        effects:\n          - {type: prompt, name: ask, template: hi}\n";
        let both = json!({
            "value": false,
            "meta": failed("both.ask: no reply"),
            "ask": {"value": null, "meta": failed("no reply")},
        });
        let shown = failed_loop(body, DIVISION, "both", both);
        let rows = text(&shown);
        assert!(
            rows[0].contains(&format!("✗ again | 5 B | {DIVISION}")),
            "{rows:#?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("✗ both › ask |  | no reply")),
            "{rows:#?}"
        );
    }

    #[test]
    fn a_size_is_the_bytes_of_the_text_or_of_the_json() {
        assert_eq!(value_size(&json!("é")), 2);
        assert_eq!(value_size(&json!([1, 2])), "[1, 2]".len() as u64);
        let value = json!({"a": true, "b": "x"});
        assert_eq!(value_size(&value), r#"{"a": true, "b": "x"}"#.len() as u64);
        assert_eq!(format_bytes(725), "725 B");
        assert_eq!(format_bytes(1_135), "1.1 kB");
        assert_eq!(format_bytes(13_249), "13.2 kB");
        assert_eq!(format_bytes(99_960), "100 kB");
        assert_eq!(format_bytes(999_700), "1.0 MB");
    }

    #[test]
    fn json_is_indented_by_two_with_short_parts_on_one_line() {
        let value = json!({"b": [1, 2, 3], "a": {"name": "a long enough name"}});
        let lines: Vec<String> = json_lines(&value, 24)
            .iter()
            .map(|l| l.iter().map(|(_, t)| t.as_str()).collect())
            .collect();
        assert_eq!(
            lines,
            [
                "{",
                "  \"a\": {",
                "    \"name\": \"a long enough name\"",
                "  },",
                "  \"b\": [1, 2, 3]",
                "}",
            ]
        );
    }

    /// Every container in a value is tried on one line, so a try costs
    /// no more than that line.
    #[test]
    fn a_part_of_a_json_value_is_measured_only_up_to_the_width() {
        for long in [json!(vec![7; 10_000]), json!([["x".repeat(10_000)]])] {
            let (mut left, mut line) = (40, JsonLine::new());
            assert_eq!(inline_json(&long, &mut left, &mut line), None);
            let cells: usize = line.iter().map(|(_, text)| text.len()).sum();
            assert!(cells <= 40, "{cells} cells were written");
        }
    }

    #[test]
    fn a_commands_colours_are_left_out_of_its_value_and_its_error() {
        let red = "\u{1b}[31mred\u{1b}[0m text";
        assert_eq!(body_of(&json!(red)), Body::Text("red text".to_string()));
        assert_eq!(value_line(&json!(red), true), "red text");
        assert_eq!(value_line(&json!(red), false), "red text");
        let error = format!("/bin/make failed (exit 1): {red}");
        assert_eq!(error_line(&error), "red text");
        assert_eq!(error_text(&error), "make failed (exit 1): red text");
    }

    #[test]
    fn the_text_after_an_escape_that_never_closes_is_kept() {
        for (text, kept) in [
            ("one\n\u{1b}]0;a title\ntwo\nthree", "one\n\ntwo\nthree"),
            ("\u{1b}]0;a title\u{1b}[31mred\u{1b}[0m\ntwo", "red\ntwo"),
            // The second title's end isn't the first one's.
            ("\u{1b}]0;a\ntwo\n\u{1b}]0;b\u{7}three", "\ntwo\nthree"),
            ("\u{1b}Pq#0\ntwo", "\ntwo"),
            ("one\u{1b}]0;a title", "one"),
        ] {
            assert_eq!(body_of(&json!(text)), Body::Text(kept.to_string()));
        }
        assert_eq!(value_line(&json!("\u{1b}]0;a title\ntwo"), true), "two");
    }

    /// 2,000 stored values, half of them in a running loop's passes,
    /// are listed well within a redraw interval.
    #[test]
    fn a_store_of_2000_values_is_built_well_under_the_redraw_interval() {
        let step = |value: String, second: usize| {
            json!({"value": value, "meta": {
                "created_at": "2026-01-01T00:00:00Z",
                "completed_at": format!("2026-01-01T00:{:02}:{:02}Z", second / 60, second % 60),
                "provider": "shell",
            }})
        };
        let mut prime = serde_json::Map::new();
        prime.insert("value".to_string(), Value::Null);
        prime.insert("meta".to_string(), json!({"completed_at": null}));
        for i in 0..1000 {
            prime.insert(format!("n{i}"), step(format!("ok{i}"), i));
        }
        let mut each = serde_json::Map::new();
        each.insert("value".to_string(), Value::Null);
        each.insert(
            "meta".to_string(),
            json!({"completed_at": null, "progress": {"done": 1000, "total": 1200}}),
        );
        for i in 0..1000 {
            let pass = json!({"say": step(format!("said{i}"), 1000 + i)});
            each.insert(format!("iter_{i}"), pass);
        }
        prime.insert("each".to_string(), Value::Object(each));
        let state = json!({"prime": prime});
        // A compiled plan, so that each entry's place in it is looked up.
        let step = |name: &str| {
            format!(
                "{{name: {name}, type: tool, provider: shell, params: {{command: \"true\", allowed_commands: [\"true\"]}}}}\n"
            )
        };
        let mut doc = "name: d\neffects:\n".to_string();
        for i in 0..1000 {
            doc.push_str(&format!("  - {}", step(&format!("n{i}"))));
        }
        doc.push_str("  - type: loop\n    name: each\n    each: {in: input.items, as: item}\n    body:\n      - ");
        doc.push_str(&step("say"));
        let plan = plan_of(&[("d.yml", &doc)]);
        let mut model = crate::model::RunModel::new();
        let now = "2026-01-01T00:33:21Z";
        let rendered = crate::render::build(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            crate::model::ProcessState::Running,
            2.0,
            now,
            &[],
        );
        let flat = flatten_state(&state);
        let build = || {
            let start = std::time::Instant::now();
            let screen = build_data_store(
                &rendered.unfolded_rows,
                &rendered.header,
                &flat,
                &plan,
                &model,
                Some(&state),
                now,
                None,
                true,
                &Default::default(),
            );
            (start.elapsed(), screen)
        };
        // The fastest of a few: the tests beside this one take the
        // processor too.
        let (elapsed, screen) = (0..5).map(|_| build()).min_by_key(|(t, _)| *t).unwrap();
        assert_eq!(screen.values, 2000);
        let at = |name: &str| screen.rows.iter().position(|r| r.name == name).unwrap();
        assert!(
            at("each") < at("+ 200 waiting"),
            "the loop lists its passes"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "listing 2,000 values took {elapsed:?}"
        );
    }
}
