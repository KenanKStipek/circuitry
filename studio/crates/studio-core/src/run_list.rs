//! Every run on this computer that osi would show: the ones that go, the ones that ended lately, and
//! the earlier ones of osi's history.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use oscilloscope_core::diff::parse_instant;
use oscilloscope_core::discovery::{self, DiscoveredRun};
use oscilloscope_core::format::{self, ClockZone};
use oscilloscope_core::history::{self, HistoryRecord, Outcome};
use oscilloscope_core::registry::{self, RealLiveness, RunEnd};
use oscilloscope_core::runs::document_labels;
use oscilloscope_core::{names, observe};
use serde::Serialize;
use specta::Type;

use crate::changes::{Changes, Keyed};
use crate::places::Places;
use crate::run_folder::{self, RunFolder, own_name};
use crate::run_reader::{Computer, RunFiles};
use crate::run_view::{Moment, RunStatus, StepStatus};
use crate::run_watch::{Source, Watched};

/// How often the runs are looked for again, as osi does.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How often a run that goes is read, to say where it is.
const READ_AGAIN: Duration = Duration::from_secs(1);
/// How many finished runs are read at once: each one's plan and files take their time.
const AT_ONCE: usize = 3;
/// The latest of the history. It can hold thousands.
const EARLIER: usize = 300;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
pub struct RunList {
    pub totals: RunListTotals,
    /// The ones that go first, the one started first at the top, and the paused ones in the same way.
    /// Then the others, the latest end first.
    pub lines: Vec<RunLine>,
}

/// What is different from the last time.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct RunListChange {
    pub totals: RunListTotals,
    pub lines: Changes<RunLine>,
}

