//! The Flow rail's own level (issue #863): which one container's
//! own steps it draws, while following. Operates purely on
//! [`crate::render::Row`]s a caller already built (the same folded
//! list [`crate::screens::build_flow`] now hands to [`crate::rail::
//! build_rail`] too), so a unit test needs no plan, no state and no
//! model -- only the row shapes a real run already produces.

use std::collections::BTreeMap;

use crate::model::NodeMeta;
use crate::plan::{Flow, PlanEntryKind, PlanTree};
use crate::rail::{EdgeStyle, edge_style};
use crate::render::{LoopProgress, Row, RowKind};

/// The level is a container with two or more steps of its own, or
/// the run: starting at the run's own root, keep descending into a
/// container's one own child, or into the one child that is both
/// live and itself a container (holds steps of its own); stop once
/// a container's own children are two or more and no single one of
/// them both is live and has children of its own. `best` tracks the
/// last container the walk passed with two or more own children (the
/// run's own root to start, since the run always qualifies as a
/// fallback) -- when the walk down from the run reaches a leaf
/// without ever passing another one, `best` is still the run's own
/// root, so a single-step chain all the way down (an `if` whose
/// `then:` holds one step, a `use` nested in another `use` around
/// one step) never pulls the level in past the run.
///
/// `previous` is this same rail's own last level (`None` only on
/// the very first draw): once nothing under the current container
/// is uniquely live, the walk keeps descending into whichever child
/// still holds `previous` rather than stopping early -- the one
/// mechanism behind two different rules at once. A moment between
/// two steps, with the container's own status still live but no one
/// child of its own live yet, never pulls the rail back up to the
/// run's own root, since `previous`'s own branch is still right
/// there to keep descending into (DESIGN.md: "keep the level").
/// Once the run has ended, nothing is live anywhere any more, so the
/// very same fallback is what keeps the level exactly where the run
/// left off, forever (DESIGN.md: "a `while` loop that has ended
/// reads as a finished loop").
pub fn choose_level(rows: &[Row], previous: Option<&str>, plan: &PlanTree) -> Option<String> {
    let root = rows.first()?;
    let root_path = root.path.clone();
    let mut host_path = root_path.clone();
    let mut host_depth = root.depth;
    let mut best = host_path.clone();
    loop {
        let children: Vec<&Row> = rows
            .iter()
            .filter(|r| r.depth == host_depth + 1 && is_under(&host_path, &r.path))
            .collect();
        if children.len() >= 2 {
            best = host_path.clone();
        }
        let Some(next) = descend_into(&children, previous, plan, rows) else {
            // A sequential loop is never a level of its own, live
            // or finished (`exit_level`'s doc: "its loop is never a
            // level of its own either"): once nothing picks a pass
            // to descend into on its own (a quiet moment with
            // nothing live and no `previous` to lean on), go into
            // its last pass by hand instead, the same way
            // `entry_pick` already does for `enter`/`esc`.
            let host_is_loop = rows
                .iter()
                .any(|r| r.path == host_path && r.kind == RowKind::Loop);
            if host_is_loop {
                if let Some(pass) = entry_pick(&children) {
                    host_path = pass.path.clone();
                    host_depth = pass.depth;
                    continue;
                }
            }
            return Some(best);
        };
        // DESIGN.md: a container whose own chain of single-child
        // wrappers bottoms out at a parallel section, rather than at
        // a plain leaf, is a level of its own there -- the section's
        // own station and band stand in for the whole chain. The
        // walk stops the instant it reaches one, never descending
        // into its own branches or passes the way it would a plain
        // container's. But when the run's own only step is already
        // a parallel section, with no wrapper of any kind in
        // between, the run's own level still draws the section's
        // station and band in its place (`build_level_rail`), so
        // the run itself, not the section, is the level: `best` is
        // still the run's own root here, since no wrapper raised
        // its own children count to two or more on the way down.
        if is_parallel_section(next, plan) {
            return Some(if best == root_path {
                best
            } else {
                next.path.clone()
            });
        }
        host_path = next.path.clone();
        host_depth = next.depth;
    }
}

/// Whether `row` (a loop) collapses to one station wherever it
/// sits, never entered as a level of its own (DESIGN.md §6.3g: "a
/// sequential loop's station... reads which pass it is on under its
/// name") -- true once any one of its own passes' own body, followed
/// all the way down through every single-child wrapper in between,
/// bottoms out at a plain leaf with nothing of its own underneath.
/// Every pass of the same loop shares the same compiled body, so one
/// pass answers for all of them.
fn loop_body_collapses(row: &Row, rows: &[Row]) -> bool {
    if row.kind != RowKind::Loop {
        return false;
    }
    let passes: Vec<&Row> = rows
        .iter()
        .filter(|r| r.depth == row.depth + 1 && is_under(&row.path, &r.path))
        .collect();
    // The pass actually about to be entered next (the live one, or
    // the last once none is) is the one that answers this -- a
    // synthetic shape aside, every real pass of the same loop shares
    // the same compiled body anyway.
    let Some(pass) = passes
        .iter()
        .find(|r| edge_style(r.status.kind) == EdgeStyle::Live)
        .or_else(|| passes.last())
    else {
        return false;
    };
    collapses_to_a_single_leaf(pass, rows)
}

fn collapses_to_a_single_leaf(row: &Row, rows: &[Row]) -> bool {
    let children: Vec<&Row> = rows
        .iter()
        .filter(|r| r.depth == row.depth + 1 && is_under(&row.path, &r.path))
        .collect();
    match children[..] {
        [] => true,
        [only] => collapses_to_a_single_leaf(only, rows),
        _ => false,
    }
}

/// Whether `row` is ever worth entering as a level of its own at all
/// (DESIGN.md §6.3g): never a parallel section, and never a loop
/// whose own body collapses to one station regardless of which pass
/// is running.
fn enters_its_own_level(row: &Row, rows: &[Row], plan: &PlanTree) -> bool {
    !is_parallel_section(row, plan) && !loop_body_collapses(row, rows)
}

/// A parallel section that is a level of its own in `row`'s own
/// place (DESIGN.md: "a container whose only step... is a parallel
/// section is a level of its own") even though [`enters_its_own_
/// level`] alone always says no to one: only once it is the
/// container's *only* step there -- the single-child chain
/// [`descend_into`]'s and [`entry_descends_to`]'s own `[only]` arms
/// already chase through one hop at a time, including a sequential
/// loop's own pass wrapper around it (a named parallel section
/// still keeps its own row, at its own path under the pass, rather
/// than merging onto the pass's bare path the way an unnamed leaf
/// op would). Never a parallel section that is merely one of
/// several *distinct* steps, which always stays collapsed to its
/// own station and band without ever becoming the level itself
/// ([`choose_level`]'s own "stops at a parallel section's own host
/// with several live lanes").
fn is_a_parallel_floor(row: &Row, plan: &PlanTree) -> bool {
    is_parallel_section(row, plan)
}

/// Whether `row` is a parallel `dynamic` or `loop` (`Flow::Tree`):
/// the walk never descends into one of these by itself, since its
/// own several branches or passes can each be live at once, and the
/// level is then the container that *holds* the parallel section,
/// never the section itself (DESIGN.md: "the host is still drawn as
/// a station, with its branches as a lane band right after it"). A
/// named lane going in by itself (`enter`) is a different, later
/// step this function never takes on its own.
pub(crate) fn is_parallel_section(row: &Row, plan: &PlanTree) -> bool {
    match row.kind {
        RowKind::Dynamic => plan.match_path(&row.path).is_some_and(|m| {
            m.entries
                .iter()
                .any(|e| matches!(&e.kind, PlanEntryKind::Dynamic { flow: Flow::Tree }))
        }),
        // A tree `dynamic` with its own `finally:` compiles to one
        // `TryFinally` row at the dynamic's own path, with no
        // `Dynamic` plan entry of its own left on that exact path --
        // told apart by its own children instead, each carrying the
        // dynamic's `Tree` flow as `parent_flow` (DESIGN.md §6.3g).
        RowKind::TryFinally => plan.all_paths().iter().any(|p| {
            p.rsplit_once('.').map(|(parent, _)| parent) == Some(row.path.as_str())
                && plan
                    .match_path(p)
                    .is_some_and(|m| m.entries.iter().any(|e| e.parent_flow == Some(Flow::Tree)))
        }),
        RowKind::Loop => plan
            .loop_flow_and_concurrency(&row.path)
            .is_some_and(|(flow, _)| flow == Flow::Tree),
        _ => false,
    }
}

