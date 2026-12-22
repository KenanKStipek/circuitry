//! What the `if`s of a run took and what it warned of, kept as the
//! events and states arrive ([`crate::model::RunModel::sightings`]) for
//! [`crate::hangers`] to read.

use crate::diff::parse_instant;
use crate::model::MAX_STEP_INTERVALS;
use crate::plan::normalize_pass_segments;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Said {
    Then,
    Else,
    /// The message, on one line.
    Warning(String),
}

/// One time a step said something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sighting {
    pub(crate) ts: Option<String>,
    pub(crate) at: Option<chrono::DateTime<chrono::FixedOffset>>,
    /// Its place among everything read, for two of the same instant.
    pub(crate) read: u64,
    /// The step that last started before it.
    pub(crate) after: Option<String>,
    /// Read from the step's own node, no event having told of it.
    pub(crate) from_state: bool,
}

/// By the step's path without pass numbers and what it said, then by
/// the path it was said at and its place there ([`Kept::places`]).
pub(crate) type SaidAt = BTreeMap<(String, Said), BTreeMap<(String, usize), Sighting>>;

/// The decisions, or the warnings: each at most
/// [`MAX_STEP_INTERVALS`], so neither leaves the other without room.
#[derive(Debug, Clone, Default)]
struct Kept {
    seen: SaidAt,
    count: usize,
    places: HashMap<Slot, Places>,
    /// What each path's node said, until an event tells of that path.
    in_state: HashMap<String, (Said, Option<String>)>,
}

/// What is told apart by its place alone: every decision of one path,
/// which the `if`s without a name in one container share, but only the
/// same warning of one path.
type Slot = (String, Option<Said>);

/// What was said at one slot, in order. A resumed run says some of it
/// again after its own `run_start`: from the first place on.
#[derive(Debug, Clone, Default)]
struct Places {
    run: u32,
    next: usize,
    said: Vec<Said>,
}

impl Kept {
    fn remove(&mut self, path: &str, place: usize, said: &Said) {
        let group = (normalize_pass_segments(path), said.clone());
        let Some(times) = self.seen.get_mut(&group) else {
            return;
        };
        if times.remove(&(path.to_string(), place)).is_some() {
            self.count -= 1;
        }
        if times.is_empty() {
            self.seen.remove(&group);
        }
    }

    fn is_full(&self) -> bool {
        self.count >= MAX_STEP_INTERVALS
    }

    fn insert(&mut self, path: &str, place: usize, said: Said, sighting: Sighting) {
        let group = (normalize_pass_segments(path), said);
        let times = self.seen.entry(group).or_default();
        if times.insert((path.to_string(), place), sighting).is_none() {
            self.count += 1;
        }
    }

    fn forget_state(&mut self, path: &str) -> bool {
        let Some((said, _)) = self.in_state.remove(path) else {
            return false;
        };
        self.remove(path, 0, &said);
        true
    }

    fn hear(&mut self, slot: Slot, run: u32, said: Said, sighting: Sighting) {
        self.forget_state(&slot.0);
        if self.is_full() && !self.places.contains_key(&slot) {
            return;
        }
        let places = self.places.entry(slot.clone()).or_default();
        if places.run != run {
            places.run = run;
            places.next = 0;
        }
        let place = places.next;
        if let Some(said_before) = places.said.get_mut(place) {
            let said_before = std::mem::replace(said_before, said.clone());
            places.next += 1;
            self.remove(&slot.0, place, &said_before);
        } else if self.count < MAX_STEP_INTERVALS {
            places.said.push(said.clone());
            places.next += 1;
        } else {
            return;
        }
        self.insert(&slot.0, place, said, sighting);
    }

    fn has_read(&self, path: &str, said: &Said, ts: Option<&str>) -> bool {
        self.in_state
            .get(path)
            .is_some_and(|(before, at)| before == said && at.as_deref() == ts)
    }

