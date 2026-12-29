//! The page's tests, its drawing's snapshots and `pnpm dev` run without this crate, on a copy of
//! what it answers. `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.

use std::path::Path;

use serde::Serialize;
use studio_core::document::{self, Flow, Inspection, Severity};

fn inspect(text: &str) -> Inspection {
    document::inspect(Path::new(""), "document.yml", text, None)
}

#[derive(Serialize)]
struct Recorded {
    /// `learn/loop` for a bundled document, `issue` for one from `tests/drawings`.
    name: String,
    text: String,
    inspection: Inspection,
}

fn documents(folder: &Path, prefix: &str, found: &mut Vec<Recorded>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        let name = format!("{prefix}{name}");
        if path.is_dir() {
            documents(&path, &format!("{name}/"), found);
        } else if path.extension().is_some_and(|ext| ext == "yml") {
            let text = std::fs::read_to_string(&path)
                .unwrap()
                .replace("\r\n", "\n");
            found.push(Recorded {
                inspection: inspect(&text),
                name,
                text,
            });
        }
    }
}

fn all_documents() -> Vec<Recorded> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    documents(
        &here.join("../../../src/circuitry/curation"),
        "",
        &mut found,
    );
    assert_eq!(found.len(), 28);
    documents(&here.join("tests/drawings"), "", &mut found);
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// `issue` while somebody writes in it, with the mistakes that one makes.
fn edited_documents() -> Vec<Recorded> {
    let issue = include_str!("drawings/issue.yml").replace("\r\n", "\n");
    [
        ("a misspelt key", "max_iterations: 3", "max_iteratoins: 3"),
        ("a renamed step", "name: patch", "name: change"),
        (
            "half a line",
            "max_effects: 4\n",
            "max_effects: 4\n        effec\n",
        ),
    ]
    .map(|(name, before, after)| {
        assert_eq!(issue.matches(before).count(), 1);
        let text = issue.replace(before, after);
        Recorded {
            name: name.to_string(),
            inspection: inspect(&text),
            text,
        }
    })
    .into()
}

/// One line for each document. What electricity can't run is said with its version, which is no
/// reason to record everything again with every release.
fn assert_recorded(file: &str, documents: &[Recorded]) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../app/src/core")
        .join(file);
    let documents: Vec<_> = documents
        .iter()
        .map(|document| serde_json::to_string(document).unwrap())
        .collect();
    let now = format!("[\n{}\n]\n", documents.join(",\n")).replace(
        concat!("electricity ", env!("CARGO_PKG_VERSION"), " is"),
        "electricity 0.0.0 is",
    );
    if std::env::var_os("UPDATE_RECORDED").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    let recorded = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        recorded.replace("\r\n", "\n") == now,
        "{file} isn't what `inspect` says now: UPDATE_RECORDED=1 writes it again"
    );
}

#[test]
fn the_pages_recorded_documents_are_these() {
    assert_recorded("recorded-documents.json", &all_documents());
    assert_recorded("recorded-edits.json", &edited_documents());
}

/// The tools whose parameters the page's tests need. All of them would be most of the recording.
const RECORDED_TOOLS: [&str; 13] = [
    "7z",
    "ask",
    "email_smtp",
    "fs",
    "http",
    "json",
    "notion",
    "regex",
    "systemone",
    "tar",
    "uuid",
    "vector_search",
    "weather",
];

fn is_recorded(set: &str) -> bool {
    let tool = set.strip_prefix("tool.params.");
    let name = tool.and_then(|tool| tool.split('.').next());
    name.is_none_or(|name| RECORDED_TOOLS.contains(&name))
}

/// The keys and the examples, as the page's stand-in for the app answers with them.
#[test]
fn the_pages_recorded_vocabulary_is_this() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../app/src/core/recorded-vocabulary.json"
    );
    let mut vocabulary = studio_core::vocabulary::vocabulary();
    vocabulary.retain(|set, _| is_recorded(set));
    let now = serde_json::json!({
        "vocabulary": vocabulary,
        "examples": studio_core::examples::all(),
        "empty": studio_core::examples::EMPTY,
    });
    let now = format!("{now}\n");
    if std::env::var_os("UPDATE_RECORDED").is_some() {
        std::fs::write(path, &now).unwrap();
    }
    let recorded = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        recorded.replace("\r\n", "\n") == now,
        "recorded-vocabulary.json isn't what the core says now: UPDATE_RECORDED=1 writes it again"
    );
}

/// `write.spec.ts` types this step from nothing with what the editor offers.
#[test]
fn a_step_that_is_typed_with_what_is_offered_has_no_problems() {
    let step = include_str!("typed-step.yml");
    let problems = |text: &str| inspect(text).problems.len();
    assert_eq!(problems(step), 0);
    assert_ne!(problems(&step.replace("parent_id", "page_id")), 0);
}