/// `choose_level`'s own next step: the child to descend into, or
/// `None` once `host`'s own children are the level itself.
fn descend_into<'a>(
    children: &[&'a Row],
    previous: Option<&str>,
    plan: &PlanTree,
    rows: &[Row],
) -> Option<&'a Row> {
    match children {
        [] => None,
        // DESIGN.md §6.3g: "a level that is a `use` child with a
        // single step shows its parent" -- a sole child with no
        // steps of its own (a plain leaf) has nothing a level could
        // draw underneath it, so the walk stops one short of it,
        // leaving the leaf itself as `host`'s one real station.
        [only] => (only.has_children
            && (enters_its_own_level(only, rows, plan) || is_a_parallel_floor(only, plan)))
        .then_some(only),
        several => {
            let live: Vec<&&Row> = several
                .iter()
                .filter(|r| edge_style(r.status.kind) == EdgeStyle::Live)
                .collect();
            // Exactly one live child is never ambiguous -- `previous`
            // is for the moments this isn't (DESIGN.md: "a moment
            // between two steps" with nothing live yet, or several
            // lanes live at once), never a tie-break against it once
            // the run has unambiguously moved on to a sibling of
            // wherever `previous` was: a stale `previous` still
            // "under" an already-finished sibling must never pull
            // the walk back into it just because a path-containment
            // check happens to match.
            if let [one] = live[..] {
                return (one.has_children && enters_its_own_level(one, rows, plan)).then_some(one);
            }
            previous.and_then(|prev| {
                several.iter().copied().find(|c| {
                    c.has_children && enters_its_own_level(c, rows, plan) && is_under(&c.path, prev)
                })
            })
        }
    }
}

/// `descend_into`'s own `several` arm, without a caller's
/// `previous` to lean on: the live one, or -- DESIGN.md's own
/// "freezes at the last level" -- the last one, in plan order, once
/// nothing is live. [`enter_level`] and [`exit_level`] both pick a
/// host's next child this same way, forward and in reverse.
fn entry_pick<'a>(children: &[&'a Row]) -> Option<&'a Row> {
    match children {
        [] => None,
        [only] => Some(only),
        several => {
            let live: Vec<&&Row> = several
                .iter()
                .filter(|r| edge_style(r.status.kind) == EdgeStyle::Live)
                .collect();
            match live[..] {
                [one] => Some(one),
                _ => several.last().copied(),
            }
        }
    }
}

/// [`entry_pick`]'s own choice, kept only once it is itself a
/// container worth entering ([`enters_its_own_level`]), or is the
/// *only* child there is and is a parallel section (the same
/// single-child-chain exception [`descend_into`]'s own `[only]` arm
/// makes) -- the one check both [`enter_level`]'s own descent and
/// [`exit_level`]'s own climb need every step of the way.
fn entry_descends_to<'a>(children: &[&'a Row], rows: &[Row], plan: &PlanTree) -> Option<&'a Row> {
    let picked = entry_pick(children)?;
    if picked.has_children && enters_its_own_level(picked, rows, plan) {
        return Some(picked);
    }
    (children.len() == 1 && is_a_parallel_floor(picked, plan)).then_some(picked)
}

/// `enter` on a container station (DESIGN.md §6.3g): the level
/// `path` itself leads to, passing through every single-child
/// wrapper in between exactly the way the auto-chosen level already
/// would once a run's own walk reaches it, and through a sequential
/// loop's own passes the same way -- the running one, or, with
/// nothing running, the last ("freezes at the last level"). No
/// `previous` to lean on here, unlike [`choose_level`]'s own walk:
/// the caller picked `path` by hand, so there is nothing stale to
/// defer to. `None` both when `path` itself never enters its own
/// level at all (a step, a decision, or a parallel section's own
/// host -- [`is_parallel_section`] -- whose own lanes are each
/// entered on their own path instead, never through their host) and
/// when `path` leads only through single-child wrappers down to a
/// leaf, never reaching a container with two or more steps of its
/// own -- the same "container with two or more steps, or nothing"
/// rule [`choose_level`] applies, so `enter` on such a path changes
/// nothing (the key then does what it does on a step).
pub fn enter_level(rows: &[Row], path: &str, plan: &PlanTree) -> Option<String> {
    let row = rows.iter().find(|r| r.path == path)?;
    if !row.has_children || !enters_its_own_level(row, rows, plan) {
        return None;
    }
    let mut host_path = path.to_string();
    let mut host_depth = row.depth;
    let mut best: Option<String> = None;
    loop {
        let children: Vec<&Row> = rows
            .iter()
            .filter(|r| r.depth == host_depth + 1 && is_under(&host_path, &r.path))
            .collect();
        if children.len() >= 2 {
            best = Some(host_path.clone());
        }
        match entry_descends_to(&children, rows, plan) {
            Some(next) if is_parallel_section(next, plan) => return Some(next.path.clone()),
            Some(next) => {
                host_path = next.path.clone();
                host_depth = next.depth;
            }
            None => return best,
        }
    }
}

/// `esc` (DESIGN.md §6.3g): the level that holds `level`, and the
/// station or lane to select there -- [`enter_level`]'s own walk,
/// read backwards. Climbs from `level` one path segment at a time;
/// a parallel section's own host is never itself a level, but when
/// it is also its own parent's only child, it is the floor its own
/// ancestors draw in their place (DESIGN.md: "a container whose own
/// chain of single-child wrappers bottoms out at a parallel
/// section... is a level of its own"), so the climb stops there
/// outright, landing on the floor's own path with whichever lane
/// was already on the way up kept as the selection -- climbing past
/// it would otherwise overwrite that selection with an ancestor's
/// path nothing is drawn at. A parallel section with siblings of
/// its own, or any other ancestor, is skipped the same outright way
/// only while it is itself nothing but a single-child or a
/// sequential loop's own pass wrapper around the path already
/// climbed -- [`entry_descends_to`]'s own choice, asked of exactly
/// that ancestor's own children, matching the one path already
/// climbed through it. A sequential loop's own pass is skipped the
/// same outright way (never matched against `entry_descends_to`'s
/// own pick at all): its loop is never a level of its own either,
/// whichever pass `cursor` names, not only the one the loop is
/// actually on. The run's own root always stops the climb, whatever
/// its own children would otherwise resolve to on their own, since
/// every level below it still has somewhere to go out to. `None` at
/// the run's own level already (the caller keeps today's meaning
/// there).
/// Whether `path` is `root`, or reached from it through containers
/// that are each their own parent's only step.
fn only_steps_up_to(rows: &[Row], path: &str, root: &str) -> bool {
    let mut path = path.to_string();
    loop {
        if path == root {
            return true;
        }
        let Some(row) = rows.iter().find(|r| r.path == path) else {
            return false;
        };
        let Some((parent, _)) = path.rsplit_once('.') else {
            return false;
        };
        let siblings = rows
            .iter()
            .filter(|r| r.depth == row.depth && is_under(parent, &r.path))
            .count();
        if siblings != 1 {
            return false;
        }
        path = parent.to_string();
    }
}

