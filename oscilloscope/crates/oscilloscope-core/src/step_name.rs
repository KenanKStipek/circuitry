//! The status line's name for a step (`design/tui-design.md` §3.2):
//! its phase, the passes it is in and itself, `build › repo-a ›
//! edit_files › src/orders/mapper.cs › edit`. A pass is named as the
//! Flow names it: its label, else its item, else `pass N`.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::model::{NodeMeta, RunModel};
use crate::names::{display_width, truncate_display_width};
use crate::plan::{Flow, PlanEntryKind, PlanTree};
use crate::render::{Row, RowKind, pass_index};

const SEPARATOR: &str = " › ";
const CUT: &str = "⋯";
const FINISHED: &str = " finished";

/// A step's name, its phase first and the step itself last.
#[derive(Debug, Clone, PartialEq)]
pub struct StepName {
    parts: Vec<String>,
    /// Where the innermost pass the step is in stands in `parts`.
    last_item: Option<usize>,
}

/// [`StepName::fit`]'s answer.
#[derive(Debug, Clone, PartialEq)]
pub struct FittedName {
    /// The name and `finished`.
    pub text: String,
    /// Whether the step's tokens fit after it.
    pub with_tokens: bool,
    /// Whether its age does.
    pub with_age: bool,
}

impl StepName {
    #[cfg(test)]
    pub(crate) fn plain(name: &str) -> Self {
        StepName {
            parts: vec![name.to_string()],
            last_item: None,
        }
    }

    /// The name and `finished` in at most `width` cells, those of the
    /// tokens and the age after them included. What doesn't fit goes
    /// in this order: the parts between the phase and the last item,
    /// the tokens, what else stands between, the phase, the age, the
    /// item's folders, and then the end of the text.
    pub fn fit(&self, width: usize, tokens_width: usize, age_width: usize) -> FittedName {
        let step = self.parts.len() - 1;
        let item = self.last_item.unwrap_or(step);
        let whole = self.without(|_| false);
        let short = self.without(|at| 0 < at && at < item);
        let shorter = self.without(|at| 0 < at && at < step && at != item);
        let shortest = self.shortest();
        [
            (whole, true, true),
            (short.clone(), true, true),
            (short, false, true),
            (shorter, false, true),
            (shortest.clone(), false, true),
            (shortest, false, false),
        ]
        .into_iter()
        .map(|(name, with_tokens, with_age)| FittedName {
            text: name + FINISHED,
            with_tokens,
            with_age,
        })
        .find(|fitted| {
            let tokens = if fitted.with_tokens { tokens_width } else { 0 };
            let age = if fitted.with_age { age_width } else { 0 };
            display_width(&fitted.text) + tokens + age <= width
        })
        .unwrap_or_else(|| FittedName {
            text: truncate_display_width(&(self.without_folders().shortest() + FINISHED), width),
            with_tokens: false,
            with_age: false,
        })
    }

    /// The cells [`Self::fit`] needs to leave the last item and the
    /// step's own name whole.
    pub fn least_width(&self) -> usize {
        display_width(&self.shortest()) + display_width(FINISHED)
    }

    /// The last item and the step's own name.
    fn shortest(&self) -> String {
        let step = self.parts.len() - 1;
        self.without(|at| at < step && Some(at) != self.last_item)
    }

    /// The name with `⋯` for its last item's folders.
    fn without_folders(&self) -> StepName {
        let mut name = self.clone();
        if let Some(item) = self.last_item.and_then(|at| name.parts.get_mut(at)) {
            if let Some((_, file)) = item.rsplit_once('/').filter(|(_, file)| !file.is_empty()) {
                *item = format!("{CUT}/{file}");
            }
        }
        name
    }

    /// The name with one `⋯` for each run of parts `cut` picks.
    fn without(&self, cut: impl Fn(usize) -> bool) -> String {
        let mut kept: Vec<&str> = Vec::new();
        for (at, part) in self.parts.iter().enumerate() {
            if !cut(at) {
                kept.push(part);
            } else if at == 0 || !cut(at - 1) {
                kept.push(CUT);
            }
        }
        kept.join(SEPARATOR)
    }
}

