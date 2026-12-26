//! The page's tests, its drawing's snapshots and `pnpm dev` run without this crate, on a copy of
//! what it answers. `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.

use std::path::Path;

use serde::Serialize;
use studio_core::document::{Flow, Inspection, Severity, inspect};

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

#[test]
fn the_pages_recorded_documents_are_these() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../app/src/core/recorded-documents.json"
    );
    // One line for each document.
    let documents: Vec<_> = all_documents()
        .iter()
        .map(|document| serde_json::to_string(document).unwrap())
        .collect();
    let now = format!("[\n{}\n]\n", documents.join(",\n"));
    if std::env::var_os("UPDATE_RECORDED").is_some() {
        std::fs::write(path, &now).unwrap();
    }
    let recorded = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        recorded.replace("\r\n", "\n") == now,
        "recorded-documents.json isn't what `inspect` says now: UPDATE_RECORDED=1 writes it again"
    );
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
fn a_text_with_a_mistake_has_an_outline_as_far_as_it_goes() {
    let found = inspect("effects:\n  - type: prompt\n    name: hello\n    template: \"Hel");
    assert_eq!(found.problems.len(), 1);
    assert_eq!(found.outline.steps.len(), 1);
    assert!(found.outline.read_to.is_some());
}