pub fn exit_level(rows: &[Row], level: &str, plan: &PlanTree) -> Option<(String, String)> {
    let root = rows.first()?.path.clone();
    if level == root {
        return None;
    }
    let mut cursor = level.to_string();
    let mut select = level.to_string();
    loop {
        let (parent, _) = cursor.rsplit_once('.')?;
        let parent = parent.to_string();
        if parent == root {
            return Some((parent, select));
        }
        let parent_row = rows.iter().find(|r| r.path == parent)?;
        if is_parallel_section(parent_row, plan) {
            let grandparent = parent.rsplit_once('.').map_or(root.as_str(), |(gp, _)| gp);
            let is_only_child = rows
                .iter()
                .filter(|r| r.depth == parent_row.depth && is_under(grandparent, &r.path))
                .count()
                == 1;
            if is_only_child {
                // A section reached from the run through nothing but
                // single-step containers is drawn, station and band, on
                // the run's own level, which keeps `■ Start`/`■ End`.
                if only_steps_up_to(rows, grandparent, &root) {
                    return Some((root, select));
                }
                return Some((parent, select));
            }
            cursor = parent;
            continue;
        }
        // A sequential loop's own pass is never a level of its own
        // either (it stays one station on the loop's own parent) --
        // the climb always continues past the loop itself, selecting
        // it, whichever pass `cursor` names (an earlier one `[`
        // left it at, not only the live/last one [`entry_descends_
        // to`] would pick on its own).
        if parent_row.kind == RowKind::Loop && crate::rail::is_pass_row_path(&cursor) {
            select = parent.clone();
            cursor = parent;
            continue;
        }
        let children: Vec<&Row> = rows
            .iter()
            .filter(|r| r.depth == parent_row.depth + 1 && is_under(&parent, &r.path))
            .collect();
        match entry_descends_to(&children, rows, plan) {
            Some(next) if next.path == cursor => {
                // A parallel section stays selected as itself: its
                // ancestors draw its station in their own place.
                let selects_a_section = rows
                    .iter()
                    .find(|r| r.path == select)
                    .is_some_and(|r| is_parallel_section(r, plan));
                if !selects_a_section {
                    select = parent.clone();
                }
                cursor = parent;
            }
            _ => return Some((parent, select)),
        }
    }
}

/// A pass's own loop container and index, told by its own path
/// shape (`rail::is_pass_row_path`: the last segment is
/// `iter_<digits>`) -- `None` when `path` is not a pass's own path
/// at all.
fn pass_loop_and_index(path: &str) -> Option<(&str, u64)> {
    if !crate::rail::is_pass_row_path(path) {
        return None;
    }
    let (loop_path, last) = path.rsplit_once('.')?;
    let idx: u64 = last.strip_prefix("iter_")?.parse().ok()?;
    Some((loop_path, idx))
}

/// Every pass index `loop_path`'s own loop actually has a row for.
fn pass_indices(rows: &[Row], loop_path: &str) -> Vec<u64> {
    rows.iter()
        .filter_map(|r| pass_loop_and_index(&r.path))
        .filter(|(lp, _)| *lp == loop_path)
        .map(|(_, i)| i)
        .collect()
}

/// `[`/`]` at a level inside a sequential loop's own pass (DESIGN.md
/// §6.3g): the previous/next pass in the order the run made them, at
/// the same depth -- crossing into the enclosing loop's own
/// neighbouring pass, recursively, once this loop's own first/last
/// pass is the one shown (DESIGN.md: "crosses to the last pass of
/// the inner loop in the outer loop's previous pass", and forward
/// the same way). `None` when `level` is not a pass's own path, when
/// there is nowhere further to go (the very first/last pass of the
/// outermost loop), when the crossed-to pass has no row of this
/// same inner loop yet to land on, or when `level` lies in a tree
/// loop's own lane rather than a sequential loop's own pass (DESIGN.md:
/// the two keys "do nothing outside a sequential loop's pass"; a
/// tree loop's lanes are a parallel section, never passes `[`/`]`
/// step between).
pub fn adjacent_pass(rows: &[Row], level: &str, forward: bool, plan: &PlanTree) -> Option<String> {
    // `level` is the pass's own path plus whatever single-child
    // suffix the level's own walk added underneath it (DESIGN.md:
    // "a level that is a `use` child with a single step shows its
    // parent" applies inside a pass's own body exactly as it does
    // anywhere else) -- every pass of the same loop shares the same
    // compiled body, so the same suffix still names the right thing
    // once `step_pass` has picked the neighbour's own pass path.
    let mut pass_path = level;
    let suffix = loop {
        if crate::rail::is_pass_row_path(pass_path) {
            break &level[pass_path.len()..];
        }
        pass_path = pass_path.rsplit_once('.')?.0;
    };
    let target = step_pass(rows, pass_path, forward, plan)?;
    // When the neighbouring pass has no row at this same level path yet
    // (its own wrapper not built, or it took another branch), fall back
    // to the level `enter` would reach inside that pass, else the pass
    // itself (DESIGN.md: the keys never land on a path the rail cannot
    // draw).
    let candidate = format!("{target}{suffix}");
    if rows.iter().any(|r| r.path == candidate) {
        return Some(candidate);
    }
    Some(enter_level(rows, &target, plan).unwrap_or(target))
}

/// Whether `loop_path`'s own loop runs its passes in parallel
/// (`Flow::Tree`) -- a loop the plan doesn't know about (a
/// hand-built test row with no plan behind it) is never tree flow.
fn loop_is_tree_flow(plan: &PlanTree, loop_path: &str) -> bool {
    plan.loop_flow_and_concurrency(loop_path)
        .is_some_and(|(flow, _)| flow == Flow::Tree)
}

/// [`adjacent_pass`]'s own walk, on a pass's own bare path (never a
/// level somewhere underneath one): the previous/next pass of the
/// same loop, or -- at that loop's own first/last pass -- the
/// enclosing loop's own neighbouring pass's last/first pass of this
/// same inner loop, recursively. `None` once `pass_path`'s own loop
/// runs in tree flow: its lanes are a parallel section, not passes
/// these two keys step between.
fn step_pass(rows: &[Row], pass_path: &str, forward: bool, plan: &PlanTree) -> Option<String> {
    let (loop_path, idx) = pass_loop_and_index(pass_path)?;
    if loop_is_tree_flow(plan, loop_path) {
        return None;
    }
    let own = pass_indices(rows, loop_path);
    let max_idx = *own.iter().max()?;
    if forward && idx < max_idx {
        return Some(format!("{loop_path}.iter_{}", idx + 1));
    }
    if !forward && idx > 0 {
        return Some(format!("{loop_path}.iter_{}", idx - 1));
    }
    let (enclosing_pass, inner_name) = loop_path.rsplit_once('.')?;
    let outer_pass = step_pass(rows, enclosing_pass, forward, plan)?;
    let inner_loop_path = format!("{outer_pass}.{inner_name}");
    let inner = pass_indices(rows, &inner_loop_path);
    let target_idx = if forward { 0 } else { *inner.iter().max()? };
    inner
        .contains(&target_idx)
        .then(|| format!("{inner_loop_path}.iter_{target_idx}"))
}

/// The innermost pass `path` lies in, or is, as its loop's own path
/// and its own index -- read off the path alone.
fn innermost_pass_loop_and_index(path: &str) -> Option<(&str, u64)> {
    let mut pass_path = path;
    loop {
        if let Some(found) = pass_loop_and_index(pass_path) {
            return Some(found);
        }
        pass_path = pass_path.rsplit_once('.')?.0;
    }
}

/// The two ends of the indicator row at a level inside a loop's own
/// pass (DESIGN.md §6.3g): the passes `[` and `]` go to from there,
/// as `pass N` (1-indexed) -- [`adjacent_pass`]'s own targets, so
/// the row never names a pass the key cannot reach, and names the
/// right one where the key crosses into the enclosing loop's own
/// neighbouring pass. One more case on the far side: an `each`
/// loop's next pass is known to come before it has a row of its own
/// (the loop's own total, or its input's length before any event),
/// which a `while` loop's bound never says. `None` on a side with no
/// such pass, and on both at a level inside no pass at all.
pub fn pass_neighbours(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    state: Option<&serde_json::Value>,
    level: &str,
) -> (Option<String>, Option<String>) {
    let Some((loop_path, idx)) = innermost_pass_loop_and_index(level) else {
        return (None, None);
    };
    if loop_is_tree_flow(plan, loop_path) {
        return (None, None);
    }
    let name = |target: String| {
        innermost_pass_loop_and_index(&target).map(|(_, i)| format!("pass {}", i.saturating_add(1)))
    };
    let prev = adjacent_pass(rows, level, false, plan).and_then(name);
    let next = adjacent_pass(rows, level, true, plan)
        .and_then(name)
        .or_else(|| {
            let is_each = plan.loop_is_each(loop_path)
                || flat.get(loop_path).is_some_and(NodeMeta::is_each_loop);
            let total = rows
                .iter()
                .find(|r| r.path == loop_path)
                .and_then(|r| r.loop_progress)
                .and_then(|p| p.total)
                .or_else(|| state.and_then(|s| plan.resolve_each_len(loop_path, s)));
            (is_each && total.is_some_and(|t| idx.saturating_add(1) < t))
                .then(|| format!("pass {}", idx.saturating_add(2)))
        });
    (prev, next)
}

