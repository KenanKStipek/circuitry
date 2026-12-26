//! `electricity-yaml` finds every node where `cof` finds it:
//! `golden/positions_corpus.json`, written from `core/positions.py` by
//! `scripts/generate_positions_corpus.py`.

use electricity_yaml::{Document, Kind, Node, compose_with_positions};
use sha2::{Digest, Sha256};
use std::ops::Range;

fn place(document: &Document, range: &Range<usize>) -> String {
    let span = document.span(range);
    format!(
        "{}:{}@{}-{}:{}@{}",
        span.start.line,
        span.start.column,
        span.start.offset,
        span.end.line,
        span.end.column,
        span.end.offset
    )
}

fn walk(document: &Document, node: &Node, path: &str, lines: &mut Vec<String>) {
    let star = if node.is_alias() { "*" } else { "" };
    let shown = if path.is_empty() { "." } else { path };
    let mut line = format!("{shown} {star}{}", place(document, &node.range));
    if let Kind::Scalar { text, .. } = &node.kind {
        let map = document.text_map(node).expect("a scalar");
        let mut at = 0;
        for word in text.split([' ', '\t', '\n']) {
            if !word.is_empty() {
                line.push(' ');
                line.push_str(&place(document, &map.source(at..at + word.len())));
            }
            at += word.len() + 1;
        }
    }
    lines.push(line);
    match &node.kind {
        Kind::Sequence { items, .. } => {
            for (index, item) in items.iter().enumerate() {
                walk(document, item, &format!("{path}[{index}]"), lines);
            }
        }
        Kind::Mapping { pairs, .. } => {
            for (index, (key, value)) in pairs.iter().enumerate() {
                walk(document, key, &format!("{path}.{index}k"), lines);
                walk(document, value, &format!("{path}.{index}v"), lines);
            }
        }
        Kind::Scalar { .. } | Kind::Alias { .. } => {}
    }
}

fn lines_of(text: &str) -> Vec<String> {
    let document = compose_with_positions(text);
    assert_eq!(document.error, None, "{text:?}");
    let mut lines = Vec::new();
    if let Some(root) = &document.root {
        walk(&document, root, "", &mut lines);
    }
    lines
}

#[test]
fn both_engines_find_every_node_and_every_word_at_the_same_place() {
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("golden/positions_corpus.json")).unwrap();
    let mut wrong = Vec::new();
    for case in corpus["texts"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let expected: Vec<&str> = case["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap())
            .collect();
        let found = lines_of(text);
        if found != expected {
            wrong.push(format!("{}\n{found:#?}\n{expected:#?}", case["name"]));
        }
    }
    let curation = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../src/circuitry/curation"
    );
    let bundled = corpus["bundled"].as_object().unwrap();
    assert!(!bundled.is_empty());
    for (name, expected) in bundled {
        let lines = lines_of(&std::fs::read_to_string(format!("{curation}/{name}")).unwrap());
        let digest: String = Sha256::digest(lines.join("\n"))
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if expected["nodes"] != lines.len() || expected["sha256"] != digest.as_str() {
            wrong.push(format!("{name}: {} nodes", lines.len()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