/// Only `mistakes` is meant to have some.
#[test]
fn the_drawings_documents_are_right() {
    let documents = all_documents().into_iter();
    let wrong: Vec<_> = documents
        .filter(|document| document.name != "mistakes")
        .flat_map(|document| {
            let problems = document.inspection.problems.into_iter();
            let errors = problems.filter(|problem| problem.severity == Severity::Error);
            errors.map(move |error| format!("{}: {}", document.name, error.message))
        })
        .collect();
    assert_eq!(wrong, [] as [String; 0]);
}

#[test]
fn a_step_says_how_its_steps_run_what_it_goes_over_and_which_tool_it_runs() {
    let steps = |text: &str| inspect(text).outline.steps;
    let found = steps(
        "effects:\n\
         - &t {type: dynamic, flow: tree, effects: [{type: tool, provider: fs}]}\n\
         - *t\n\
         - {<<: *t, name: again}\n\
         - {type: loop, flow: tot, each: {in: input.all, as: one}, body: []}\n\
         - {type: loop, each: {in: [1, 2]}}\n\
         - {type: dynamic, flow: chain}\n",
    );
    let flows: Vec<_> = found.iter().map(|step| step.flow).collect();
    use Flow::{Chain, Tree};
    assert_eq!(flows, [Tree, Tree, Tree, Tree, Chain, Chain]);
    for step in &found[..3] {
        assert_eq!(step.steps[0].provider.as_deref(), Some("fs"));
    }
    let each: Vec<_> = found.iter().filter_map(|step| step.each.clone()).collect();
    assert_eq!(each[0].r#in.as_deref(), Some("input.all"));
    assert_eq!(each[0].r#as, "one");
    assert_eq!(each[1].r#in, None);
    assert_eq!(each[1].r#as, "item");
    assert_eq!(inspect("flow: tree\neffects: []\n").outline.flow, Tree);
}

#[test]
fn a_flow_is_read_under_its_old_name_where_a_run_does() {
    let flows = |text: &str| {
        let outline = inspect(text).outline;
        let steps = outline.steps.iter().map(|step| step.flow);
        (outline.flow, steps.collect::<Vec<_>>())
    };
    use Flow::{Chain, Tree};
    let found = flows(
        "strategy: tree\n\
         effects:\n\
         - {type: dynamic, strategy: tot, effects: []}\n\
         - {type: dynamic, flow: '', strategy: tree, effects: []}\n\
         - {type: dynamic, flow: chain, strategy: tree, effects: []}\n\
         - {type: loop, strategy: tree, body: []}\n",
    );
    assert_eq!(found, (Tree, vec![Tree, Tree, Chain, Chain]));
}

#[test]
fn a_loop_says_how_many_passes_it_makes_before_it_asks() {
    let found = inspect(
        "effects:\n\
         - &l {type: loop, min_iterations: 2, while: {mode: cel, expr: 'true'}, body: []}\n\
         - {<<: *l, min_iterations: '1'}\n\
         - {<<: *l, name: same}\n\
         - {<<: *l, min_iterations: null}\n\
         - {type: dynamic, min_iterations: 1}\n",
    );
    let least = found.outline.steps.iter().map(|step| step.min_iterations);
    assert_eq!(
        least.collect::<Vec<_>>(),
        [Some(2), Some(1), Some(2), None, None]
    );
}

#[test]
fn of_a_key_that_is_there_twice_the_last_is_read() {
    let found = inspect(
        "effects:\n\
         - {type: tool, name: old, provider: old}\n\
         effects:\n\
         - {type: tool, name: new, provider: fs}\n\
         - {type: dynamic, flow: chain, flow: tree, effects: []}\n",
    );
    let steps = found.outline.steps;
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].name.as_ref().unwrap().text, "new");
    assert_eq!(steps[0].provider.as_deref(), Some("fs"));
    assert_eq!(steps[1].flow, Flow::Tree);
}

/// A few lines of aliases that stand for billions of steps, or of mappings to look for a key in.
#[test]
fn a_text_that_grows_without_end_is_given_up_on() {
    let mut steps = String::from("a0: &a0 {type: loop, name: x, body: []}\n");
    let mut merges = String::from("m0: &m0 {k: v}\n");
    for level in 1..40 {
        let ten = |name: &str| format!("*{name}{}, ", level - 1).repeat(10);
        steps += &format!(
            "a{level}: &a{level} {{type: loop, name: x, body: [{}]}}\n",
            ten("a")
        );
        merges += &format!("m{level}: &m{level} {{<<: [{}], k{level}: v}}\n", ten("m"));
    }
    steps += "effects: [*a39]\n";
    merges += "effects: [{type: yield, name: y, <<: *m39}]\n";
    for text in [steps, merges] {
        let (answer, answered) = std::sync::mpsc::channel();
        std::thread::spawn(move || answer.send(inspect(&text).problems.len()));
        let problems = answered.recv_timeout(std::time::Duration::from_secs(30));
        assert_eq!(problems, Ok(1));
    }
}

#[test]
fn a_text_with_a_mistake_has_an_outline_as_far_as_it_goes() {
    let found = inspect("effects:\n  - type: prompt\n    name: hello\n    template: \"Hel");
    assert_eq!(found.problems.len(), 1);
    assert_eq!(found.outline.steps.len(), 1);
    assert!(found.outline.read_to.is_some());
}