pub(crate) fn is_under(container: &str, path: &str) -> bool {
    path == container || path.starts_with(&format!("{container}."))
}

/// The breadcrumb above the rail (DESIGN.md §2.3): every loop
/// container strictly between the run's own root and `focus`, each
/// with the pass of it that `focus` lies in (`rounds 2 of ≤6`,
/// `items 5 of 6`) and that pass's own label after the count when
/// it has one (`parts 1 of 2 · roof`) -- the pass whose steps the
/// rail shows, which is not the pass the loop is on once `[`, `]`
/// or `enter` went to an earlier one. Every other container on the
/// way down gets a plain segment, its own name alone, but only once
/// it is one of several steps of its own parent (a `use` among
/// other steps, a tree dynamic's own branch) -- [`crate::fold::
/// fold_rows`] already folds a parent's own lone step into the
/// rail's own first station's label instead, so that one
/// contributes no segment of its own. `focus` itself never gets its
/// own segment (its own steps are the rail, not a breadcrumb
/// entry).
pub fn breadcrumb(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    focus: &str,
) -> Vec<String> {
    rows.iter()
        .filter(|r| {
            is_under(&r.path, focus)
                && r.path != focus
                && r.kind != RowKind::Root
                && r.kind != RowKind::Pass
                && (r.kind == RowKind::Loop || is_one_of_several_steps(rows, r))
        })
        .map(|r| {
            if r.kind != RowKind::Loop {
                return r.label.clone();
            }
            match pass_index_under(&r.path, focus) {
                Some(index) => {
                    let count = loop_count_text(r, flat, plan, index.saturating_add(1));
                    match crate::rail::pass_label(&r.path, index, flat) {
                        Some(label) => format!("{} {count} · {label}", r.label),
                        None => format!("{} {count}", r.label),
                    }
                }
                None => loop_breadcrumb_segment(r, flat, plan),
            }
        })
        .collect()
}

/// Whether `row` is one of two or more direct children of its own
/// parent row -- the breadcrumb's own test for a non-loop container
/// on the way down to `focus` (a `use` among other steps, a tree
/// dynamic's own branch), since a parent's lone step is folded away
/// before the breadcrumb ever sees it. `false` for the run's own
/// root, which has no parent of its own.
fn is_one_of_several_steps(rows: &[Row], row: &Row) -> bool {
    let Some(parent_depth) = row.depth.checked_sub(1) else {
        return false;
    };
    let Some(parent) = rows
        .iter()
        .find(|p| p.depth == parent_depth && is_under(&p.path, &row.path))
    else {
        return false;
    };
    rows.iter()
        .filter(|r| r.depth == row.depth && is_under(&parent.path, &r.path))
        .count()
        >= 2
}

/// Which pass of `loop_path`'s own loop `path` lies in (the `iter_N`
/// directly under the loop): `None` when `path` is not inside one of
/// its passes.
fn pass_index_under(loop_path: &str, path: &str) -> Option<u64> {
    path.strip_prefix(loop_path)?
        .strip_prefix('.')?
        .split('.')
        .next()?
        .strip_prefix("iter_")?
        .parse()
        .ok()
}

/// The innermost pass `level` lies in, or is: the pass whose own
/// steps the rail shows at that level, for the Selected pane to
/// describe while no station is selected. `None` at a level that is
/// inside no loop's pass.
pub fn innermost_pass(rows: &[Row], level: &str) -> Option<String> {
    let mut path = level;
    loop {
        if crate::rail::is_pass_row_path(path) && rows.iter().any(|r| r.path == path) {
            return Some(path.to_string());
        }
        path = path.rsplit_once('.')?.0;
    }
}

pub(crate) fn loop_breadcrumb_segment(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
) -> String {
    format!(
        "{} {}",
        row.label,
        loop_progress_count_text(row, flat, plan)
    )
}

/// [`loop_breadcrumb_segment`]'s own count, without the loop's own
/// label -- for a selected band lane's own per-step row (DESIGN.md
/// §6.3g), whose left-hand column already names the step.
pub(crate) fn loop_progress_count_text(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
) -> String {
    let progress = row.loop_progress.unwrap_or(LoopProgress {
        done: 0,
        total: None,
        eta_s: None,
    });
    let running = edge_style(row.status.kind) == EdgeStyle::Live;
    let current = if running {
        progress.done.saturating_add(1)
    } else {
        progress.done.max(1)
    };
    loop_count_text(row, flat, plan, current)
}