/// The name of `row`'s step. Below the phase, loops and parallel
/// sections aren't named, but for a loop inside another loop's pass.
pub(crate) fn step_name(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
) -> StepName {
    let mut name = StepName {
        parts: Vec::new(),
        last_item: None,
    };
    // The run's own root has no name of its own to give a step.
    let start = row.path.find('.').map_or(0, |at| at + 1);
    let ends = row.path[start..]
        .match_indices('.')
        .map(|(at, _)| start + at)
        .chain([row.path.len()]);
    let mut from = start;
    for end in ends {
        let (path, segment) = (&row.path[..end], &row.path[from..end]);
        from = end + 1;
        let itself = end == row.path.len();
        if let (Some(index), Some((loop_path, _))) = (pass_index(segment), path.rsplit_once('.')) {
            name.last_item = Some(name.parts.len());
            name.parts
                .push(pass_name(loop_path, index, flat, plan, model, state));
        } else if itself {
            name.parts.push(own_name(row, segment, flat));
        } else if name.parts.is_empty()
            || is_named_container(path, name.last_item.is_some(), &row.path[end..], plan)
        {
            name.parts.push(segment.to_string());
        }
    }
    name
}

fn own_name(row: &Row, segment: &str, flat: &BTreeMap<String, NodeMeta>) -> String {
    let branch = flat.get(&row.path).and_then(|node| node.branch.as_deref());
    match (row.kind, branch) {
        (RowKind::If, Some(branch)) => format!("{segment} → {branch}"),
        // Its path is only its first step's.
        (RowKind::QuickSteps, _) => row.label.clone(),
        _ => segment.to_string(),
    }
}

fn is_named_container(path: &str, in_a_pass: bool, inside: &str, plan: &PlanTree) -> bool {
    let kind = plan
        .match_path(path)
        .and_then(|found| found.entries.first())
        .map(|entry| &entry.kind);
    match kind {
        Some(PlanEntryKind::Loop { .. }) => in_a_pass,
        Some(PlanEntryKind::Dynamic { flow }) => *flow == Flow::Chain,
        Some(_) => true,
        // Without a plan, only the pass after it tells a loop.
        None => {
            let next = inside.trim_start_matches('.').split('.').next();
            in_a_pass || next.and_then(pass_index).is_none()
        }
    }
}