/// Of the runs that go and the ones that ended lately, together.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
pub struct RunListTotals {
    pub runs: u32,
    /// `5.7 Mt`
    pub tokens: String,
    /// `≥$5.90`
    pub cost: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct RunLine {
    pub id: String,
    pub group: RunGroup,
    /// Its label, or `misty-spruce`, told apart from the others of its group.
    pub name: String,
    /// The document's file name, with its folder where another run has a different file of that
    /// name.
    pub document: String,
    pub engine: String,
    /// What its steps have asked, `qwen3:8b`, or `3 models`. The history doesn't say it.
    pub model: Option<String>,
    pub status: RunStatus,
    /// As ISO 8601, for the clock of a run that goes.
    pub started: Option<String>,
    /// `17:48:52`, with the day when it isn't today.
    pub ended: Option<String>,
    /// How long it took, once it has ended.
    pub time: Option<String>,
    /// `1.7 Mt`
    pub tokens: String,
    /// `≥$1.79`
    pub cost: Option<String>,
    /// `90/98`
    pub effects: String,
    /// When it is likely to end, by the clock.
    pub eta: Option<String>,
    /// `check › coverage`: the step that failed.
    pub failed_in: Option<String>,
    /// Why it failed, when none of its steps did: the engine refused the document.
    pub error: Option<String>,
    /// The document's own steps, one after the other. An earlier run has none.
    pub phases: Vec<Phase>,
    /// Its files are still there.
    pub can_open: bool,
    /// The Studio started it, and it goes.
    pub can_stop: bool,
    /// How many questions to a person are open.
    pub questions: u32,
    /// The name of the run that has gone on with this one.
    pub went_on_in: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum RunGroup {
    Running,
    /// It isn't there any more, and goes on with an answer.
    Paused,
    /// Ended, and nobody has dismissed it in osi.
    Finished,
    /// From the history.
    Earlier,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Phase {
    /// The step of the view that it is.
    pub id: String,
    pub name: String,
    pub status: StepStatus,
    /// Milliseconds after the run's start.
    pub started: Option<u32>,
    /// `46.9s`, once it has ended.
    pub time: Option<String>,
    /// `~17s`
    pub usual: Option<String>,
}

impl Keyed for RunLine {
    fn key(&self) -> &str {
        &self.id
    }
}

impl RunList {
    pub fn change_to(&self, new: &RunList) -> Option<RunListChange> {
        (self != new).then(|| RunListChange {
            totals: new.totals.clone(),
            lines: Changes::between(&self.lines, &new.lines),
        })
    }

    pub fn apply(&mut self, change: &RunListChange) {
        self.totals = change.totals.clone();
        change.lines.apply(&mut self.lines);
    }
}

/// A line, with what its place among the others comes from.
#[derive(Debug, Clone)]
struct Entry {
    line: RunLine,
    label: Option<String>,
    run_id: Option<String>,
    /// The engine's id of the run that has gone on with this one.
    went_on_in: Option<String>,
    document: Option<String>,
    ended_at: Option<String>,
    tokens: u64,
    usd: Option<f64>,
    is_lower_bound: bool,
}

impl Moment<'_> {
    /// Where the run is, in one line. Its place in the list and its name come later.
    pub fn line(&self) -> RunLine {
        let head = self.head();
        let steps = self.steps();
        // A failure is in everything around the step that failed: the innermost one says where.
        let mut failed = steps
            .iter()
            .filter(|step| step.status == StepStatus::Failed);
        let outermost = failed.next();
        let innermost = outermost.map(|first| {
            failed
                .scan(first.depth, |depth, step| {
                    let is_inside = step.depth > *depth;
                    *depth = step.depth;
                    is_inside.then_some(step)
                })
                .last()
                .unwrap_or(first)
        });
        let failed_in = innermost.map(|step| self.names_to(&step.id).join(" › "));
        let phases = steps.iter().filter(|step| step.depth == 0);
        RunLine {
            phases: phases
                .map(|step| Phase {
                    id: step.id.clone(),
                    name: step.name.clone(),
                    status: step.status,
                    started: step.started,
                    time: step.time.clone(),
                    usual: step.usual.clone(),
                })
                .collect(),
            id: head.id,
            group: match head.status {
                RunStatus::Paused => RunGroup::Paused,
                status if status.is_going() => RunGroup::Running,
                _ => RunGroup::Finished,
            },
            name: String::new(),
            document: String::new(),
            engine: head.engine,
            model: head.model,
            status: head.status,
            started: head.started,
            ended: None,
            time: head.time,
            tokens: head.totals.tokens,
            cost: head.totals.cost,
            effects: head.totals.effects,
            eta: head.totals.eta,
            error: head
                .error
                .filter(|_| head.status == RunStatus::Failed && failed_in.is_none()),
            failed_in: failed_in.filter(|_| head.status == RunStatus::Failed),
            can_open: true,
            can_stop: false,
            questions: head.questions,
            went_on_in: head.went_on_in,
        }
    }
}

/// The list while somebody looks at it.
#[derive(Default)]
pub struct Listing {
    going: Vec<Watched>,
    /// Runs that are over, by their id. They don't change any more.
    over: HashMap<String, Entry>,
    unread: VecDeque<Source>,
    /// What the last look found, but for the history.
    found: Vec<Source>,
    records: Vec<HistoryRecord>,
    records_of: Option<SystemTime>,
    /// Why the engine refused the ones in the history whose document never began, by their run_id.
    refused: HashMap<String, String>,
    looked: Option<Instant>,
    read: Option<Instant>,
    /// What the page has.
    pub sent: Option<RunList>,
}

impl Listing {
    /// How long nothing needs to be done.
    pub fn rests(&self) -> Duration {
        let left = |last: Option<Instant>, each: Duration| {
            last.map_or(Duration::ZERO, |last| each.saturating_sub(last.elapsed()))
        };
        if !self.unread.is_empty() {
            return Duration::ZERO;
        }
        left(self.read, READ_AGAIN).min(left(self.looked, LOOK_AGAIN))
    }

    /// Something happened that the list has to show at once.
    pub fn look_now(&mut self) {
        self.looked = None;
    }

    /// The run has ended, and more is known of its end now than when it was read.
    pub fn read_again(&mut self, id: &str) {
        self.over.remove(id);
    }

    /// Another run writes to the files of this one, and is in its place.
    pub fn has_another(&mut self, id: &str) {
        self.over.remove(id);
        self.going.retain(|run| run.source.id != id);
        self.looked = None;
    }

    /// Looks for the runs and reads them when it is time, and gives the whole list if it did.
    /// *own* are the runs that the Studio started and that osi's registry doesn't have, *asking* the
    /// ones that wait for a person.
    pub fn tick(
        &mut self,
        computer: &Arc<Computer>,
        own: &[&RunFolder],
        asking: &[Source],
        zone: &dyn ClockZone,
    ) -> Option<RunList> {
        if !self.rests().is_zero() {
            return None;
        }
        if self.looked.is_none_or(|last| last.elapsed() >= LOOK_AGAIN) {
            self.looked = Some(Instant::now());
            self.look(computer, own, asking);
        }
        self.read = Some(Instant::now());
        let now = observe::now_rfc3339();
        let places = &computer.places;
        let mut entries = Vec::new();
        for mut run in std::mem::take(&mut self.going) {
            run.read(None);
            let entry = entry_of(&mut run, zone, &now);
            if run.is_over() {
                self.over.insert(entry.line.id.clone(), entry);
            } else {
                entries.push(entry);
                self.going.push(run);
            }
        }
        let next = self.unread.len().min(AT_ONCE);
        for source in self.unread.drain(..next) {
            let entry = match has_files(&source.files) {
                true => {
                    let mut run = Watched::new(source, computer);
                    run.read(None);
                    entry_of(&mut run, zone, &now)
                }
                false => without_files(source, &self.records, places, zone, &now),
            };
            self.over.insert(entry.line.id.clone(), entry);
        }
        entries.extend(self.over.values().cloned());
        Some(self.assemble(entries, places, zone, &now))
    }

    pub fn look(&mut self, computer: &Arc<Computer>, own: &[&RunFolder], asking: &[Source]) {
        let places = &computer.places;
        let registry = places.registry.as_path();
        let scans = computer.environment.get("OSI_PROCESS_SCAN") != Some("0".into());
        let mut running = discovery::runs_from_sources(
            Some(registry),
            &RealLiveness,
            match scans {
                true => &discovery::RealProcessScanner,
                false => &discovery::NullProcessScanner,
            },
            &discovery::RealProcessCwd,
            None,
            SystemTime::now(),
        );
        let finished = registry::read_finished_entries(registry);
        discovery::leave_out_finished(&mut running, &finished);
        running.retain(|run| !run_folder::is_a_try(places, &files_of(run).live_state));
        let source = |run: DiscoveredRun, end| {
            let files = files_of(&run);
            let name = own_name(places, &files.live_state);
            let own = name.and_then(|name| RunFolder::named(places, &name));
            match own {
                Some(own) => Source {
                    end,
                    ..Source::of_folder(&own)
                },
                None => Source {
                    id: id_of(&run, &files),
                    run_id: run.run_id,
                    files,
                    pid: run.pid,
                    started_at: run.started_at,
                    end,
                    ..Source::default()
                },
            }
        };
        let mut found: Vec<Source> = Vec::new();
        found.extend(running.into_iter().map(|run| source(run, None)));
        found.extend(finished.into_iter().map(|entry| {
            let end = entry.end.clone();
            source(DiscoveredRun::from(entry), end)
        }));
        for run in own {
            if !found.iter().any(|source| source.id == run.name()) {
                found.push(Source::of_folder(run));
            }
        }
        for run in asking {
            let is_it = |source: &Source| {
                let has_its_process = run.pid.is_some() && source.pid == run.pid;
                has_its_process || source.run_id == run.run_id || source.id == run.id
            };
            if !found.iter().any(is_it) {
                found.push(run.clone());
            }
        }
        let ids: HashSet<&str> = found.iter().map(|source| source.id.as_str()).collect();
        self.over.retain(|id, _| ids.contains(id.as_str()));
        let mut before = std::mem::take(&mut self.going);
        self.unread.clear();
        self.found.clone_from(&found);
        for source in found {
            if self.over.contains_key(&source.id) {
                continue;
            }
            let at = before.iter().position(|run| run.source.id == source.id);
            let ended = |note: &run_folder::Note| note.ended_at.is_some();
            let is_over = source.end.is_some() || source.note.as_ref().is_some_and(ended);
            if is_over {
                self.unread.push_back(source);
            } else if let Some(at) = at {
                let mut run = before.swap_remove(at);
                run.source = source;
                self.going.push(run);
            } else {
                self.going.push(Watched::new(source, computer));
            }
        }
        let changed = history::history_dir_signature(&places.history);
        if changed != self.records_of {
            self.records_of = changed;
            self.records = history::read_all_records(&places.history);
            let records = self.records.iter();
            let refused = records.filter_map(|it| Some((it.run_id.clone(), refusal(it, places)?)));
            self.refused = refused.collect();
        }
    }

    /// The runs of this document, the latest first.
    pub fn of_document(&self, document: &Path, places: &Places) -> Vec<Source> {
        let is_it = |path: &Path| {
            path == document || path.canonicalize().is_ok_and(|path| path == document)
        };
        let records = self.records.iter();
        let records = records.filter(|record| is_it(Path::new(&record.document)));
        let found = self.found.iter().filter(|source| {
            let path = source.files.document.as_deref();
            path.is_some_and(is_it)
        });
        let mut all: Vec<Source> = found.cloned().collect();
        for record in records {
            if !all
                .iter()
                .any(|run| run.run_id.as_ref() == Some(&record.run_id))
            {
                all.extend(self.find(&record.run_id, places));
            }
        }
        let started = |run: &Source| run.started_at.as_deref().and_then(parse_instant);
        all.sort_by_key(|run| std::cmp::Reverse(started(run)));
        all
    }

    /// The run with this id, wherever it was found.
    pub fn find(&self, id: &str, places: &Places) -> Option<Source> {
        if let Some(own) = RunFolder::named(places, id) {
            return Some(Source::of_folder(&own));
        }
        if let Some(source) = self.found.iter().find(|source| source.id == id) {
            return Some(source.clone());
        }
        let mut records = self.records.iter();
        let record = records.find(|record| record.run_id == id)?;
        let folder = RunFiles::in_folder(Path::new(record.run_dir.as_deref()?));
        Some(Source {
            id: id.to_string(),
            run_id: Some(record.run_id.clone()),
            files: RunFiles {
                document: Some(record.document.clone().into()),
                config: record.config.as_ref().map(Into::into),
                engine: record.engine.clone(),
                label: record.label.clone(),
                ..folder
            },
            started_at: Some(record.started_at.clone()),
            end: Some(RunEnd {
                ended_at: record.ended_at.clone(),
                ok: record.outcome == Outcome::Ok,
            }),
            ..Source::default()
        })
    }

    fn assemble(
        &self,
        entries: Vec<Entry>,
        places: &Places,
        zone: &dyn ClockZone,
        now: &str,
    ) -> RunList {
        let instant = |at: &Option<String>| at.as_deref().and_then(parse_instant);
        let (mut running, mut finished): (Vec<_>, Vec<_>) = entries
            .into_iter()
            .partition(|entry| matches!(entry.line.group, RunGroup::Running | RunGroup::Paused));
        running.sort_by_key(|run| {
            let started = instant(&run.line.started);
            let is_paused = run.line.group == RunGroup::Paused;
            (is_paused, started.is_none(), started)
        });
        finished.sort_by_key(|run| std::cmp::Reverse(instant(&run.ended_at)));
        running.extend(finished);
        let mut lately = running;
        let tokens = lately.iter().map(|run| run.tokens).sum();
        let costs = || lately.iter().filter_map(|run| run.usd);
        let is_lower_bound = lately.iter().any(|run| run.is_lower_bound);
        let totals = RunListTotals {
            runs: lately.len() as u32,
            tokens: format::format_tokens(tokens),
            cost: (costs().count() > 0).then(|| format::format_cost(costs().sum(), is_lower_bound)),
        };
        let mut shown: HashSet<&str> = lately
            .iter()
            .filter_map(|run| run.run_id.as_deref())
            .collect();
        shown.extend(self.unread.iter().filter_map(|run| run.run_id.as_deref()));
        let mut records: Vec<&HistoryRecord> = self
            .records
            .iter()
            .filter(|record| !shown.contains(record.run_id.as_str()))
            .collect();
        records.sort_by_key(|record| std::cmp::Reverse(parse_instant(&record.ended_at)));
        records.truncate(EARLIER);
        let mut earlier: Vec<Entry> = records
            .into_iter()
            .map(|record| {
                let mut entry = of_record(record, places, zone, now);
                entry.line.error = self.refused.get(&record.run_id).cloned();
                entry
            })
            .collect();
        // Two of the history can be in one folder, and a line needs an id of its own.
        let mut ids: HashSet<String> = lately.iter().map(|run| run.line.id.clone()).collect();
        earlier.retain(|run| ids.insert(run.line.id.clone()));
        name(&mut lately);
        name(&mut earlier);
        // As it is called here.
        let named = lately.iter().chain(&earlier);
        let named = named.filter_map(|run| Some((run.run_id.clone()?, run.line.name.clone())));
        let named: HashMap<String, String> = named.collect();
        for run in &mut lately {
            let other = run.went_on_in.as_ref().and_then(|id| named.get(id));
            if let Some(other) = other {
                run.line.went_on_in = Some(other.clone());
            }
        }
        let entries = lately.into_iter().chain(earlier);
        RunList {
            totals,
            lines: entries.map(|entry| entry.line).collect(),
        }
    }
}

/// Why the engine refused the document of a run that the Studio started and that never began.
fn refusal(record: &HistoryRecord, places: &Places) -> Option<String> {
    if record.outcome != Outcome::Failed || record.effects_run > 0 {
        return None;
    }
    let run = RunFolder::named(places, &id_of_record(record, places))?;
    let never_began = !run.files().events.exists();
    never_began.then(|| run.printed(&places.home)).flatten()
}

fn id_of_record(record: &HistoryRecord, places: &Places) -> String {
    let live_state = record.run_dir.as_deref();
    let live_state = live_state.map(|folder| Path::new(folder).join("state.live.json"));
    let own = live_state.and_then(|live_state| own_name(places, &live_state));
    own.unwrap_or_else(|| record.run_id.clone())
}

/// Each one's name and document, told apart from the others beside it.
fn name(entries: &mut [Entry]) {
    let ids: Vec<_> = entries
        .iter()
        .map(|entry| (entry.label.as_deref(), entry.run_id.as_deref()))
        .collect();
    let names = names::disambiguated_names(&ids);
    let documents: Vec<_> = entries
        .iter()
        .map(|entry| entry.document.as_deref())
        .collect();
    let documents = document_labels(&documents);
    for ((entry, name), document) in entries.iter_mut().zip(names).zip(documents) {
        entry.line.name = name.unwrap_or_default();
        entry.line.document = document;
    }
}

fn entry_of(run: &mut Watched, zone: &dyn ClockZone, now: &str) -> Entry {
    let known = run.known(Some(String::new()));
    let (label, run_id) = (run.label(), run.run_id().map(str::to_string));
    let is_there = run.status.is_going() && run.status != RunStatus::Paused;
    let can_stop = run.source.note.is_some() && is_there;
    let can_open = run.source.note.is_some() || has_files(&run.reader.files);
    let asks = run
        .source
        .is_known_by_its_questions()
        .then_some(run.source.asks);
    let moment = run.moment(&known, zone, now);
    let spent = moment.spent();
    let ended_at = moment.head().ended;
    let entry = Entry {
        tokens: spent.sent + spent.received + spent.estimate,
        usd: spent.usd,
        is_lower_bound: spent.is_lower_bound,
        line: RunLine {
            ended: ended_at.as_deref().and_then(|at| clock(at, zone, now)),
            can_open,
            can_stop,
            ..moment.line()
        },
        label,
        run_id,
        went_on_in: known.went_on_in.clone(),
        document: None,
        ended_at,
    };
    let mut entry = entry;
    if let Some(asks) = asks {
        if run.status != RunStatus::Paused {
            entry.line.status = RunStatus::Waits;
        }
        entry.line.questions = asks;
    }
    let document = run.reader.files.document.as_ref();
    Entry {
        document: document.map(|path| path.to_string_lossy().into_owned()),
        ..entry
    }
}

/// A finished run whose files are gone has what its history record says.
fn without_files(
    source: Source,
    records: &[HistoryRecord],
    places: &Places,
    zone: &dyn ClockZone,
    now: &str,
) -> Entry {
    let mut records = records.iter();
    let record = records.find(|record| Some(&record.run_id) == source.run_id.as_ref());
    if let Some(record) = record {
        let mut entry = of_record(record, places, zone, now);
        entry.line.id = source.id;
        entry.line.group = RunGroup::Finished;
        return entry;
    }
    // The Studio's own note is still there for a run that the engine refused.
    let (end, note) = (source.end.as_ref(), source.note.as_ref());
    let ended_at = end.map(|end| end.ended_at.clone());
    let ended_at = ended_at.or_else(|| note?.ended_at.clone());
    let started = source.started_at.as_deref();
    let took = started.zip(ended_at.as_deref());
    let took = took.and_then(|(from, to)| observe::duration_seconds(from, to));
    let document = source.files.document.as_ref();
    let status = match end.is_some_and(|end| end.ok) {
        true => RunStatus::Ended,
        false if note.is_some_and(|note| note.stop_asked) => RunStatus::Stopped,
        false => RunStatus::Failed,
    };
    let folder = source.files.folder.clone().zip(note.cloned());
    let folder = folder.filter(|_| status == RunStatus::Failed);
    let folder = folder.map(|(path, note)| RunFolder { path, note });
    let error = folder.and_then(|folder| folder.printed(&places.home));
    Entry {
        line: RunLine {
            id: source.id,
            group: RunGroup::Finished,
            name: String::new(),
            document: String::new(),
            engine: source.files.engine.unwrap_or_default(),
            model: None,
            status,
            started: source.started_at.clone(),
            ended: ended_at.as_deref().and_then(|at| clock(at, zone, now)),
            time: took.map(format::format_duration),
            tokens: "—".to_string(),
            cost: None,
            effects: "—".to_string(),
            eta: None,
            failed_in: None,
            error,
            phases: Vec::new(),
            can_open: note.is_some(),
            can_stop: false,
            questions: 0,
            went_on_in: None,
        },
        label: source.files.label,
        run_id: source.run_id,
        went_on_in: None,
        document: document.map(|path| path.to_string_lossy().into_owned()),
        ended_at,
        tokens: 0,
        usd: None,
        is_lower_bound: false,
    }
}

fn of_record(record: &HistoryRecord, places: &Places, zone: &dyn ClockZone, now: &str) -> Entry {
    let tokens = record.tokens_sent + record.tokens_received;
    let folder = record.run_dir.as_deref().map(Path::new);
    Entry {
        line: RunLine {
            id: id_of_record(record, places),
            group: RunGroup::Earlier,
            name: String::new(),
            document: String::new(),
            engine: record.engine.clone().unwrap_or_default(),
            model: None,
            status: match record.outcome {
                Outcome::Ok => RunStatus::Ended,
                Outcome::Failed => RunStatus::Failed,
                Outcome::Cancelled => RunStatus::Stopped,
            },
            started: Some(record.started_at.clone()),
            ended: clock(&record.ended_at, zone, now),
            time: Some(format::format_duration(record.wall_s)),
            tokens: format::format_tokens(tokens),
            cost: record.cost_usd.map(|usd| format::format_cost(usd, false)),
            effects: record.effects_run.to_string(),
            eta: None,
            failed_in: None,
            error: None,
            phases: Vec::new(),
            can_open: folder.is_some_and(Path::is_dir),
            can_stop: false,
            questions: 0,
            went_on_in: None,
        },
        label: record.label.clone(),
        run_id: Some(record.run_id.clone()),
        went_on_in: None,
        document: Some(record.document.clone()),
        ended_at: Some(record.ended_at.clone()),
        tokens,
        usd: record.cost_usd,
        is_lower_bound: false,
    }
}

/// `17:48:52` today, and `Dec 24, 17:48` on another day.
fn clock(at: &str, zone: &dyn ClockZone, now: &str) -> Option<String> {
    let local = |at: &str| Some(zone.local(parse_instant(at)?.to_utc()));
    let (at, now) = (local(at)?, local(now)?);
    let form = match at.date_naive() == now.date_naive() {
        true => "%H:%M:%S",
        false => "%b %-d, %H:%M",
    };
    Some(at.format(form).to_string())
}

fn files_of(run: &DiscoveredRun) -> RunFiles {
    let named = [&run.run_dir, &run.live_state, &run.events];
    let mut named = named.into_iter().flatten();
    let folder = named.next().map(|path| match path.is_dir() {
        true => path.as_path(),
        false => path.parent().unwrap_or(path),
    });
    let usual = RunFiles::in_folder(folder.unwrap_or(Path::new("")));
    RunFiles {
        live_state: run.live_state.clone().unwrap_or(usual.live_state),
        events: run.events.clone().unwrap_or(usual.events),
        document: run.orchestration.as_ref().map(Into::into),
        config: run.config.as_ref().map(Into::into),
        engine: run.engine.clone(),
        label: run.label.clone(),
        ..usual
    }
}

/// A run that the Studio didn't start has the engine's id, and before that is known one that is made
/// from the place of its files.
fn id_of(run: &DiscoveredRun, files: &RunFiles) -> String {
    let id = run.run_id.clone();
    id.unwrap_or_else(|| id_of_file(&files.live_state))
}

pub fn id_of_file(file: &Path) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(file.to_string_lossy().as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn has_files(files: &RunFiles) -> bool {
    [&files.live_state, &files.state, &files.events]
        .into_iter()
        .any(|file| file.is_file())
}