/// `current` against the loop's own total (`2 of 3` for an each
/// loop) or bound (`2 of ≤6` for a `while` loop); `current` alone
/// when neither is known.
fn loop_count_text(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    current: u64,
) -> String {
    let total = row.loop_progress.and_then(|p| p.total);
    let is_each =
        plan.loop_is_each(&row.path) || flat.get(&row.path).is_some_and(NodeMeta::is_each_loop);
    match (is_each, total) {
        (true, Some(total)) => format!("{current} of {total}"),
        (true, None) => format!("{current}"),
        (false, Some(bound)) => format!("{current} of ≤{bound}"),
        (false, None) => format!("{current}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RowStatus, StatusKind};

    fn row(path: &str, depth: usize, kind: RowKind, status: StatusKind, has_children: bool) -> Row {
        Row {
            path: path.to_string(),
            depth,
            label: path.rsplit('.').next().unwrap().to_string(),
            kind,
            status: RowStatus {
                kind: status,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children,
        }
    }

    #[test]
    fn descends_through_a_single_child_use_wrapper() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.wrap", 1, RowKind::Use, StatusKind::Running, true),
            row("run.wrap.a", 2, RowKind::Tool, StatusKind::Done, false),
            row("run.wrap.b", 2, RowKind::Tool, StatusKind::Running, false),
        ];
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run.wrap")
        );
    }

    #[test]
    fn stops_at_the_innermost_container_with_two_or_more_own_steps() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.a", 1, RowKind::Tool, StatusKind::Done, false),
            row("run.b", 1, RowKind::Tool, StatusKind::Running, false),
            row("run.c", 1, RowKind::Tool, StatusKind::Pending, false),
        ];
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run")
        );
    }

    #[test]
    fn descends_into_the_one_live_child_that_itself_has_steps() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.a", 1, RowKind::Tool, StatusKind::Done, false),
            row("run.b", 1, RowKind::Use, StatusKind::Running, true),
            row("run.b.x", 2, RowKind::Tool, StatusKind::Done, false),
            row("run.b.y", 2, RowKind::Tool, StatusKind::Running, false),
        ];
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run.b")
        );
    }

    #[test]
    fn never_descends_into_a_live_leaf_with_no_steps_of_its_own() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.a", 1, RowKind::Tool, StatusKind::Done, false),
            row("run.b", 1, RowKind::Tool, StatusKind::Running, false),
        ];
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run")
        );
    }

    #[test]
    fn keeps_the_level_between_two_steps_with_nothing_live_yet() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row(
                "run.loop.iter_0",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "run.loop.iter_0.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_0.b",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
        ];
        // Nothing under `run.loop.iter_0` reads as live right now --
        // the walk must still land back on it, from last time, never
        // stop one level up at `run.loop` just because this instant
        // has no running leaf of its own.
        assert_eq!(
            choose_level(&rows, Some("run.loop.iter_0"), &PlanTree::empty()).as_deref(),
            Some("run.loop.iter_0")
        );
    }

    #[test]
    fn freezes_at_the_last_level_once_the_run_has_ended() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Done, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Done, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_0.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row("run.loop.iter_1", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_1.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_1.b",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
        ];
        assert_eq!(
            choose_level(&rows, Some("run.loop.iter_1"), &PlanTree::empty()).as_deref(),
            Some("run.loop.iter_1")
        );
    }

    #[test]
    fn stops_at_a_parallel_sections_own_host_with_several_live_lanes() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.prep", 1, RowKind::Dynamic, StatusKind::Running, true),
            row("run.prep.index", 2, RowKind::Use, StatusKind::Done, true),
            row("run.prep.tests", 2, RowKind::Use, StatusKind::Running, true),
            row("run.prep.lint", 2, RowKind::Use, StatusKind::Running, true),
            row("run.prep.fetch", 2, RowKind::Use, StatusKind::Done, true),
        ];
        // Two lanes are live at once -- the walk must stop at
        // `run.prep` itself, never pick one of the two to descend
        // into.
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run.prep")
        );
    }

    #[test]
    fn never_descends_past_an_ifs_own_single_step_branch() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.gate", 1, RowKind::If, StatusKind::Running, true),
            row(
                "run.gate.slow",
                2,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        // `gate`'s own `then:` holds one step -- a container with
        // exactly one step of its own is never the level, and
        // nothing on the way down from `run` ever has two or more,
        // so the level stays the run itself.
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run")
        );
    }

    #[test]
    fn never_descends_past_a_chain_of_single_step_use_wrappers() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.a", 1, RowKind::Use, StatusKind::Running, true),
            row("run.a.b", 2, RowKind::Use, StatusKind::Running, true),
            row("run.a.b.c", 3, RowKind::Tool, StatusKind::Running, false),
        ];
        // Two nested `use` wrappers, each with one step of its own,
        // bottom out at a plain leaf -- never a container with two
        // or more steps, so the level stays the run itself.
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run")
        );
    }

    #[test]
    fn a_sequential_loops_own_single_step_passes_stay_one_station_on_the_runs_own_rail() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_0.step",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "run.loop.iter_1.step",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        // Unchanged: every pass's own body is one step, so the loop
        // collapses to one station on the run's own rail regardless
        // of how many passes it has run.
        assert_eq!(
            choose_level(&rows, None, &PlanTree::empty()).as_deref(),
            Some("run")
        );
    }

    fn compile_doc(yaml: &str) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, yaml).unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    /// [`compile_doc`], for a `use: path:` wrapper whose real child
    /// document lives in a file of its own -- a genuine single-step
    /// `use` grafting a real plan onto one path, unlike a plain
    /// hand-built [`row`], which has nothing underneath the plan can
    /// check.
    fn compile_doc_with_child(root_yaml: &str, child_yaml: &str) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("child.yml"), child_yaml).unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, root_yaml).unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    #[test]
    fn never_descends_into_a_tree_dynamic_even_as_the_one_live_child() {
        let plan = compile_doc(
            r#"
effects:
  - name: rounds
    type: loop
    while: {mode: cel, expr: "state.iter.count < 2"}
    max_iterations: 3
    body:
      - name: step
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: b
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.rounds", 1, RowKind::Loop, StatusKind::Done, true),
            row("prime.prep", 1, RowKind::Dynamic, StatusKind::Running, true),
            row("prime.prep.a", 2, RowKind::Use, StatusKind::Done, false),
            row("prime.prep.b", 2, RowKind::Use, StatusKind::Running, false),
        ];
        // `prep` is the only live child at the run's own level, and it
        // does have steps of its own, but a tree dynamic is never the
        // level by itself: the walk must stop at the run's own root,
        // with `prep` drawn as one of its stations and its own band
        // right after it.
        assert_eq!(choose_level(&rows, None, &plan).as_deref(), Some("prime"));
    }

    #[test]
    fn never_descends_into_a_tree_dynamic_with_its_own_finally_either() {
        let plan = compile_doc(
            r#"
effects:
  - name: rounds
    type: loop
    while: {mode: cel, expr: "state.iter.count < 2"}
    max_iterations: 3
    body:
      - name: step
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: b
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
    finally:
      - name: ready
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.rounds", 1, RowKind::Loop, StatusKind::Done, true),
            row(
                "prime.prep",
                1,
                RowKind::TryFinally,
                StatusKind::Running,
                true,
            ),
            row("prime.prep.a", 2, RowKind::Use, StatusKind::Done, false),
            row("prime.prep.b", 2, RowKind::Use, StatusKind::Running, false),
            row(
                "prime.prep.ready",
                2,
                RowKind::Tool,
                StatusKind::Pending,
                false,
            ),
        ];
        // A `finally:` clause compiles `prep` to one `TryFinally` row
        // (never a separate `Dynamic` row of its own), sharing the
        // dynamic's own path -- the walk must still stop at the
        // run's own root, exactly as it does with no `finally:` at
        // all.
        assert_eq!(choose_level(&rows, None, &plan).as_deref(), Some("prime"));
    }

    #[test]
    fn breadcrumb_names_every_loop_above_the_focus_with_its_own_progress() {
        let mut rounds = row("run.rounds", 1, RowKind::Loop, StatusKind::Running, true);
        rounds.loop_progress = Some(LoopProgress {
            done: 1,
            total: Some(6),
            eta_s: None,
        });
        let mut items = row(
            "run.rounds.iter_1.items",
            2,
            RowKind::Loop,
            StatusKind::Running,
            true,
        );
        items.loop_progress = Some(LoopProgress {
            done: 4,
            total: Some(6),
            eta_s: None,
        });
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            rounds,
            items,
            row(
                "run.rounds.iter_1.items.iter_4",
                3,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "run.rounds.iter_1.items".to_string(),
            NodeMeta {
                created_at: None,
                completed_at: None,
                error: None,
                branch: None,
                progress_done: None,
                progress_total: None,
                progress_eta_s: None,
                live: None,
                prompt_live: None,
                tool_live: None,
                value: &serde_json::Value::Null,
                meta: crate::model::test_value(serde_json::json!({"mode": "each"})),
            },
        );
        let plan = PlanTree::empty();
        let crumbs = breadcrumb(&rows, &flat, &plan, "run.rounds.iter_1.items.iter_4");
        assert_eq!(crumbs, vec!["rounds 2 of ≤6", "items 5 of 6"]);
    }

    /// Issue #863: a non-loop container on the way down (`b`, a
    /// `use` among `a` and `b`, both of their parent's own steps)
    /// gets its own plain segment, with no count of its own -- the
    /// generic container `a` folds away on its own (a leaf, not an
    /// ancestor of `focus` at all), so only `b` shows.
    #[test]
    fn breadcrumb_names_a_container_that_is_one_of_several_steps_of_its_parent() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.a", 1, RowKind::Tool, StatusKind::Done, false),
            row("run.b", 1, RowKind::Use, StatusKind::Running, true),
            row("run.b.inner", 2, RowKind::Tool, StatusKind::Running, false),
        ];
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        assert_eq!(breadcrumb(&rows, &flat, &plan, "run.b.inner"), vec!["b"]);
    }

    fn loop_node(meta: serde_json::Value) -> NodeMeta<'static> {
        NodeMeta {
            created_at: None,
            completed_at: None,
            error: None,
            branch: None,
            progress_done: None,
            progress_total: None,
            progress_eta_s: None,
            live: None,
            prompt_live: None,
            tool_live: None,
            value: &serde_json::Value::Null,
            meta: crate::model::test_value(meta),
        }
    }

    /// A `while` loop on its second pass, with both passes' own steps.
    fn rounds_on_its_second_pass() -> Vec<Row> {
        let mut rounds = row("run.rounds", 1, RowKind::Loop, StatusKind::Running, true);
        rounds.loop_progress = Some(LoopProgress {
            done: 1,
            total: Some(6),
            eta_s: None,
        });
        vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            rounds,
            row(
                "run.rounds.iter_0",
                2,
                RowKind::Pass,
                StatusKind::Done,
                true,
            ),
            row(
                "run.rounds.iter_0.ask",
                3,
                RowKind::Prompt,
                StatusKind::Done,
                false,
            ),
            row(
                "run.rounds.iter_0.settle",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.rounds.iter_1",
                2,
                RowKind::Pass,
                StatusKind::Running,
                true,
            ),
            row(
                "run.rounds.iter_1.ask",
                3,
                RowKind::Prompt,
                StatusKind::Done,
                false,
            ),
            row(
                "run.rounds.iter_1.settle",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ]
    }

    #[test]
    fn breadcrumb_counts_the_pass_on_the_rail_not_the_pass_the_loop_is_on() {
        let rows = rounds_on_its_second_pass();
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        assert_eq!(
            breadcrumb(&rows, &flat, &plan, "run.rounds.iter_0"),
            vec!["rounds 1 of ≤6"],
            "the earlier pass, shown after `[`, while the loop itself is on its second"
        );
        assert_eq!(
            breadcrumb(&rows, &flat, &plan, "run.rounds.iter_1"),
            vec!["rounds 2 of ≤6"]
        );
    }

    #[test]
    fn breadcrumb_puts_a_pass_label_after_its_count() {
        let rows = rounds_on_its_second_pass();
        let mut flat = BTreeMap::new();
        flat.insert(
            "run.rounds".to_string(),
            loop_node(serde_json::json!({"pass_labels": ["roof", null]})),
        );
        let plan = PlanTree::empty();
        assert_eq!(
            breadcrumb(&rows, &flat, &plan, "run.rounds.iter_0"),
            vec!["rounds 1 of ≤6 · roof"]
        );
        assert_eq!(
            breadcrumb(&rows, &flat, &plan, "run.rounds.iter_1"),
            vec!["rounds 2 of ≤6"],
            "a pass with no label of its own keeps the count alone"
        );
    }

    #[test]
    fn pass_neighbours_name_the_passes_the_two_keys_go_to() {
        let mut rows = rounds_on_its_second_pass();
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        assert_eq!(
            pass_neighbours(&rows, &flat, &plan, None, "run.rounds.iter_0"),
            (None, Some("pass 2".to_string()))
        );
        assert_eq!(
            pass_neighbours(&rows, &flat, &plan, None, "run.rounds.iter_1"),
            (Some("pass 1".to_string()), None),
            "a `while` loop's bound (6) never promises a third pass"
        );
        // A level a single-step container put under the pass has the
        // same neighbours as the pass itself.
        rows.push(row(
            "run.rounds.iter_0.wrap",
            3,
            RowKind::Use,
            StatusKind::Done,
            true,
        ));
        rows.push(row(
            "run.rounds.iter_1.wrap",
            3,
            RowKind::Use,
            StatusKind::Running,
            true,
        ));
        assert_eq!(
            pass_neighbours(&rows, &flat, &plan, None, "run.rounds.iter_1.wrap"),
            (Some("pass 1".to_string()), None)
        );
        assert_eq!(
            pass_neighbours(&rows, &flat, &plan, None, "run"),
            (None, None)
        );
    }

    #[test]
    fn pass_neighbours_name_an_each_loops_next_pass_before_it_has_started() {
        let mut items = row("run.items", 1, RowKind::Loop, StatusKind::Running, true);
        items.loop_progress = Some(LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            items,
            row("run.items.iter_0", 2, RowKind::Pass, StatusKind::Done, true),
            row(
                "run.items.iter_1",
                2,
                RowKind::Pass,
                StatusKind::Running,
                true,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "run.items".to_string(),
            loop_node(serde_json::json!({"mode": "each"})),
        );
        let plan = PlanTree::empty();
        assert_eq!(
            pass_neighbours(&rows, &flat, &plan, None, "run.items.iter_1"),
            (Some("pass 1".to_string()), Some("pass 3".to_string()))
        );
        assert_eq!(
            pass_neighbours(&rows, &BTreeMap::new(), &plan, None, "run.items.iter_1"),
            (Some("pass 1".to_string()), None),
            "the same rows read as a `while` loop's: its total is a bound"
        );
    }

    #[test]
    fn innermost_pass_is_the_pass_a_level_lies_in_or_is() {
        let mut rows = rounds_on_its_second_pass();
        rows.push(row(
            "run.rounds.iter_1.wrap",
            3,
            RowKind::Use,
            StatusKind::Running,
            true,
        ));
        assert_eq!(
            innermost_pass(&rows, "run.rounds.iter_0").as_deref(),
            Some("run.rounds.iter_0")
        );
        assert_eq!(
            innermost_pass(&rows, "run.rounds.iter_1.wrap").as_deref(),
            Some("run.rounds.iter_1"),
            "a level a single-step container put under the pass"
        );
        assert_eq!(innermost_pass(&rows, "run"), None);
        assert_eq!(innermost_pass(&rows, "run.rounds"), None);
    }

    #[test]
    fn enter_level_passes_through_a_single_step_containers_chain_to_the_first_with_more_than_one() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.a", 1, RowKind::Use, StatusKind::Running, true),
            row("run.a.x", 2, RowKind::Use, StatusKind::Running, true),
            row("run.a.x.p", 3, RowKind::Tool, StatusKind::Done, false),
            row("run.a.x.q", 3, RowKind::Tool, StatusKind::Running, false),
        ];
        let plan = PlanTree::empty();
        assert_eq!(
            enter_level(&rows, "run.a", &plan).as_deref(),
            Some("run.a.x")
        );
    }

    #[test]
    fn enter_level_on_a_sequential_loop_lands_on_the_running_pass() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_0.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_0.b",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "run.loop.iter_1.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_1.b",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        let plan = PlanTree::empty();
        assert_eq!(
            enter_level(&rows, "run.loop", &plan).as_deref(),
            Some("run.loop.iter_1")
        );
    }

    #[test]
    fn enter_level_on_an_ended_sequential_loop_lands_on_its_last_pass() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Done, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Done, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_0.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_0.b",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row("run.loop.iter_1", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_1.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_1.b",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
        ];
        let plan = PlanTree::empty();
        assert_eq!(
            enter_level(&rows, "run.loop", &plan).as_deref(),
            Some("run.loop.iter_1")
        );
    }

    #[test]
    fn enter_level_is_none_on_a_step() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Done, true),
            row("run.a", 1, RowKind::Tool, StatusKind::Done, false),
        ];
        let plan = PlanTree::empty();
        assert_eq!(enter_level(&rows, "run.a", &plan), None);
    }

    fn parallel_fan_rows() -> Vec<Row> {
        vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.prep", 1, RowKind::Dynamic, StatusKind::Running, true),
            row("prime.prep.a", 2, RowKind::Use, StatusKind::Done, true),
            row("prime.prep.a.p", 3, RowKind::Tool, StatusKind::Done, false),
            row("prime.prep.a.q", 3, RowKind::Tool, StatusKind::Done, false),
            row("prime.prep.b", 2, RowKind::Use, StatusKind::Running, false),
        ]
    }

    fn tree_dynamic_plan() -> PlanTree {
        compile_doc(
            r#"
effects:
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: b
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        )
    }

    #[test]
    fn enter_level_is_none_on_a_parallel_sections_own_host() {
        let rows = parallel_fan_rows();
        let plan = tree_dynamic_plan();
        assert_eq!(enter_level(&rows, "prime.prep", &plan), None);
    }

    #[test]
    fn enter_level_on_a_bands_own_lane_shows_that_lanes_own_level() {
        let rows = parallel_fan_rows();
        let plan = tree_dynamic_plan();
        assert_eq!(
            enter_level(&rows, "prime.prep.a", &plan).as_deref(),
            Some("prime.prep.a")
        );
    }

    #[test]
    fn exit_level_is_none_at_the_runs_own_root() {
        let rows = vec![row("run", 0, RowKind::Root, StatusKind::Running, true)];
        let plan = PlanTree::empty();
        assert_eq!(exit_level(&rows, "run", &plan), None);
    }

    #[test]
    fn exit_level_restores_the_station_a_single_step_chain_was_entered_from() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.a", 1, RowKind::Use, StatusKind::Running, true),
            row("run.a.x", 2, RowKind::Use, StatusKind::Running, true),
            row("run.a.x.p", 3, RowKind::Tool, StatusKind::Done, false),
            row("run.a.x.q", 3, RowKind::Tool, StatusKind::Running, false),
        ];
        let plan = PlanTree::empty();
        // `enter_level(&rows, "run.a", &plan)` lands on "run.a.x" --
        // `exit_level` must climb straight back past it to "run.a"
        // itself, never stopping one level short at "run.a.x".
        assert_eq!(
            exit_level(&rows, "run.a.x", &plan),
            Some(("run".to_string(), "run.a".to_string()))
        );
    }

    #[test]
    fn exit_level_from_a_lane_of_the_runs_only_step_lands_on_the_runs_level_with_the_lane_selected()
    {
        let rows = parallel_fan_rows();
        let plan = tree_dynamic_plan();
        // `prep` is `prime`'s only step, so `prime`'s own rail draws
        // `prep`'s own station and band directly -- the climb stops
        // at `prep`'s own path rather than `prime`'s, since that is
        // where the station and band this lane belongs to are drawn.
        assert_eq!(
            exit_level(&rows, "prime.prep.a", &plan),
            Some(("prime".to_string(), "prime.prep.a".to_string()))
        );
    }

    #[test]
    fn choose_level_keeps_the_runs_level_and_enter_goes_into_a_section_behind_a_single_step_wrapper()
     {
        let plan = compile_doc_with_child(
            "effects:\n  - name: wrap\n    type: use\n    path: child.yml\n",
            r#"
effects:
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: b
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.wrap", 1, RowKind::Use, StatusKind::Running, true),
            row(
                "prime.wrap.prep",
                2,
                RowKind::Dynamic,
                StatusKind::Running,
                true,
            ),
            row(
                "prime.wrap.prep.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.wrap.prep.b",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        // `wrap` is the run's own only step, and its own only step
        // in turn is `prep`, a parallel section: the run's own rail
        // draws `prep`'s station and band in `wrap`'s place, so
        // following keeps the run's level, with its Start/End,
        // never stopping at `wrap`; `enter` on that station goes
        // into `prep` by hand.
        assert_eq!(choose_level(&rows, None, &plan).as_deref(), Some("prime"));
        assert_eq!(
            enter_level(&rows, "prime.wrap", &plan).as_deref(),
            Some("prime.wrap.prep")
        );
    }

    #[test]
    fn choose_level_keeps_the_runs_own_root_when_its_only_step_is_already_a_parallel_section() {
        let rows = parallel_fan_rows();
        let plan = tree_dynamic_plan();
        // `prep` is `prime`'s own only step, with no wrapper of any
        // kind in between -- `prime`'s own rail already draws
        // `prep`'s own station and band in its place, so the run
        // itself stays the level, keeping its own Start/End, rather
        // than the walk landing on `prep` the way it does once a
        // wrapper sits between the run and the section.
        assert_eq!(choose_level(&rows, None, &plan).as_deref(), Some("prime"));
    }

    #[test]
    fn choose_level_lands_on_a_sequential_loops_own_pass_when_its_body_is_one_tree_dynamic() {
        let plan = compile_doc(
            r#"
effects:
  - name: rounds
    type: loop
    while: {mode: cel, expr: "state.iter.count < 2"}
    max_iterations: 3
    body:
      - name: prep
        type: dynamic
        flow: tree
        effects:
          - name: a
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
          - name: b
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.rounds", 1, RowKind::Loop, StatusKind::Running, true),
            row(
                "prime.rounds.iter_0",
                2,
                RowKind::Unknown,
                StatusKind::Done,
                true,
            ),
            row(
                "prime.rounds.iter_0.prep",
                3,
                RowKind::Dynamic,
                StatusKind::Done,
                true,
            ),
            row(
                "prime.rounds.iter_0.prep.a",
                4,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.rounds.iter_0.prep.b",
                4,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.rounds.iter_1",
                2,
                RowKind::Unknown,
                StatusKind::Running,
                true,
            ),
            row(
                "prime.rounds.iter_1.prep",
                3,
                RowKind::Dynamic,
                StatusKind::Running,
                true,
            ),
            row(
                "prime.rounds.iter_1.prep.a",
                4,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.rounds.iter_1.prep.b",
                4,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        // Each pass's own single step is `prep`, a parallel section,
        // kept at its own path under the pass (a named step is
        // never merged onto the pass's own bare path) -- the level
        // must still chase through the pass's own wrapper row down
        // to `prep` and land there, drawn with its own band, never
        // stop one level up at the loop (which would draw the
        // passes as plain stations with no band at all).
        assert_eq!(
            choose_level(&rows, None, &plan).as_deref(),
            Some("prime.rounds.iter_1.prep")
        );
        assert_eq!(
            enter_level(&rows, "prime.rounds", &plan).as_deref(),
            Some("prime.rounds.iter_1.prep")
        );
    }

    #[test]
    fn exit_level_from_a_lane_under_single_step_wrappers_lands_on_the_runs_level() {
        let plan = compile_doc(
            r#"
effects:
  - name: wrap
    type: if
    if: {mode: cel, expr: "true"}
    then:
      - name: prep
        type: dynamic
        flow: tree
        effects:
          - name: a
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
          - name: b
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.wrap", 1, RowKind::If, StatusKind::Running, true),
            row(
                "prime.wrap.prep",
                2,
                RowKind::Dynamic,
                StatusKind::Running,
                true,
            ),
            row(
                "prime.wrap.prep.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.wrap.prep.b",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        // `wrap` is the run's only step and `prep`, a parallel
        // section, is `wrap`'s only step: `prime`'s rail draws
        // `prep`'s station and band in `wrap`'s place, so going out
        // of one of its lanes lands on the run's own level with that
        // lane still selected, never on `wrap`, whose own path
        // nothing is drawn at.
        assert_eq!(
            exit_level(&rows, "prime.wrap.prep.a", &plan),
            Some(("prime".to_string(), "prime.wrap.prep.a".to_string()))
        );
    }

    #[test]
    fn exit_level_from_an_earlier_pass_climbs_past_the_loop_not_onto_it() {
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row("prime.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "prime.loop.iter_0.p",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.loop.iter_0.q",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.loop.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "prime.loop.iter_1.p",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            row(
                "prime.loop.iter_1.q",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        let plan = PlanTree::empty();
        // `[` moved the level to the loop's own first pass while its
        // second is the one actually running -- `esc` from there
        // must still climb straight past the loop (never stopping at
        // the loop itself, which is never a level of its own),
        // selecting it on the loop's own parent rail, even though
        // `entry_descends_to`'s own pick only ever matches the pass
        // currently running, never an earlier one `cursor` still
        // names: the loop case in `exit_level` climbs past it
        // outright instead of asking `entry_descends_to` at all.
        assert_eq!(
            exit_level(&rows, "prime.loop.iter_0", &plan),
            Some(("prime".to_string(), "prime.loop".to_string()))
        );
    }

    #[test]
    fn exit_level_from_inside_a_lane_skips_its_own_wrapper_and_stops_at_the_runs_level() {
        let mut rows = parallel_fan_rows();
        // Gives lane `a` one more single-child wrapper of its own
        // underneath it (`run.a.x` above), so the climb must skip
        // past the wrapper, then stop at the parallel host itself
        // (`prep` is `prime`'s own only step, so that host's own
        // path is the floor `prime`'s rail draws in its place),
        // landing on the lane, not the wrapper.
        rows[2] = row("prime.prep.a", 2, RowKind::Use, StatusKind::Running, true);
        rows[3] = row(
            "prime.prep.a.inner",
            3,
            RowKind::Use,
            StatusKind::Running,
            true,
        );
        rows[4] = row(
            "prime.prep.a.inner.p",
            4,
            RowKind::Tool,
            StatusKind::Done,
            false,
        );
        rows.push(row(
            "prime.prep.a.inner.q",
            4,
            RowKind::Tool,
            StatusKind::Running,
            false,
        ));
        let plan = tree_dynamic_plan();
        assert_eq!(
            exit_level(&rows, "prime.prep.a.inner", &plan),
            Some(("prime".to_string(), "prime.prep.a".to_string()))
        );
    }

    #[test]
    fn exit_level_from_a_section_under_a_single_step_wrapper_selects_the_section_its_parent_draws()
    {
        // `wrap` is one of two steps of the run, and its only step is the
        // parallel section `prep`: the run's rail draws `prep`'s own
        // station in `wrap`'s place, so going out of `prep` selects
        // `prep` itself, never the wrapper nothing is drawn at.
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.x", 1, RowKind::Tool, StatusKind::Done, false),
            row("prime.wrap", 1, RowKind::Dynamic, StatusKind::Running, true),
            row(
                "prime.wrap.prep",
                2,
                RowKind::Dynamic,
                StatusKind::Running,
                true,
            ),
            row(
                "prime.wrap.prep.a",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
            row(
                "prime.wrap.prep.b",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        let plan = compile_doc(
            r#"
effects:
  - name: x
    type: tool
    provider: shell
    params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
  - name: wrap
    type: dynamic
    effects:
      - name: prep
        type: dynamic
        flow: tree
        effects:
          - name: a
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
          - name: b
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        assert_eq!(
            exit_level(&rows, "prime.wrap.prep", &plan),
            Some(("prime".to_string(), "prime.wrap.prep".to_string()))
        );
    }

    #[test]
    fn adjacent_pass_steps_to_the_previous_and_next_pass_of_the_same_loop() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row("run.loop.iter_1", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_2",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
        ];
        assert_eq!(
            adjacent_pass(&rows, "run.loop.iter_1", false, &PlanTree::empty()).as_deref(),
            Some("run.loop.iter_0")
        );
        assert_eq!(
            adjacent_pass(&rows, "run.loop.iter_1", true, &PlanTree::empty()).as_deref(),
            Some("run.loop.iter_2")
        );
    }

    #[test]
    fn adjacent_pass_does_nothing_at_the_very_first_or_last_pass_of_a_top_level_loop() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
        ];
        assert_eq!(
            adjacent_pass(&rows, "run.loop.iter_0", false, &PlanTree::empty()),
            None
        );
        assert_eq!(
            adjacent_pass(&rows, "run.loop.iter_1", true, &PlanTree::empty()),
            None
        );
    }

    #[test]
    fn adjacent_pass_keeps_the_same_suffix_under_the_neighbouring_passs_own_path() {
        // The level is a single-step wrapper *inside* the pass
        // (DESIGN.md: "a level that is a `use` child with a single
        // step shows its parent"), not the bare pass path itself --
        // every pass of the same loop shares that same shape, so the
        // previous pass's own level keeps the identical suffix.
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_0.pass",
                3,
                RowKind::Use,
                StatusKind::Done,
                true,
            ),
            row(
                "run.loop.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "run.loop.iter_1.pass",
                3,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
        ];
        assert_eq!(
            adjacent_pass(&rows, "run.loop.iter_1.pass", false, &PlanTree::empty()).as_deref(),
            Some("run.loop.iter_0.pass")
        );
    }

    #[test]
    fn adjacent_pass_is_none_off_a_path_that_is_not_a_pass_at_all() {
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row(
                "run.loop.iter_0",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
        ];
        assert_eq!(
            adjacent_pass(&rows, "run.loop", true, &PlanTree::empty()),
            None
        );
        assert_eq!(adjacent_pass(&rows, "run", false, &PlanTree::empty()), None);
    }

    fn nested_sequential_loop_rows() -> Vec<Row> {
        vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.rounds", 1, RowKind::Loop, StatusKind::Running, true),
            row("run.rounds.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.rounds.iter_0.items",
                3,
                RowKind::Loop,
                StatusKind::Done,
                true,
            ),
            row(
                "run.rounds.iter_0.items.iter_0",
                4,
                RowKind::Use,
                StatusKind::Done,
                true,
            ),
            row(
                "run.rounds.iter_0.items.iter_1",
                4,
                RowKind::Use,
                StatusKind::Done,
                true,
            ),
            row(
                "run.rounds.iter_0.items.iter_2",
                4,
                RowKind::Use,
                StatusKind::Done,
                true,
            ),
            row(
                "run.rounds.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "run.rounds.iter_1.items",
                3,
                RowKind::Loop,
                StatusKind::Running,
                true,
            ),
            row(
                "run.rounds.iter_1.items.iter_0",
                4,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
        ]
    }

    #[test]
    fn adjacent_pass_crosses_backward_to_the_outer_loops_previous_pass_last_inner_pass() {
        let rows = nested_sequential_loop_rows();
        assert_eq!(
            adjacent_pass(
                &rows,
                "run.rounds.iter_1.items.iter_0",
                false,
                &PlanTree::empty()
            )
            .as_deref(),
            Some("run.rounds.iter_0.items.iter_2")
        );
    }

    #[test]
    fn adjacent_pass_crosses_forward_to_the_outer_loops_next_pass_first_inner_pass() {
        let rows = nested_sequential_loop_rows();
        assert_eq!(
            adjacent_pass(
                &rows,
                "run.rounds.iter_0.items.iter_2",
                true,
                &PlanTree::empty()
            )
            .as_deref(),
            Some("run.rounds.iter_1.items.iter_0")
        );
    }

    #[test]
    fn adjacent_pass_does_nothing_crossing_past_the_outermost_loops_own_first_pass() {
        let rows = nested_sequential_loop_rows();
        assert_eq!(
            adjacent_pass(
                &rows,
                "run.rounds.iter_0.items.iter_0",
                false,
                &PlanTree::empty()
            ),
            None
        );
    }

    fn tree_each_loop_plan() -> PlanTree {
        compile_doc(
            "interface:\n  inputs:\n    topics: {type: array, default: [\"cats\", \"dogs\"]}\neffects:\n  - name: drafts\n    type: loop\n    flow: tree\n    each: {in: input.topics, as: topic}\n    body:\n      - name: draft\n        type: tool\n        provider: shell\n        params: {command: echo}\n",
        )
    }

    #[test]
    fn adjacent_pass_does_nothing_across_a_tree_loops_own_lanes() {
        // `adjacent_pass` checks the loop's own flow before crossing
        // between `iter_N` paths, so a tree loop's two lanes, which
        // share that same path shape with a sequential loop's own
        // passes, never cross from `iter_0` to `iter_1` the way
        // `[`/`]` step between actual passes.
        let plan = tree_each_loop_plan();
        let rows = vec![
            row("prime", 0, RowKind::Root, StatusKind::Running, true),
            row("prime.drafts", 1, RowKind::Loop, StatusKind::Running, true),
            row(
                "prime.drafts.iter_0",
                2,
                RowKind::Use,
                StatusKind::Done,
                true,
            ),
            row(
                "prime.drafts.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
        ];
        assert_eq!(
            adjacent_pass(&rows, "prime.drafts.iter_0", true, &plan),
            None
        );
        assert_eq!(
            adjacent_pass(&rows, "prime.drafts.iter_1", false, &plan),
            None
        );
    }

    #[test]
    fn adjacent_pass_falls_back_to_the_level_enter_would_reach_when_the_neighbour_has_no_matching_row()
     {
        // Pass 1's own wrapper holds different children than pass 0's
        // (`p`/`q` rather than `x`/`y`), so the level's own suffix
        // (`.wrap.x`) never exists under pass 1 -- without the
        // fallback this would return the non-existent path and the
        // rail would draw nothing.
        let rows = vec![
            row("run", 0, RowKind::Root, StatusKind::Running, true),
            row("run.loop", 1, RowKind::Loop, StatusKind::Running, true),
            row("run.loop.iter_0", 2, RowKind::Use, StatusKind::Done, true),
            row(
                "run.loop.iter_0.wrap",
                3,
                RowKind::Use,
                StatusKind::Done,
                true,
            ),
            row(
                "run.loop.iter_0.wrap.x",
                4,
                RowKind::Use,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_0.wrap.y",
                4,
                RowKind::Use,
                StatusKind::Done,
                false,
            ),
            row(
                "run.loop.iter_1",
                2,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "run.loop.iter_1.wrap",
                3,
                RowKind::Use,
                StatusKind::Running,
                true,
            ),
            row(
                "run.loop.iter_1.wrap.p",
                4,
                RowKind::Use,
                StatusKind::Running,
                false,
            ),
            row(
                "run.loop.iter_1.wrap.q",
                4,
                RowKind::Use,
                StatusKind::Done,
                false,
            ),
        ];
        assert_eq!(
            adjacent_pass(&rows, "run.loop.iter_0.wrap.x", true, &PlanTree::empty()).as_deref(),
            Some("run.loop.iter_1.wrap")
        );
    }
}
