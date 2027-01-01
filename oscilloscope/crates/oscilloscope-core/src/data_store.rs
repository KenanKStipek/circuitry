//! The Store screen (`design/tui-design.md` §2.4): what each step of
//! the run has stored, as a tree by phase and step, and the selected
//! entry with its value whole.

use crate::diff::parse_instant;
use crate::format::{format_bytes, format_tokens};
use crate::model::{NodeMeta, StatusKind};
use crate::plan::normalize_pass_segments;
use crate::questions::SelectedQuestion;
use crate::rail::Ctx;
use crate::render::{Row, RowKind};
use crate::track::{Doing, TrackCtx, is_live, pass_index};
use serde_json::Value;
use std::collections::BTreeMap;

/// The groups opened (`true`) or folded by hand, by path.
pub type GroupsByHand = BTreeMap<String, bool>;

/// The tool providers whose steps are the run's calls out.
const CALLS_OUT_PROVIDERS: [&str; 5] = ["http", "mcp", "postgres", "sql", "surrealdb"];

/// For how long after its write a value's time is an age.
pub const FRESH_S: f64 = 10.0;

/// The longest one-line value kept: more than any terminal's column.
const LINE_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A stored value: it finished, so it needs none.
    Stored,
    Running,
    /// It waits for a person.
    Asks,
    Failed {
        handled: bool,
    },
    Decision,
    Folded,
    Opened,
    /// A file an agent wrote: its size isn't recorded.
    File,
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

/// How a list shows its files and calls out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sections {
    /// Each under its heading, at the list's bottom.
    Apart,
    /// One row for both, at the list's bottom.
    OneRow,
    /// Opened by hand from that row, at the end of the state's rows.
    Opened,
}

/// The list with some of it folded to fit.
#[derive(Debug, Clone, PartialEq)]
pub struct StoreList {
    /// The state's rows, then the files' and the calls out's.
    pub rows: Vec<StoreRow>,
    pub state_rows: usize,
    pub file_rows: usize,
    pub sections: Sections,
    /// The cursor's row: the selected entry's, or the folded group's
    /// that holds it.
    pub cursor: Option<usize>,
}

/// How many foldings a list has: none; the files and calls out into one
/// row; the finished phases into another; the lanes the cursor isn't in;
/// and what the cursor's lane stored before its running step.
const FOLDS: usize = 5;

pub const SHELL_NOTE: &str = "shell commands can write files osi doesn't see";

/// What a row that stands for several entries has at its path's end,
/// after the path of the first.
const MERGED: char = '+';

/// The row that holds the files and the calls out.
pub const SECTIONS_PATH: &str = "files+";

/// The path of a file's row starts with it, and goes on with the file's
/// own.
const FILE_PATH: &str = "file:";

/// The path of a call out's row starts with it, and goes on with its
/// step's.
const CALL_PATH: &str = "call:";

/// A finished `write` or `edit` call of an agent.
#[derive(Debug, Clone, PartialEq)]
pub struct FileCall {
    pub target: String,
    pub edited: bool,
    pub at: String,
}

/// The files each agent step wrote or edited, by the step's path.
pub type FileCalls = BTreeMap<String, Vec<FileCall>>;

/// What the user has chosen on the Store.
#[derive(Debug, Clone, Copy, Default)]
pub struct StoreView<'a> {
    /// The entry the cursor is on, unless `follow` keeps it on the step
    /// that waits for a person, or else on the newest value.
    pub selected: Option<&'a str>,
    pub follow: bool,
    pub by_hand: Option<&'a GroupsByHand>,
    /// Only the entries whose key or value has this text are listed.
    pub search: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Nothing,
    Text(String),
    Json(Value),
    /// A call out: what was sent, and what came back.
    Call {
        request: Value,
        reply: Box<Body>,
    },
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
    /// The list as it is, then with more of it folded each time, for a
    /// screen that is short of rows.
    pub lists: Vec<StoreList>,
    pub values: usize,
    pub size: u64,
    /// The names of the files listed under Files.
    pub files: Vec<String>,
    pub files_in_all: usize,
    pub search: Option<String>,
    pub calls_out: usize,
    /// Whether the plan has a step that could call out.
    pub plan_calls_out: bool,
    pub following: bool,
    pub selected: Option<SelectedEntry>,
    /// The entry of the row that stands for several, when the cursor is
    /// on it. Only a list folded far enough has that row.
    pub merged_entry: Option<SelectedEntry>,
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
    /// It waits for a person, or what is in it does and nothing works.
    asks: bool,
    written: Option<String>,
    /// A value's own size; a group's is its entries'.
    size: u64,
    line: String,
    /// `3 of 10 written`, for a running loop named on its own row.
    progress: Option<String>,
    /// `+ 4 running · 3 waiting`.
    at_work: Option<String>,
    is_phase: bool,
    /// Folded because the screen is short of rows.
    folded_to_fit: bool,
    /// Holds what a search has matched.
    opened_by_search: bool,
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
    fn folds(&self) -> bool {
        matches!(
            self.kind,
            EntryKind::Group | EntryKind::Failed { holds: true, .. }
        ) || (self.kind == EntryKind::Decision && self.is_phase && !self.children.is_empty())
    }

    fn is_open(&self, by_hand: &GroupsByHand) -> bool {
        let by_itself = self.opened_by_search || (self.running && !self.folded_to_fit);
        !self.folds() || by_hand.get(&self.path).copied().unwrap_or(by_itself)
    }

    fn is_merged(&self) -> bool {
        self.path.ends_with(MERGED)
    }

    /// Several entries on one row.
    fn merged(name: String, children: Vec<Entry>) -> Entry {
        let first = children.first().map_or("", |c| c.path.as_str());
        Entry {
            path: format!("{first}{MERGED}"),
            name,
            kind: EntryKind::Group,
            running: false,
            asks: false,
            written: None,
            size: 0,
            line: String::new(),
            progress: None,
            at_work: None,
            is_phase: false,
            folded_to_fit: false,
            opened_by_search: false,
            children,
        }
    }

    fn has(&self, path: &str) -> bool {
        self.path == path || self.children.iter().any(|c| c.has(path))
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
            asks: false,
            written: node.and_then(|n| n.completed_at.clone()),
            size: value_size(value),
            line: value_line(value, false),
            progress: None,
            at_work: None,
            is_phase: false,
            folded_to_fit: false,
            opened_by_search: false,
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
            asks: row.status.kind == StatusKind::Asks,
            written: node.completed_at.clone().filter(|_| !running),
            size,
            line,
            progress: None,
            at_work: None,
            is_phase: false,
            folded_to_fit: false,
            opened_by_search: false,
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
            asks: row.status.kind == StatusKind::Asks,
            written: node.completed_at.clone().filter(|_| !running),
            size: value.map_or(0, value_size),
            line: match (error, node.branch.as_deref()) {
                (Some(error), _) => error_line(error),
                (None, Some(branch)) => format!("→ {branch}"),
                (None, None) => String::new(),
            },
            progress: None,
            at_work: None,
            is_phase: false,
            folded_to_fit: false,
            opened_by_search: false,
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
            asks: row.status.kind == StatusKind::Asks,
            written: None,
            size: 0,
            line: String::new(),
            progress: None,
            at_work: None,
            is_phase: false,
            folded_to_fit: false,
            opened_by_search: false,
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
                        asks: false,
                        written: node.completed_at.clone(),
                        size: value_size(value),
                        line: value_line(value, false),
                        progress: None,
                        at_work: None,
                        is_phase: false,
                        folded_to_fit: false,
                        opened_by_search: false,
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
        only.asks |= group.asks;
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
            asks: row.status.kind == StatusKind::Asks,
            written: None,
            size: 0,
            line: String::new(),
            progress: None,
            at_work: None,
            is_phase: false,
            folded_to_fit: false,
            opened_by_search: false,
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
            asks: false,
            written: None,
            size: value_size(value),
            line: value_line(value, false),
            progress: None,
            at_work: None,
            is_phase: false,
            folded_to_fit: false,
            opened_by_search: false,
            children: Vec::new(),
        })
        .collect();
    Some(Entry {
        path: "input".to_string(),
        name: "input".to_string(),
        kind: EntryKind::Group,
        running: false,
        asks: false,
        written: None,
        size: 0,
        line: String::new(),
        progress: None,
        at_work: None,
        is_phase: false,
        folded_to_fit: false,
        opened_by_search: false,
        children,
    })
}