    fn read_state(&mut self, path: &str, said: Said, sighting: Sighting) -> bool {
        let forgot = self.forget_state(path);
        if self.is_full() {
            return forgot;
        }
        self.in_state
            .insert(path.to_string(), (said.clone(), sighting.ts.clone()));
        self.insert(path, 0, said, sighting);
        true
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Sightings {
    decisions: Kept,
    warnings: Kept,
    /// How many `run_start` lines have been read.
    run: u32,
    read: u64,
}

impl Sightings {
    pub(crate) fn decisions(&self) -> &SaidAt {
        &self.decisions.seen
    }

    pub(crate) fn warnings(&self) -> &SaidAt {
        &self.warnings.seen
    }

    /// How many decisions events have told of at `path`.
    pub(crate) fn decided_at(&self, path: &str) -> usize {
        let slot = (path.to_string(), None);
        self.decisions.places.get(&slot).map_or(0, |p| p.said.len())
    }

    pub(crate) fn note_run_start(&mut self) {
        self.run += 1;
    }

    fn sighting(&mut self, ts: Option<&str>, after: Option<&str>, from_state: bool) -> Sighting {
        self.read += 1;
        Sighting {
            ts: ts.map(str::to_string),
            at: ts.and_then(parse_instant),
            read: self.read,
            after: after.map(str::to_string),
            from_state,
        }
    }

    pub(crate) fn hear_decision(
        &mut self,
        path: &str,
        took_else: bool,
        ts: &str,
        after: Option<&str>,
    ) {
        let said = if took_else { Said::Else } else { Said::Then };
        let sighting = self.sighting(Some(ts), after, false);
        let slot = (path.to_string(), None);
        self.decisions.hear(slot, self.run, said, sighting);
    }

    pub(crate) fn hear_warning(
        &mut self,
        path: &str,
        message: &str,
        ts: &str,
        after: Option<&str>,
    ) {
        let said = warning(message);
        let sighting = self.sighting(Some(ts), after, false);
        let slot = (path.to_string(), Some(said.clone()));
        self.warnings.hear(slot, self.run, said, sighting);
    }

    /// A named `if`'s branch, read from its node. Whether that is news.
    pub(crate) fn read_branch(&mut self, path: &str, branch: &str, ts: Option<&str>) -> bool {
        let said = match branch {
            "then" => Said::Then,
            "else" => Said::Else,
            _ => return false,
        };
        if self.decided_at(path) > 0 || self.decisions.has_read(path, &said, ts) {
            return false;
        }
        let sighting = self.sighting(ts, None, true);
        self.decisions.read_state(path, said, sighting)
    }

    /// A named `report`'s warning, read from its node; only for one no
    /// `report` line has told of. Whether that is news.
    pub(crate) fn read_warning(&mut self, path: &str, message: &str, ts: Option<&str>) -> bool {
        let said = warning(message);
        if self.warnings.has_read(path, &said, ts) {
            return false;
        }
        let sighting = self.sighting(ts, None, true);
        self.warnings.read_state(path, said, sighting)
    }

    /// What `path`'s node said counts no more: a `report` line has told
    /// of it, or the run has yet to run it again.
    pub(crate) fn forget_state(&mut self, path: &str) -> bool {
        let decision = self.decisions.forget_state(path);
        self.warnings.forget_state(path) || decision
    }
}

fn warning(message: &str) -> Said {
    Said::Warning(message.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "2026-01-01T00:00:00Z";

    fn count(all: &SaidAt) -> usize {
        all.values().map(BTreeMap::len).sum()
    }

    /// Past the bound a new one is dropped, one said again still takes
    /// its place, and a warning has the room decisions don't use.
    #[test]
    fn the_decisions_kept_are_bounded_and_leave_warnings_their_room() {
        let mut sightings = Sightings::default();
        sightings.note_run_start();
        for pass in 0..MAX_STEP_INTERVALS + 3 {
            sightings.hear_decision(&format!("prime.each.iter_{pass}.gate"), false, AT, None);
        }
        assert_eq!(count(sightings.decisions()), MAX_STEP_INTERVALS);
        assert_eq!(sightings.decisions().len(), 1);
        sightings.hear_warning("prime", "slow", AT, None);
        assert_eq!(count(sightings.warnings()), 1);
        sightings.note_run_start();
        sightings.hear_decision("prime.each.iter_0.gate", true, AT, None);
        assert_eq!(count(sightings.decisions()), MAX_STEP_INTERVALS);
        let gate = "prime.each.iter_*.gate".to_string();
        assert_eq!(sightings.decisions()[&(gate, Said::Else)].len(), 1);
    }

    #[test]
    fn a_sighting_dropped_at_a_new_path_leaves_no_entry() {
        let mut sightings = Sightings::default();
        sightings.note_run_start();
        for pass in 0..MAX_STEP_INTERVALS + 3 {
            let path = format!("prime.each.iter_{pass}.gate");
            sightings.hear_decision(&path, false, AT, None);
            sightings.hear_warning(&path, "slow", AT, None);
        }
        for kept in [&sightings.decisions, &sightings.warnings] {
            assert_eq!(kept.count, MAX_STEP_INTERVALS);
            assert_eq!(kept.places.len(), MAX_STEP_INTERVALS);
        }
    }

    #[test]
    fn a_node_is_read_once_and_dropped_when_it_no_longer_counts() {
        let mut sightings = Sightings::default();
        assert!(sightings.read_branch("prime.gate", "else", Some(AT)));
        assert!(!sightings.read_branch("prime.gate", "else", Some(AT)));
        assert!(sightings.read_branch("prime.gate", "then", Some(AT)));
        assert_eq!(count(sightings.decisions()), 1);
        assert!(sightings.forget_state("prime.gate"));
        assert_eq!(count(sightings.decisions()), 0);
        sightings.hear_decision("prime.gate", true, AT, None);
        assert!(!sightings.read_branch("prime.gate", "then", Some(AT)));
        assert_eq!(count(sightings.decisions()), 1);
    }
}