fn pass_name(
    loop_path: &str,
    index: u64,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
) -> String {
    crate::screens::tape_pass_label(model, loop_path, index, flat.get(loop_path))
        .or_else(|| model.waiting_pass_name(loop_path, index, plan, state?))
        .unwrap_or_else(|| crate::rail::pass_number(index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PLAN: &str = r#"
name: main
interface:
  inputs:
    repos: {type: array}
    topics: {type: array}
effects:
  - {type: prompt, name: ask, template: hi}
  - type: loop
    name: topics
    each: {in: input.topics, as: topic}
    body:
      - {type: prompt, name: draft, template: hi}
  - type: dynamic
    name: build
    flow: chain
    effects:
      - type: loop
        name: repos
        flow: tree
        max_concurrency: 2
        each: {in: input.repos, as: repo}
        label: "{{repo.name}}"
        body:
          - type: loop
            name: edit_files
            each: {in: repo.files, as: file}
            body:
              - {type: prompt, name: edit, template: hi}
          - type: if
            name: clean_first
            if: {mode: cel, expr: "true"}
            then:
              - {type: prompt, name: clean, template: hi}
  - type: dynamic
    name: check
    flow: chain
    effects:
      - type: dynamic
        name: sweep
        flow: tree
        max_concurrency: 2
        effects:
          - {type: prompt, name: typed, template: hi}
          - {type: prompt, name: linted, template: hi}
"#;

    fn plan() -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.yml");
        std::fs::write(&main, PLAN).unwrap();
        let program = crate::plan::compile(&main, None, &indexmap::IndexMap::new()).unwrap();
        PlanTree::from_program(&program)
    }

    fn state() -> Value {
        json!({
            "input": {
                "topics": ["roof", {"name": "wall"}],
                "repos": [{"name": "repo-a", "files": ["src/guard.cs", "src/orders/mapper.cs"]}],
            },
            "prime": {"value": null, "meta": {},
                "topics": {"value": null, "meta": {"pass_labels": ["the roof", null]}},
                "build": {"value": null, "meta": {}, "repos": {
                    "value": null, "meta": {"pass_labels": ["repo-a"]},
                    "iter_0": {"clean_first": {"value": null, "meta": {"branch": "then"}}},
                }},
            },
        })
    }

    fn named_in(state: &Value, plan: &PlanTree, path: &str, kind: RowKind) -> StepName {
        let row = Row {
            path: path.to_string(),
            depth: 1,
            label: "3 quick steps".to_string(),
            kind,
            status: crate::model::RowStatus {
                kind: crate::model::StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: false,
        };
        let flat = crate::model::flatten_state(state);
        step_name(&row, &flat, plan, &RunModel::new(), Some(state))
    }

    fn named(path: &str, kind: RowKind) -> String {
        whole(&named_in(&state(), &plan(), path, kind))
    }

    fn whole(name: &StepName) -> String {
        let text = name.fit(usize::MAX, 0, 0).text;
        text.strip_suffix(FINISHED).unwrap().to_string()
    }

    const EDIT: &str = "prime.build.repos.iter_0.edit_files.iter_1.edit";

    #[test]
    fn a_step_with_no_loop_above_it_is_named_by_its_phase_and_itself() {
        assert_eq!(named("prime.ask", RowKind::Prompt), "ask");
        assert_eq!(named("prime.build", RowKind::Dynamic), "build");
        // `sweep` is a parallel section.
        assert_eq!(
            named("prime.check.sweep.typed", RowKind::Prompt),
            "check › typed"
        );
    }

    #[test]
    fn a_pass_is_named_by_its_label_else_its_item_else_its_number() {
        let named = |labels: Value, topics: Value| {
            let mut state = state();
            state["prime"]["topics"]["meta"]["pass_labels"] = labels;
            state["input"]["topics"] = topics;
            let path = "prime.topics.iter_1.draft";
            whole(&named_in(&state, &plan(), path, RowKind::Prompt))
        };
        assert_eq!(
            named(json!([null, "the wall"]), json!(["roof", "wall"])),
            "topics › the wall › draft"
        );
        assert_eq!(
            named(json!([null, null]), json!(["roof", "wall"])),
            "topics › wall › draft"
        );
        assert_eq!(
            named(json!([null, null]), json!(["roof", {"name": "wall"}])),
            "topics › pass 2 › draft"
        );
    }

    #[test]
    fn a_pass_that_is_the_newest_step_is_named_as_a_pass() {
        assert_eq!(
            named("prime.build.repos.iter_0", RowKind::Loop),
            "build › repo-a"
        );
    }

    /// Of two loops, one inside the other's pass, the inner is named.
    #[test]
    fn a_step_in_nested_loops_is_named_by_both_items() {
        assert_eq!(
            named(EDIT, RowKind::Prompt),
            "build › repo-a › edit_files › src/orders/mapper.cs › edit"
        );
    }

    #[test]
    fn an_if_is_named_with_its_branch_and_quick_steps_by_their_count() {
        let clean_first = "prime.build.repos.iter_0.clean_first";
        assert_eq!(
            named(clean_first, RowKind::If),
            "build › repo-a › clean_first → then"
        );
        let clean = format!("{clean_first}.clean");
        assert_eq!(
            named(&clean, RowKind::Prompt),
            "build › repo-a › clean_first › clean"
        );
        assert_eq!(
            named(&clean, RowKind::QuickSteps),
            "build › repo-a › clean_first › 3 quick steps"
        );
    }

    #[test]
    fn without_a_plan_a_step_is_named_without_iter_n() {
        let state = json!({"prime": {}});
        let name = named_in(&state, &PlanTree::empty(), EDIT, RowKind::Prompt);
        assert_eq!(whole(&name), "build › pass 1 › edit_files › pass 2 › edit");
    }

    #[test]
    fn a_name_is_cut_from_the_middle_then_loses_its_tokens_its_phase_and_its_age() {
        let name = named_in(&state(), &plan(), EDIT, RowKind::Prompt);
        // The glyph takes 3 of the line's cells, ` · 0.4s ago` 11.
        let fit = |columns: usize, tokens| {
            let fitted = name.fit(columns - 3, tokens, 11);
            (fitted.text, fitted.with_tokens, fitted.with_age)
        };
        let whole = "build › repo-a › edit_files › src/orders/mapper.cs › edit finished";
        let short = "build › ⋯ › src/orders/mapper.cs › edit finished";
        assert_eq!(fit(120, 14), (whole.to_string(), true, true));
        assert_eq!(fit(80, 14), (short.to_string(), true, true));
        assert_eq!(fit(80, 0), (whole.to_string(), true, true));
        assert_eq!(fit(75, 14), (short.to_string(), false, true));
        let shortest = "⋯ › src/orders/mapper.cs › edit finished";
        assert_eq!(fit(60, 14), (shortest.to_string(), false, true));
        assert_eq!(fit(50, 14), (shortest.to_string(), false, false));
        assert_eq!(name.least_width(), 40);
        assert_eq!(fit(43, 14), (shortest.to_string(), false, false));
    }

    #[test]
    fn a_name_too_wide_for_the_line_loses_its_items_folders_then_its_end() {
        let name = named_in(&state(), &plan(), EDIT, RowKind::Prompt);
        let fit = |width| name.fit(width, 14, 11).text;
        assert_eq!(fit(39), "⋯ › ⋯/mapper.cs › edit finished");
        assert_eq!(fit(31), "⋯ › ⋯/mapper.cs › edit finished");
        assert_eq!(fit(30), "⋯ › ⋯/mapper.cs › edit finish⋯");
        assert_eq!(fit(17), "⋯ › ⋯/mapper.cs ⋯");
        assert_eq!(fit(0), "");
    }

    #[test]
    fn an_item_of_wide_characters_is_cut_by_its_cells() {
        let mut state = state();
        state["input"]["repos"][0]["files"][1] = json!("源代码/订单.cs");
        let name = named_in(&state, &plan(), EDIT, RowKind::Prompt);
        let fit = |width| name.fit(width, 14, 11).text;
        // `源代码/订单.cs` is 9 characters in 14 cells.
        assert_eq!(name.least_width(), 34);
        assert_eq!(fit(34), "⋯ › 源代码/订单.cs › edit finished");
        assert_eq!(fit(33), "⋯ › ⋯/订单.cs › edit finished");
        assert_eq!(fit(27), "⋯ › ⋯/订单.cs › edit finis⋯");
        assert_eq!(fit(11), "⋯ › ⋯/订单⋯");
        // The one cell left beside `⋯` is too narrow for `单`.
        assert_eq!(fit(10), "⋯ › ⋯/订⋯");
    }

    #[test]
    fn a_name_keeps_its_last_item_with_steps_between_it_and_its_own() {
        let clean = "prime.build.repos.iter_0.clean_first.clean";
        let name = named_in(&state(), &plan(), clean, RowKind::Prompt);
        let fit = |width| name.fit(width, 14, 11).text;
        assert_eq!(fit(50), "build › repo-a › ⋯ › clean finished");
        assert_eq!(fit(44), "⋯ › repo-a › ⋯ › clean finished");
    }
}