fn row_of(entry: &Entry, depth: usize, by_hand: &GroupsByHand) -> StoreRow {
    let open = entry.is_open(by_hand);
    let folds = entry.folds();
    let sum = entry.sum();
    let mark = match entry.kind {
        EntryKind::Failed { handled, .. } => Mark::Failed { handled },
        _ if entry.asks => Mark::Asks,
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
        if !open && !entry.is_merged() {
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
        if !entry.is_open(by_hand) {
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

/// The entry whose row the one at `path` is on: itself, or the folded
/// group it is in.
fn holder<'e>(entries: &'e [Entry], path: &str, by_hand: &GroupsByHand) -> Option<&'e Entry> {
    let entry = entries.iter().find(|e| e.has(path))?;
    if entry.path == path || !entry.is_open(by_hand) {
        return Some(entry);
    }
    holder(&entry.children, path, by_hand).or(Some(entry))
}

/// The one row of the files and the calls out.
fn sections_row(open: bool) -> StoreRow {
    StoreRow {
        path: Some(SECTIONS_PATH.to_string()),
        depth: 0,
        name: "Files and Calls Out".to_string(),
        mark: if open { Mark::Opened } else { Mark::Folded },
        written: None,
        size: None,
        value: Vec::new(),
        open: Some(open),
    }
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
                _ if provider == "shell"
                    || crate::command_line::command_tool_program(&provider).is_some() =>
                {
                    crate::command_line::command_line(node.meta)
                }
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

/// The value at `path`, in a node or an output of a `use`.
fn value_at<'a>(path: &str, ctx: &TrackCtx<'a>) -> Option<&'a Value> {
    if let Some(name) = path.strip_prefix("input.") {
        return ctx.state?.get("input")?.get(name);
    }
    let own = ctx.flat.get(path).map(|n| n.value);
    own.filter(|v| !v.is_null()).or_else(|| {
        let (used, name) = path.rsplit_once(".value.")?;
        ctx.flat.get(used)?.value.get(name)
    })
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
    if entry.is_merged() {
        out.names = vec![entry.name.clone()];
        out.written = sum.written;
        out.holds = counted;
        return out;
    }
    if path == "input" {
        out.by = Some("the run's input".to_string());
        out.holds = counted;
        return out;
    }
    if let Some(name) = path.strip_prefix("input.") {
        out.by = Some("the run's input".to_string());
        if let Some(value) = value_at(path, ctx) {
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
        EntryKind::Running => {
            let what = if entry.asks {
                "waits for you"
            } else {
                "is running"
            };
            out.holds = format!("nothing yet: the step {what}");
            let header = ctx.header;
            let question = node.and_then(|node| {
                SelectedQuestion::new(path, node.meta, &header.waits, header.run_id.as_deref())
            });
            if let Some(question) = question {
                out.body = Body::Text(question.sentences().join("\n"));
            }
        }
        EntryKind::Group => {
            out.written = sum.written;
            out.holds = counted;
            // A loop's own record: its passes and why it stopped.
            if let (Some(RowKind::Loop), Some(value)) = (row.map(|r| r.kind), value) {
                out.body = body_of(value);
            }
        }
        EntryKind::Value | EntryKind::Decision => match value_at(path, ctx) {
            Some(value) => {
                out.holds = holds(value);
                out.body = body_of(value);
                out.reference = Some(match node {
                    Some(_) => format!("{{{{{path}.value}}}}"),
                    None => format!("{{{{{path}}}}}"),
                });
            }
            None => out.holds = "nothing yet".to_string(),
        },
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

/// The transcripts of the run's agents, each with its step's path.
pub fn agent_transcripts(flat: &BTreeMap<String, NodeMeta<'_>>) -> Vec<(String, String)> {
    let transcript = |node: &NodeMeta<'_>| {
        let of = |part: &str| node.meta.get(part)?.get("transcript")?.as_str();
        of("raw").or(of("live")).map(str::to_string)
    };
    flat.iter()
        .filter_map(|(path, node)| Some((path.clone(), transcript(node)?)))
        .collect()
}

/// A file the agents wrote, as they left it last.
struct WrittenFile {
    path: String,
    name: String,
    edited: bool,
    at: String,
    instant: chrono::DateTime<chrono::FixedOffset>,
    step: String,
}

/// The files the agents wrote or edited, the last one last. A file is
/// one row however often and from wherever it was written, with its last
/// write. A call whose time can't be read has no place among them and is
/// left out.
fn written_files(calls: &FileCalls, flat: &BTreeMap<String, NodeMeta<'_>>) -> Vec<WrittenFile> {
    let mut files: BTreeMap<String, WrittenFile> = BTreeMap::new();
    for (step, calls) in calls {
        let Some(node) = flat.get(step) else {
            continue;
        };
        // Steps and runs can share a transcript, which is only added to.
        let started = node.created_at.as_deref().and_then(parse_instant);
        let ended = node.completed_at.as_deref().and_then(parse_instant);
        let params = node.meta.get("params_rendered");
        let cwd = params
            .and_then(|p| p.get("cwd")?.as_str())
            .unwrap_or("")
            .trim_end_matches('/');
        for call in calls {
            let Some(instant) = parse_instant(&call.at) else {
                continue;
            };
            if started.is_some_and(|t| instant < t) || ended.is_some_and(|t| instant > t) {
                continue;
            }
            let within = call.target.strip_prefix(cwd);
            let name = within
                .and_then(|rest| rest.strip_prefix('/'))
                .filter(|_| !cwd.is_empty())
                .unwrap_or(&call.target);
            // Steps with another `cwd` can write the same file.
            let path = match name.starts_with('/') {
                true => name.to_string(),
                false => format!("{cwd}/{name}"),
            };
            let file = WrittenFile {
                path: format!("{FILE_PATH}{path}"),
                name: one_line(name),
                edited: call.edited,
                at: call.at.clone(),
                instant,
                step: step.clone(),
            };
            let known = files.get(&path);
            if known.is_none_or(|known| known.instant <= instant) {
                files.insert(path, file);
            }
        }
    }
    let mut files: Vec<WrittenFile> = files.into_values().collect();
    files.sort_by_key(|f| f.instant);
    files
}

/// `written by plan › write_plan`: the step without the loops and the
/// decisions it is in.
fn written_by_step(file: &WrittenFile, ctx: &TrackCtx<'_>) -> String {
    let mut within = file.step.as_str();
    let mut names = names_of(within, ctx);
    let mut at = names.len();
    while let Some((outer, _)) = within.rsplit_once('.') {
        at = at.saturating_sub(1);
        let is_unnamed = ctx.positions.get(outer).is_some_and(|&at| {
            matches!(
                ctx.unfolded_rows[at].kind,
                RowKind::If | RowKind::Loop | RowKind::Dynamic
            )
        });
        // The phase is named whatever its kind.
        if is_unnamed && at > 1 {
            names.remove(at - 1);
        }
        within = outer;
    }
    let verb = if file.edited { "edited" } else { "written" };
    format!("{verb} by {}", names.join(" › "))
}

fn file_row(file: &WrittenFile, ctx: &TrackCtx<'_>) -> StoreRow {
    StoreRow {
        path: Some(file.path.clone()),
        depth: 0,
        name: file.name.clone(),
        mark: Mark::File,
        written: Some(file.at.clone()),
        size: None,
        value: vec![(Tone::Value, written_by_step(file, ctx))],
        open: None,
    }
}

fn select_file(file: &WrittenFile, ctx: &TrackCtx<'_>) -> SelectedEntry {
    let row = ctx.positions.get(file.step.as_str());
    let row = row.map(|&at| &ctx.unfolded_rows[at]);
    let by = row.zip(ctx.flat.get(&file.step));
    SelectedEntry {
        by: by.map(|(row, node)| written_by(row, node, ctx)),
        written: Some(file.at.clone()),
        holds: format!("a file {}", written_by_step(file, ctx)),
        ..blank(&file.path, vec![file.name.clone()])
    }
}

fn blank(path: &str, names: Vec<String>) -> SelectedEntry {
    SelectedEntry {
        path: path.to_string(),
        names,
        by: None,
        written: None,
        took_s: None,
        failed: false,
        holds: String::new(),
        reference: None,
        only_in_expressions: false,
        usable_after: None,
        body: Body::Nothing,
    }
}

/// The method and address of a call out, as far as the state has them.
fn call_name(row: &Row, node: &NodeMeta<'_>, provider: &str, ctx: &TrackCtx<'_>) -> String {
    let of = |part: &str, key: &str| node.meta.get(part)?.get(key)?.as_str();
    let either = |key: &str| of("raw", key).or(of("params_rendered", key));
    let mode = either("mode").unwrap_or("query");
    let name = match provider {
        "http" => of("params_rendered", "url")
            .and_then(|url| crate::plan::format_http_call(of("params_rendered", "method"), url))
            .or_else(|| {
                let found = ctx.plan.match_path(&row.path)?;
                found.entries.iter().find_map(|e| e.http_call.clone())
            }),
        "mcp" => either("server")
            .map(|server| [Some(server), either("tool")])
            .map(|parts| parts.into_iter().flatten().collect::<Vec<_>>().join(" › ")),
        "surrealdb" => {
            let host = either("url").and_then(crate::plan::parse_http_address);
            let mut address = host.map(|h| h.trim_end_matches("/rpc").trim_end_matches('/').into());
            for part in [either("namespace"), either("database")]
                .into_iter()
                .flatten()
            {
                address = Some(address.map_or(part.to_string(), |a: String| format!("{a}/{part}")));
            }
            address.map(|address| format!("{mode} {address}"))
        }
        // The state has the file of a database, and never the address of a server.
        "sql" => of("params_rendered", "kind").map(|kind| {
            let file = of("params_rendered", "path").map(|path| format!(" {path}"));
            format!("{mode} {kind}{}", file.unwrap_or_default())
        }),
        _ => None,
    };
    one_line(&name.unwrap_or_else(|| match provider {
        "http" | "mcp" => format!("{provider} {}", row.label),
        _ => format!("{mode} {provider}"),
    }))
}

/// `200`, or `✓` for a call that has no status.
fn call_status(row: &Row, node: &NodeMeta<'_>) -> Option<String> {
    match node.meta.get("status_code").and_then(Value::as_u64) {
        Some(code) => Some(code.to_string()),
        None if Builder::is_failed(row) || is_live(row.status.kind) => None,
        None => Some("✓".to_string()),
    }
}

fn call_row(row: &Row, node: &NodeMeta<'_>, provider: &str, ctx: &TrackCtx<'_>) -> StoreRow {
    let failed = Builder::is_failed(row);
    let running = is_live(row.status.kind);
    let reply = Some(node.value).filter(|v| !v.is_null() && !failed && !running);
    let says = match (failed, running) {
        (true, _) => Some(error_line(node.error.as_deref().unwrap_or("failed"))),
        (_, true) => Some("no reply yet".to_string()),
        _ => reply.map(|v| value_line(v, false)),
    };
    let tone = match (failed, running) {
        (true, _) => Tone::Failed,
        (_, true) => Tone::Running,
        _ => Tone::Value,
    };
    let parts: Vec<String> = call_status(row, node).into_iter().chain(says).collect();
    StoreRow {
        path: Some(format!("{CALL_PATH}{}", row.path)),
        depth: 0,
        name: call_name(row, node, provider, ctx),
        mark: match (failed, running) {
            (true, _) => Mark::Failed {
                handled: row.status.kind == StatusKind::FailedHandled,
            },
            (_, true) => Mark::Running,
            _ => Mark::Stored,
        },
        written: node.completed_at.clone().filter(|_| !running),
        size: reply.map(value_size),
        value: vec![(tone, parts.join(" · "))],
        open: None,
    }
}

/// A call out whole. `stored` is what its step has stored.
fn select_call(
    path: &str,
    row: &Row,
    node: &NodeMeta<'_>,
    stored: Option<SelectedEntry>,
    ctx: &TrackCtx<'_>,
) -> SelectedEntry {
    let failed = Builder::is_failed(row);
    let running = is_live(row.status.kind);
    let holds = match (failed, running) {
        (true, _) => "nothing: the call failed".to_string(),
        (_, true) => "nothing yet: the call is running".to_string(),
        _ => holds(node.value),
    };
    let status = call_status(row, node).filter(|s| s != "✓");
    let parts: Vec<String> = status.into_iter().chain([holds]).collect();
    let reply = match failed {
        true => Body::Text(error_text(node.error.as_deref().unwrap_or("failed"))),
        false => body_of(node.value),
    };
    SelectedEntry {
        path: path.to_string(),
        by: Some(written_by(row, node, ctx)),
        written: node.completed_at.clone().filter(|_| !running),
        took_s: row.duration_s.filter(|_| !running),
        failed,
        holds: parts.join(" · "),
        body: Body::Call {
            request: node
                .meta
                .get("params_rendered")
                .cloned()
                .unwrap_or_default(),
            reply: Box::new(reply),
        },
        ..stored.unwrap_or_else(|| blank(path, names_of(&row.path, ctx)))
    }
}

/// Whether `text` has `needle`, which is in lower case, in any case.
fn has_text(text: &str, needle: &str) -> bool {
    if text.is_ascii() {
        let (text, needle) = (text.as_bytes(), needle.as_bytes());
        return text
            .windows(needle.len().max(1))
            .any(|part| part.eq_ignore_ascii_case(needle));
    }
    text.to_lowercase().contains(needle)
}

fn value_has(value: &Value, needle: &str) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => has_text(text, needle),
        Value::Array(items) => items.iter().any(|v| value_has(v, needle)),
        Value::Object(map) => map
            .iter()
            .any(|(key, v)| has_text(key, needle) || value_has(v, needle)),
        other => has_text(&other.to_string(), needle),
    }
}

/// The entries whose key or value has `needle`, in the groups they are
/// in. A group whose own key has it is kept whole when nothing in it has.
fn matching(entries: &[Entry], needle: &str, ctx: &TrackCtx<'_>) -> Vec<Entry> {
    let mut kept = Vec::new();
    for entry in entries {
        let inside = matching(&entry.children, needle, ctx);
        let error = ctx.flat.get(&entry.path).and_then(|n| n.error.as_deref());
        let itself = has_text(&entry.name, needle)
            || match entry.kind {
                EntryKind::Failed { .. } => error.is_some_and(|e| has_text(e, needle)),
                EntryKind::Group | EntryKind::Running => false,
                _ => value_at(&entry.path, ctx).is_some_and(|v| value_has(v, needle)),
            };
        if inside.is_empty() && !itself {
            continue;
        }
        let mut entry = entry.clone();
        if !inside.is_empty() {
            entry.children = inside;
            entry.at_work = None;
            entry.progress = None;
            entry.opened_by_search = true;
        }
        kept.push(entry);
    }
    kept
}

/// The finished phases next to each other as one row, with the run's
/// input. Those after the last running one stay when none is running,
/// so that the list has the phase the run is at.
fn merge_finished_phases(entries: Vec<Entry>, by_hand: &GroupsByHand) -> Vec<Entry> {
    let at_last = !entries.iter().any(|e| e.running);
    let last = entries.len().saturating_sub(1);
    let mut out: Vec<Entry> = Vec::new();
    let mut finished: Vec<Entry> = Vec::new();
    let is_opened = |e: &Entry| by_hand.get(&e.path) == Some(&true);
    let is_decision = |e: &Entry| e.kind == EntryKind::Decision && e.children.is_empty();
    let merge = |finished: &mut Vec<Entry>, out: &mut Vec<Entry>| {
        let has_input = finished.first().is_some_and(|e| e.path == "input");
        let decisions = finished.iter().filter(|e| is_decision(e)).count();
        let phases = finished.len() - decisions - usize::from(has_input);
        if finished.len() < 2 || phases == 0 {
            out.append(finished);
            return;
        }
        let lead = if has_input { "input + " } else { "" };
        let name = format!("{lead}{}", plural(phases, "finished phase"));
        out.push(Entry::merged(name, std::mem::take(finished)));
    };
    for (i, entry) in entries.into_iter().enumerate() {
        if entry.running || is_opened(&entry) || (at_last && i == last) {
            merge(&mut finished, &mut out);
            out.push(entry);
        } else {
            finished.push(entry);
        }
    }
    merge(&mut finished, &mut out);
    out
}

/// Folds the running phases' lanes that don't hold the entry at `path`.
fn fold_other_lanes(entries: &mut [Entry], path: &str) {
    for phase in entries.iter_mut().filter(|e| e.running) {
        for lane in phase.children.iter_mut() {
            lane.folded_to_fit = !lane.has(path);
        }
    }
}

/// What the lane of the entry at `path` stored before its running step
/// as one row.
fn merge_earlier_steps(entries: &mut [Entry], path: &str, by_hand: &GroupsByHand) {
    for phase in entries.iter_mut().filter(|e| e.running) {
        let lane = phase.children.iter_mut().find(|l| l.has(path));
        let Some(lane) = lane.filter(|l| l.running && l.kind == EntryKind::Group) else {
            continue;
        };
        let last = lane.children.len().saturating_sub(1);
        let at = lane.children.iter().position(|c| c.running).unwrap_or(last);
        let earlier = &lane.children[..at];
        let is_one_row = at == 0 || (at == 1 && earlier[0].children.is_empty());
        if is_one_row || earlier.iter().any(|e| by_hand.contains_key(&e.path)) {
            continue;
        }
        let names: Vec<&str> = earlier.iter().map(|e| e.name.as_str()).collect();
        let name = names.join(", ");
        let earlier: Vec<Entry> = lane.children.drain(..at).collect();
        lane.children.insert(0, Entry::merged(name, earlier));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_data_store(
    rows: &[Row],
    header: &crate::render::Header,
    flat: &BTreeMap<String, NodeMeta<'_>>,
    plan: &crate::plan::PlanTree,
    model: &crate::model::RunModel,
    state: Option<&Value>,
    now: &str,
    file_calls: &FileCalls,
    view: StoreView<'_>,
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
    for entry in &mut entries {
        entry.is_phase = true;
    }
    let ctx = &builder.ctx;
    let running = header.status.is_going();
    let sums: Vec<Sum> = entries.iter().map(Entry::sum).collect();
    let needle = view.search.map(str::to_lowercase).filter(|s| !s.is_empty());
    let mut files = written_files(file_calls, flat);
    let files_in_all = files.len();
    let calls = rows.iter().filter_map(|row| {
        let node = flat.get(&row.path)?;
        let provider = node.meta.get("provider").and_then(Value::as_str);
        let provider = provider.filter(|p| calls_out(Some(p)))?;
        Some((row, node, call_row(row, node, provider, ctx)))
    });
    let mut calls: Vec<(&Row, &NodeMeta<'_>, StoreRow)> = calls.collect();
    let calls_in_all = calls.len();
    // A call's step may be one its `use` has no value of.
    let stored = match view.selected.and_then(|p| p.strip_prefix(CALL_PATH)) {
        Some(step) => find(&entries, step).map(|e| select(e, ctx)),
        None => None,
    };
    if let Some(needle) = &needle {
        entries = matching(&entries, needle, ctx);
        files.retain(|f| has_text(&f.name, needle) || has_text(&written_by_step(f, ctx), needle));
        calls.retain(|(row, node, shown)| {
            has_text(&shown.name, needle)
                || has_text(&row.label, needle)
                || value_has(node.value, needle)
                || node.error.as_deref().is_some_and(|e| has_text(e, needle))
        });
    }
    let file_rows: Vec<StoreRow> = files.iter().map(|f| file_row(f, ctx)).collect();
    let section_rows: Vec<StoreRow> = file_rows
        .iter()
        .chain(calls.iter().map(|(_, _, row)| row))
        .cloned()
        .collect();
    let is_section_row = |path: &str| section_rows.iter().any(|r| r.path.as_deref() == Some(path));
    let newest = || {
        let newest = entries.iter().filter_map(Entry::newest).reduce(newer);
        let first = || section_rows.first().and_then(|r| r.path.clone());
        newest
            .or(entries.first())
            .map(|e| e.path.clone())
            .or_else(first)
    };
    // A path no row of the whole list has: a merged row's is that of
    // the first entry in it, and a mark.
    let nothing_found = needle.is_some() && entries.is_empty() && section_rows.is_empty();
    let chosen = view.selected.filter(|_| !view.follow).and_then(|path| {
        if is_section_row(path) || (path == SECTIONS_PATH && !nothing_found) {
            return Some(path);
        }
        let path = path.trim_end_matches(MERGED);
        match needle {
            Some(_) => Some(path).filter(|p| find(&entries, p).is_some()),
            None => nearest_outward(path, |p| find(&entries, p).is_some()),
        }
    });
    let asks = || {
        let asks = header.waits.oldest()?;
        nearest_outward(asks, |p| find(&entries, p).is_some())
    };
    let chosen = chosen.or_else(asks).map(str::to_string).or_else(newest);
    let nothing_by_hand = GroupsByHand::new();
    let by_hand = view.by_hand.unwrap_or(&nothing_by_hand);
    // The row of a merged group, when it is the one selected.
    let merged = view
        .selected
        .filter(|p| !view.follow && p.ends_with(MERGED) && *p != SECTIONS_PATH);
    let mut merged_entry: Option<SelectedEntry> = None;
    let mut lists = Vec::new();
    for fold in 0..FOLDS {
        let mut entries = entries.clone();
        let at = chosen.as_deref().unwrap_or("");
        if needle.is_none() {
            if fold >= 2 && running {
                entries = merge_finished_phases(entries, by_hand);
            }
            if fold >= 3 {
                fold_other_lanes(&mut entries, at);
            }
            if fold >= 4 {
                merge_earlier_steps(&mut entries, at, by_hand);
            }
        }
        let mut rows = Vec::new();
        push_rows(&entries, 0, by_hand, &mut rows);
        let state_rows = rows.len();
        let sections = match (fold, by_hand.get(SECTIONS_PATH)) {
            (0, _) => Sections::Apart,
            (_, Some(true)) => Sections::Opened,
            _ => Sections::OneRow,
        };
        if sections != Sections::Apart {
            rows.push(sections_row(sections == Sections::Opened));
        }
        if sections == Sections::Opened {
            let deeper = |row: &StoreRow| StoreRow {
                depth: 1,
                ..row.clone()
            };
            let (files, calls) = section_rows.split_at(file_rows.len());
            rows.extend(files.iter().map(deeper));
            rows.push(StoreRow {
                path: None,
                name: SHELL_NOTE.to_string(),
                ..deeper(&sections_row(false))
            });
            rows.extend(calls.iter().map(deeper));
        } else if sections == Sections::Apart {
            rows.extend(section_rows.iter().cloned());
        }
        let row_at = |path: &str| rows.iter().position(|r| r.path.as_deref() == Some(path));
        let merged = merged.filter(|p| find(&entries, p).is_some());
        if let (Some(path), None) = (merged, &merged_entry) {
            merged_entry = find(&entries, path).map(|e| select(e, ctx));
        }
        let cursor = merged.or(chosen.as_deref()).and_then(|path| {
            row_at(path)
                .or_else(|| row_at(&holder(&entries, path, by_hand)?.path))
                .or_else(|| row_at(SECTIONS_PATH))
                .or_else(|| rows.len().checked_sub(1))
        });
        lists.push(StoreList {
            state_rows,
            file_rows: file_rows.len(),
            sections,
            cursor,
            rows,
        });
    }
    let entry = chosen.as_deref().and_then(|path| find(&entries, path));
    let file = files.iter().find(|f| Some(&f.path) == chosen.as_ref());
    let call = calls.iter().find(|(_, _, r)| r.path == chosen);
    let selected = match (entry, file, call) {
        (Some(entry), ..) => Some(select(entry, ctx)),
        (_, Some(file), _) => Some(select_file(file, ctx)),
        (_, _, Some((row, node, shown))) => {
            let path = shown.path.as_deref().unwrap_or("");
            Some(select_call(path, row, node, stored, ctx))
        }
        _ => chosen.as_deref().map(|path| SelectedEntry {
            holds: format!(
                "{} · {}",
                plural(files.len(), "file"),
                plural(calls.len(), "call")
            ),
            ..blank(path, vec!["Files and Calls Out".to_string()])
        }),
    };
    let step_path = entry
        .filter(|e| e.kind != EntryKind::Group)
        .map(|e| e.path.as_str())
        .or(file.map(|f| f.step.as_str()))
        .or(call.map(|(row, ..)| row.path.as_str()));
    let step = step_path
        .and_then(|path| rows.iter().find(|r| r.path == path))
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
    let run_start = header.run_start_ts.as_deref();
    DataStoreScreen {
        lists,
        values: sums.iter().map(|s| s.values).sum(),
        size: sums.iter().map(|s| s.size).sum(),
        files: files.iter().map(|f| f.name.clone()).collect(),
        files_in_all,
        search: view.search.map(str::to_string).filter(|s| !s.is_empty()),
        calls_out: calls_in_all,
        plan_calls_out: plan.all_paths().iter().any(|path| {
            plan.match_path(path)
                .is_some_and(|m| m.entries.iter().any(|e| calls_out(e.provider.as_deref())))
        }),
        following: view.follow && running,
        selected,
        merged_entry,
        step,
        last_finished: crate::screens::last_finished_row(rows, flat, plan, model, state, run_start),
        head: crate::screens::build_run_head(run_start, header, rows, flat),
    }
}

impl DataStoreScreen {
    /// The list with `fold` of its foldings, the last one there is when
    /// it has fewer.
    pub fn list(&self, fold: usize) -> Option<&StoreList> {
        self.lists.get(fold).or(self.lists.last())
    }

    /// The entry the cursor's row in `list` stands for.
    pub fn entry(&self, list: &StoreList) -> Option<&SelectedEntry> {
        let row = list.cursor.and_then(|at| list.rows.get(at));
        let merged = self
            .merged_entry
            .as_ref()
            .filter(|e| row.is_some_and(|r| r.path.as_ref() == Some(&e.path)));
        merged.or(self.selected.as_ref())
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
    use electricity_platform::test_support::{assert_grows_at_most, computing_time};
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
        let by_hand = by_hand.iter().map(|(p, o)| (p.to_string(), *o)).collect();
        let view = StoreView {
            selected,
            follow: selected.is_none(),
            by_hand: Some(&by_hand),
            search: None,
        };
        screen_of(plan, state, now, &FileCalls::new(), view)
    }

    fn screen_of(
        plan: &crate::plan::PlanTree,
        state: &Value,
        now: &str,
        file_calls: &FileCalls,
        view: StoreView<'_>,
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
        build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &flatten_state(state),
            plan,
            &model,
            Some(state),
            now,
            file_calls,
            view,
        )
    }

    fn text(screen: &DataStoreScreen) -> Vec<String> {
        list_text(&screen.lists[0])
    }

    fn list_text(list: &StoreList) -> Vec<String> {
        let row = |(i, r): (usize, &StoreRow)| {
            let mark = match r.mark {
                Mark::Stored | Mark::File => ' ',
                Mark::Running => '●',
                Mark::Asks => '?',
                Mark::Failed { .. } => '✗',
                Mark::Decision => '◆',
                Mark::Folded => '▹',
                Mark::Opened => '▾',
            };
            let cursor = if list.cursor == Some(i) { '❯' } else { ' ' };
            let value: String = r.value.iter().map(|(_, t)| t.as_str()).collect();
            let size = r.size.map(format_bytes).unwrap_or_default();
            let indent = "  ".repeat(r.depth);
            format!("{cursor}{indent}{mark} {} | {size} | {value}", r.name)
        };
        list.rows.iter().enumerate().map(row).collect()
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
        assert_eq!(shown.lists[0].rows[at + 4].path, None);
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
        assert_eq!(
            shown.lists[0].rows[shown.lists[0].cursor.unwrap()].name,
            "fix"
        );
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

    fn at(second: u32) -> String {
        format!("2026-12-22T01:47:{second:02}.000000+00:00")
    }

    fn file_call(target: &str, edited: bool, second: u32) -> FileCall {
        FileCall {
            target: target.to_string(),
            edited,
            at: at(second),
        }
    }

    /// Two passes of a loop, each an agent in its own directory.
    fn two_agents() -> (crate::plan::PlanTree, Value) {
        let doc = "name: d\neffects:\n  - type: loop\n    name: repos\n    each: {in: input.repos, as: repo}\n    body:\n      - {type: tool, name: edit, provider: claude, params: {prompt: hi}}\n";
        let agent = |cwd: &str| {
            json!({"value": "ok", "meta": {
                "created_at": at(10),
                "completed_at": at(40),
                "params_rendered": {"cwd": cwd},
            }})
        };
        let state = json!({"prime": {"value": true, "meta": done(), "repos": {
            "value": true,
            "meta": done(),
            "iter_0": {"edit": agent("/w/a/")},
            "iter_1": {"edit": agent("/w/b")},
        }}});
        (plan_of(&[("d.yml", doc)]), state)
    }

    #[test]
    fn a_file_is_one_row_with_its_last_write_and_the_step_that_made_it() {
        let (plan, state) = two_agents();
        let calls = FileCalls::from([
            (
                "prime.repos.iter_0.edit".to_string(),
                vec![
                    file_call("/w/a/notes.md", false, 12),
                    file_call("/w/a/src/a.rs", true, 14),
                    // The second pass writes it too, from its own `cwd`.
                    file_call("/etc/hosts", false, 16),
                    file_call("/w/a/notes.md", true, 30),
                    // A transcript several steps share has their calls too.
                    file_call("/w/a/earlier.md", false, 5),
                    file_call("/w/a/later.md", false, 50),
                ],
            ),
            (
                "prime.repos.iter_1.edit".to_string(),
                vec![
                    file_call("/w/b/notes.md", false, 20),
                    file_call("/etc/hosts", true, 21),
                ],
            ),
            (
                "prime.gone".to_string(),
                vec![file_call("/w/a/x", false, 20)],
            ),
        ]);
        let view = StoreView {
            selected: Some("file:/w/a/notes.md"),
            ..Default::default()
        };
        let shown = screen_of(&plan, &state, TIME, &calls, view);
        let list = &shown.lists[0];
        assert_eq!((list.sections, list.file_rows), (Sections::Apart, 4));
        assert_eq!(
            list_text(list)[list.state_rows..],
            [
                "   src/a.rs |  | edited by repos › pass 1 › edit",
                "   notes.md |  | written by repos › pass 2 › edit",
                "   /etc/hosts |  | edited by repos › pass 2 › edit",
                "❯  notes.md |  | edited by repos › pass 1 › edit",
            ]
        );
        assert_eq!(shown.files_in_all, 4);
        let entry = shown.selected.unwrap();
        assert_eq!(entry.names, ["notes.md"]);
        assert_eq!(entry.written, Some(at(30)));
        assert_eq!(entry.holds, "a file edited by repos › pass 1 › edit");
        assert_eq!((entry.reference, entry.body), (None, Body::Nothing));
        assert_eq!(shown.step.unwrap().path, "prime.repos.iter_0.edit");
    }

    #[test]
    fn a_write_whose_time_cannot_be_read_is_left_out() {
        let (plan, state) = two_agents();
        let untimed = |target: &str, at: &str| FileCall {
            at: at.to_string(),
            ..file_call(target, true, 0)
        };
        let calls = FileCalls::from([(
            "prime.repos.iter_0.edit".to_string(),
            vec![
                file_call("/w/a/late.md", false, 30),
                untimed("/w/a/untimed.md", "yesterday"),
                file_call("/w/a/early.md", false, 20),
                untimed("/w/a/late.md", ""),
            ],
        )]);
        let shown = screen_of(&plan, &state, TIME, &calls, StoreView::default());
        assert_eq!(shown.files, ["early.md", "late.md"]);
        let list = &shown.lists[0];
        assert_eq!(list.rows[list.state_rows + 1].written, Some(at(30)));
    }

    /// A finished run of one call to each kind of provider, a failed one
    /// and one that never left the machine.
    fn calls_out_run() -> (crate::plan::PlanTree, Value) {
        let steps = [
            ("get", "http", "url: \"https://api.example.com/v1/items\""),
            ("ask", "mcp", "server: docs, tool: find"),
            ("save", "surrealdb", "mode: query"),
            ("count", "postgres", "mode: query"),
            ("due", "sql", "kind: sqlite, path: shop.db"),
            ("post", "http", "url: \"https://api.example.com/v1/jobs\""),
            ("local", "shell", "command: \"true\""),
        ];
        let mut doc = "name: d\neffects:\n".to_string();
        for (name, provider, params) in steps {
            doc.push_str(&format!(
                "  - {{name: {name}, type: tool, provider: {provider}, params: {{{params}}}}}\n"
            ));
        }
        let mut second = 0;
        let mut call = |provider: &str, params: Value, value: Value| {
            second += 1;
            json!({"value": value, "meta": {
                "created_at": at(second), "completed_at": at(second),
                "provider": provider, "params_rendered": params,
            }})
        };
        let mut get = call(
            "http",
            json!({"method": "get", "url": "https://api.example.com/v1/items"}),
            json!({"items": [1, 2]}),
        );
        get["meta"]["status_code"] = json!(200);
        let db = json!({
            "mode": "query", "url": "wss://db.example.com/rpc",
            "namespace": "shop", "database": "orders",
        });
        let ask = call(
            "mcp",
            json!({"server": "docs", "tool": "find"}),
            json!("found"),
        );
        let save = call("surrealdb", db, json!([]));
        let count = call("postgres", json!({"mode": "query"}), json!(7));
        let due = call(
            "sql",
            json!({"kind": "sqlite", "path": "shop.db"}),
            json!([]),
        );
        let mut post = call(
            "http",
            json!({"method": "post", "url": "https://api.example.com/v1/jobs"}),
            Value::Null,
        );
        post["meta"]["status_code"] = json!(503);
        post["meta"]["error"] = json!("HTTP 503: try later");
        let state = json!({"prime": {
            "value": false,
            "meta": failed("prime.post failed"),
            "get": get,
            "ask": ask,
            "save": save,
            "count": count,
            "due": due,
            "post": post,
            "local": call("shell", json!({"command": "true"}), json!("ok")),
        }});
        (plan_of(&[("d.yml", &doc)]), state)
    }

    #[test]
    fn a_value_of_a_command_tool_names_the_command_line_that_wrote_it() {
        let doc = "name: d\neffects:\n  - {name: log, type: tool, provider: ripgrep, params: {args: [TODO, src]}}\n";
        let state = json!({"prime": {"value": "src/a.rs", "meta": {"created_at": at(1), "completed_at": at(1)},
            "log": {"value": "src/a.rs", "meta": {
                "created_at": at(1), "completed_at": at(1), "provider": "ripgrep",
                "params_rendered": {"args": ["TODO", "src"]}, "binary": "/usr/local/bin/rg",
            }},
        }});
        let plan = plan_of(&[("d.yml", doc)]);
        let shown = screen(&plan, &state, TIME, Some("prime.log"), &[]);
        let entry = shown.selected.unwrap();
        assert_eq!(entry.by.as_deref(), Some("ripgrep · rg TODO src"));
    }

    #[test]
    fn a_call_out_is_named_by_its_address_and_says_what_came_back() {
        let (plan, state) = calls_out_run();
        let shown = screen(&plan, &state, TIME, Some("call:prime.get"), &[]);
        let list = &shown.lists[0];
        assert_eq!(
            list_text(list)[list.state_rows..],
            [
                "❯  GET api.example.com/v1/items | 17 B | 200 · items 2 items",
                "   docs › find | 5 B | ✓ · found",
                "   query db.example.com/shop/orders | 2 B | ✓ · 0 items",
                "   query postgres | 1 B | ✓ · 7",
                "   query sqlite shop.db | 2 B | ✓ · 0 items",
                " ✗ POST api.example.com/v1/jobs |  | 503 · HTTP 503: try later",
            ]
        );
        assert_eq!((shown.calls_out, shown.plan_calls_out), (6, true));
        let entry = shown.selected.unwrap();
        assert_eq!(entry.reference.as_deref(), Some("{{prime.get.value}}"));
        let Body::Call { request, reply } = entry.body else {
            panic!("{:?}", entry.body);
        };
        assert_eq!(request["url"], "https://api.example.com/v1/items");
        assert_eq!(*reply, Body::Json(json!({"items": [1, 2]})));
        assert_eq!(shown.step.unwrap().path, "prime.get");
    }

    #[test]
    fn a_failed_call_out_has_its_error_for_a_reply() {
        let (plan, state) = calls_out_run();
        let shown = screen(&plan, &state, TIME, Some("call:prime.post"), &[]);
        let entry = shown.selected.unwrap();
        assert!(entry.failed);
        assert_eq!(entry.holds, "503 · nothing: the call failed");
        let Body::Call { request, reply } = entry.body else {
            panic!("{:?}", entry.body);
        };
        assert_eq!(request["method"], "post");
        assert_eq!(*reply, Body::Text("HTTP 503: try later".to_string()));
    }

    #[test]
    fn a_running_call_out_has_no_reply_yet() {
        let (plan, mut state) = calls_out_run();
        state["prime"]["meta"] = json!({"created_at": at(1), "completed_at": null});
        state["prime"]["post"] = json!({"value": null, "meta": {
            "created_at": at(5), "completed_at": null, "provider": "http",
            "params_rendered": {"method": "post", "url": "https://api.example.com/v1/jobs"},
        }});
        let shown = screen(&plan, &state, &at(9), Some("call:prime.post"), &[]);
        let list = &shown.lists[0];
        assert_eq!(
            list_text(list).last().unwrap(),
            "❯● POST api.example.com/v1/jobs |  | no reply yet"
        );
        assert_eq!(list.rows.last().unwrap().written, None);
        assert_eq!(shown.calls_out, 6);
        let entry = shown.selected.unwrap();
        assert_eq!(entry.holds, "nothing yet: the call is running");
        assert_eq!((entry.written, entry.took_s), (None, None));
        let Body::Call { request, reply } = entry.body else {
            panic!("{:?}", entry.body);
        };
        assert_eq!(request["method"], "post");
        assert_eq!(*reply, Body::Nothing);
    }

    #[test]
    fn a_call_out_with_no_address_is_named_by_its_step() {
        // Neither the plan nor the state has what the step calls.
        let plan = plan_of(&[("d.yml", "name: d\neffects: []\n")]);
        let (_, mut state) = calls_out_run();
        for step in ["get", "ask", "save"] {
            state["prime"][step]["meta"]["params_rendered"] = Value::Null;
        }
        let shown = screen(&plan, &state, TIME, None, &[]);
        let list = &shown.lists[0];
        let names = list.rows[list.state_rows..].iter().map(|r| r.name.as_str());
        assert_eq!(
            names.take(3).collect::<Vec<_>>(),
            ["http get", "mcp ask", "query surrealdb"]
        );
    }

    #[test]
    fn a_list_short_of_rows_folds_one_part_after_another() {
        let plan = lanes_plan();
        for engine in ["cof", "electricity"] {
            let (state, now) = lanes_state(engine, "build");
            let shown = screen(&plan, &state, &now, None, &[]);
            let lists: Vec<Vec<String>> = shown.lists.iter().map(list_text).collect();
            let sections: Vec<Sections> = shown.lists.iter().map(|l| l.sections).collect();
            assert_eq!(
                sections,
                [
                    Sections::Apart,
                    Sections::OneRow,
                    Sections::OneRow,
                    Sections::OneRow,
                    Sections::OneRow
                ]
            );
            // The two sections.
            let (row, rest) = lists[1].split_last().unwrap();
            assert_eq!(rest, lists[0]);
            assert_eq!(row, " ▹ Files and Calls Out |  | ");
            // The finished phases.
            assert_eq!(
                lists[2][0],
                " ▹ input + 3 finished phases | 1.1 kB | 11 values"
            );
            assert_eq!(lists[2][1..], lists[1][6..]);
            // The lane the cursor isn't in.
            let lane = lists[2].iter().position(|r| r.contains("● repo-b"));
            let lane = lane.unwrap();
            assert_eq!(lists[3][..lane], lists[2][..lane]);
            assert_eq!(
                lists[3][lane..],
                [
                    "   ● repo-b | 2.2 kB | 4 values · plan_files, clean_first, edit_files",
                    " ▹ Files and Calls Out |  | ",
                ]
            );
            // What the cursor's lane stored before its running step.
            assert_eq!(lists[4][..3], lists[3][..3]);
            assert_eq!(
                lists[4][3],
                "     ▹ plan_files, clean_first | 1.1 kB | 3 values"
            );
            assert_eq!(lists[4][4..], lists[3][6..]);
            let cursor = |list: &Vec<String>| list.iter().find(|r| r.starts_with('❯')).cloned();
            for list in &lists {
                assert_eq!(cursor(list), cursor(&lists[0]));
                assert!(cursor(list).unwrap().contains("src/orders/mapper.cs"));
            }
        }
    }

    #[test]
    fn a_group_opened_by_hand_is_not_merged_away() {
        let (state, now) = lanes_state("cof", "build");
        let by_hand = [("prime.setup", true), ("files+", true)];
        let shown = screen(&lanes_plan(), &state, &now, None, &by_hand);
        let list = &shown.lists[2];
        let rows = list_text(list);
        assert_eq!(rows[0], " ▹ input + 2 finished phases | 993 B | 8 values");
        assert!(rows[1].starts_with(" ▾ setup"), "{rows:#?}");
        assert_eq!(list.sections, Sections::Opened);
        assert_eq!(rows[list.state_rows], " ▾ Files and Calls Out |  | ");
        assert_eq!(rows.len(), list.state_rows + 2);
        assert_eq!(list.rows.last().unwrap().name, SHELL_NOTE);
    }

    #[test]
    fn a_merged_row_says_what_it_stands_for_while_the_cursor_is_on_it() {
        let (state, now) = lanes_state("cof", "build");
        let shown = screen(&lanes_plan(), &state, &now, Some("input+"), &[]);
        let list = &shown.lists[2];
        assert_eq!(list.cursor, Some(0));
        let entry = shown.entry(list).unwrap();
        assert_eq!(entry.names, ["input + 3 finished phases"]);
        // With nothing folded the cursor is on the first of them.
        let whole = &shown.lists[0];
        assert_eq!(whole.cursor, Some(0));
        assert_eq!(shown.entry(whole).unwrap().path, "input");
    }

    fn search<'a>(text: &'a str) -> StoreView<'a> {
        StoreView {
            follow: true,
            search: Some(text),
            ..Default::default()
        }
    }

    #[test]
    fn a_search_lists_the_entries_whose_key_or_value_has_the_text() {
        let (state, now) = lanes_state("cof", "build");
        let plan = lanes_plan();
        let find = |text| screen_of(&plan, &state, &now, &FileCalls::new(), search(text));
        let shown = find("MAPPER to");
        let rows = text(&shown);
        assert_eq!(
            rows,
            [
                " ● build | 479 B | 1 value",
                "   ● repo-a | 479 B | 1 value",
                "     ● edit_files | 479 B | 1 value",
                "❯        src/orders/mapper.cs | 479 B | Changed mapper to carry the delivery window.",
            ]
        );
        assert_eq!(shown.search.as_deref(), Some("MAPPER to"));
        // What is found isn't folded to fit, and the title counts it all.
        for list in &shown.lists {
            assert_eq!(list_text(list)[..list.state_rows], rows);
        }
        assert_eq!(shown.values, 21);
        // A folded phase opens to what was found in it.
        assert!(
            text(&find("restore"))
                .iter()
                .any(|r| r.contains("restore |"))
        );
        let none = find("no such text");
        assert_eq!(none.lists[0].rows, []);
        assert_eq!(none.lists[0].cursor, None);
        assert_eq!(none.selected, None);
    }

    #[test]
    fn a_search_finds_files_and_calls_out() {
        let (plan, state) = calls_out_run();
        let none = FileCalls::new();
        let found = |text| {
            let shown = screen_of(&plan, &state, TIME, &none, search(text));
            let list = &shown.lists[0];
            let calls = list.rows[list.state_rows..].iter();
            let calls: Vec<String> = calls.map(|r| r.name.clone()).collect();
            (calls, shown.calls_out)
        };
        assert_eq!(found("db.EXAMPLE").0, ["query db.example.com/shop/orders"]);
        assert_eq!(found("try later").0, ["POST api.example.com/v1/jobs"]);
        assert_eq!(found("no such text"), (vec![], 6));

        let (plan, state) = two_agents();
        let edit = "prime.repos.iter_0.edit".to_string();
        let files = vec![
            file_call("/w/a/notes.md", false, 12),
            file_call("/w/a/a.rs", false, 13),
        ];
        let calls = FileCalls::from([(edit, files)]);
        let shown = screen_of(&plan, &state, TIME, &calls, search("NOTES"));
        assert_eq!(
            (shown.files, shown.files_in_all),
            (vec!["notes.md".to_string()], 2)
        );
    }

    #[test]
    fn the_sections_row_can_be_selected_and_opened_during_a_search() {
        let (plan, state) = calls_out_run();
        let opened = GroupsByHand::from([(SECTIONS_PATH.to_string(), true)]);
        let find = |text, by_hand| {
            let view = StoreView {
                selected: Some(SECTIONS_PATH),
                follow: false,
                by_hand,
                ..search(text)
            };
            screen_of(&plan, &state, TIME, &FileCalls::new(), view)
        };
        // The reply of `ask`, which is also a value of the state.
        let shown = find("found", None);
        let list = &shown.lists[1];
        assert_eq!((list.sections, list.state_rows), (Sections::OneRow, 1));
        assert_eq!(list.cursor, Some(list.state_rows));
        let entry = shown.selected.unwrap();
        assert_eq!(entry.path, SECTIONS_PATH);
        assert_eq!(entry.holds, "0 files · 1 call");

        let shown = find("found", Some(&opened));
        let list = &shown.lists[1];
        assert_eq!(list.sections, Sections::Opened);
        assert_eq!(list.cursor, Some(list.state_rows));
        assert_eq!(list.rows.last().unwrap().name, "docs › find");

        let none = find("no such text", None);
        assert_eq!((none.lists[1].cursor, none.selected), (None, None));
    }

    /// How long it takes to list `values` stored values, half of them in a
    /// running loop's passes, and a file written by each of their steps.
    fn building_a_store_of(values: usize) -> impl FnMut() -> std::time::Duration {
        let half = values / 2;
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
        for i in 0..half {
            prime.insert(format!("n{i}"), step(format!("ok{i}"), i));
        }
        let mut each = serde_json::Map::new();
        each.insert("value".to_string(), Value::Null);
        each.insert(
            "meta".to_string(),
            json!({"completed_at": null, "progress": {"done": half, "total": half + 200}}),
        );
        for i in 0..half {
            let pass = json!({"say": step(format!("said{i}"), half + i)});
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
        for i in 0..half {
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
        let file_calls: FileCalls = (0..values)
            .map(|i| {
                let step = match i < half {
                    true => format!("prime.n{i}"),
                    false => format!("prime.each.iter_{}.say", i - half),
                };
                let call = FileCall {
                    target: format!("/w/file_{i}.txt"),
                    edited: false,
                    at: format!("2026-01-01T00:{:02}:{:02}Z", i / 60, i % 60),
                };
                (step, vec![call])
            })
            .collect();
        move || {
            let flat = flatten_state(&state);
            let (screen, took) = computing_time(|| {
                build_data_store(
                    &rendered.unfolded_rows,
                    &rendered.header,
                    &flat,
                    &plan,
                    &model,
                    Some(&state),
                    now,
                    &file_calls,
                    StoreView {
                        follow: true,
                        ..Default::default()
                    },
                )
            });
            assert_eq!((screen.values, screen.files_in_all), (values, values));
            let at = |name: &str| {
                screen.lists[0]
                    .rows
                    .iter()
                    .position(|r| r.name == name)
                    .unwrap()
            };
            assert!(
                at("each") < at("+ 200 waiting"),
                "the loop lists its passes"
            );
            took
        }
    }

    /// Ten times the values and files take about ten times as long to list,
    /// and up to a hundred times with a scan of them all for each one.
    #[test]
    fn a_store_of_2000_values_and_files_is_built_in_near_linear_time() {
        assert_grows_at_most(20.0, [200, 2000], building_a_store_of);
    }
}
