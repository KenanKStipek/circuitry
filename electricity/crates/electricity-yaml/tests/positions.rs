//! [`electricity_yaml::compose_with_positions`]: every node covers its own
//! characters, in every notation, and a scalar's text leads back to them.

use electricity_yaml::{
    Document, Kind, Node, Style, compose_json_with_positions, compose_with_positions, load_yaml,
};

/// Every node as `path: "its characters"`, in document order.
fn covered(text: &str) -> Vec<String> {
    fn walk(document: &Document, node: &Node, path: &str, out: &mut Vec<String>) {
        out.push(format!(
            "{path}: {:?}",
            &document.text()[node.range.clone()]
        ));
        match &node.kind {
            Kind::Mapping { pairs, .. } => {
                for (key, value) in pairs {
                    let name = key.text().unwrap_or("?");
                    walk(document, key, &format!("{path}.{name}(key)"), out);
                    walk(document, value, &format!("{path}.{name}"), out);
                }
            }
            Kind::Sequence { items, .. } => {
                for (index, item) in items.iter().enumerate() {
                    walk(document, item, &format!("{path}[{index}]"), out);
                }
            }
            Kind::Scalar { .. } | Kind::Alias { .. } => {}
        }
    }
    let document = compose_with_positions(text);
    let mut out = Vec::new();
    walk(
        &document,
        document.root.as_ref().expect("a root"),
        "",
        &mut out,
    );
    out.retain(|line| !line.contains("(key)"));
    out.remove(0);
    out
}

#[test]
fn a_node_covers_its_own_characters_not_the_comments_and_blank_lines_after_it() {
    assert_eq!(
        covered("a: x # c\n\n# d\nb:\n  - 1\n\n  # e\n  - k: v\n\nc: 2\n"),
        [
            ".a: \"x\"",
            ".b: \"- 1\\n\\n  # e\\n  - k: v\"",
            ".b[0]: \"1\"",
            ".b[1]: \"k: v\"",
            ".b[1].k: \"v\"",
            ".c: \"2\"",
        ]
    );
}

#[test]
fn block_and_folded_scalars_start_at_their_sign_and_end_at_their_last_text() {
    assert_eq!(
        covered(
            "a: |-\n  l1\n  l2\n\n# c\nb: >+ # why\n\n  f\n   g\n\nc: |\nd: e\n  f\n\n  g   \n"
        ),
        [
            ".a: \"|-\\n  l1\\n  l2\"",
            ".b: \">+ # why\\n\\n  f\\n   g\"",
            ".c: \"|\"",
            ".d: \"e\\n  f\\n\\n  g\"",
        ]
    );
}

#[test]
fn flow_collections_include_their_signs_and_a_missing_value_is_an_empty_place() {
    let text = "a: { b: 1, 'c': [x, {d}, ], }\ne:\nf: ~\ng:\n  -\n  - h\n{z: 1}: 2\n";
    assert_eq!(
        covered(text),
        [
            ".a: \"{ b: 1, 'c': [x, {d}, ], }\"",
            ".a.b: \"1\"",
            ".a.c: \"[x, {d}, ]\"",
            ".a.c[0]: \"x\"",
            ".a.c[1]: \"{d}\"",
            ".a.c[1].d: \"\"",
            ".e: \"\"",
            ".f: \"~\"",
            ".g: \"-\\n  - h\"",
            ".g[0]: \"\"",
            ".g[1]: \"h\"",
            ".?: \"2\"",
        ]
    );
    let document = compose_with_positions(text);
    let empty = &document.root.as_ref().unwrap().pairs()[1].1;
    let place = document.position(empty.range.start);
    assert_eq!((place.line, place.column), (1, 2));
}

#[test]
fn an_alias_covers_the_place_where_it_is_used() {
    let text = "base: &b !!map\n  k: &v 1\nuse: *b\nmerged:\n  <<: *b\n  l: *v\nempty: &e\n";
    assert_eq!(
        covered(text),
        [
            ".base: \"k: &v 1\"",
            ".base.k: \"1\"",
            ".use: \"*b\"",
            ".merged: \"<<: *b\\n  l: *v\"",
            ".merged.<<: \"*b\"",
            ".merged.l: \"*v\"",
            ".empty: \"\"",
        ]
    );
    let document = compose_with_positions(text);
    let pairs = document.root.as_ref().unwrap().pairs();
    assert!(pairs[1].1.is_alias());
    assert_eq!(pairs[1].1.pairs()[0].1.text(), Some("1"));
    assert!(pairs[2].1.pairs()[0].0.is_merge_key());
    // `<<` is read into the value, as a run reads it.
    assert_eq!(document.value(), load_yaml(text).unwrap());
}

#[test]
fn offsets_are_in_the_text_as_given() {
    let text = "\u{feff}naïve: \"é😀\"\r\nb:\r\n\t\r\n  - x\rc: 1\r\n";
    let document = compose_with_positions(text);
    assert_eq!(document.error, None);
    let mut found = Vec::new();
    for (key, value) in document.root.as_ref().unwrap().pairs() {
        for node in [key, value] {
            let span = document.span(&node.range);
            found.push((
                span.start.line,
                span.start.column,
                &text[span.start.offset..span.end.offset],
            ));
        }
    }
    assert_eq!(
        found,
        [
            (0, 0, "naïve"),
            (0, 7, "\"é😀\""),
            (1, 0, "b"),
            (3, 2, "- x"),
            (4, 0, "c"),
            (4, 3, "1"),
        ]
    );
}

/// Each `<N>` in a scalar's text, and the characters it leads to.
#[track_caller]
fn leads_back(text: &str, looked_for: &[&str]) {
    let document = compose_with_positions(text);
    assert_eq!(document.error, None, "{text}");
    let node = &document.root.as_ref().unwrap().pairs()[0].1;
    let map = document.text_map(node).unwrap();
    let read = node.text().unwrap();
    for looked in looked_for {
        let at = read
            .find(looked)
            .unwrap_or_else(|| panic!("{looked:?} in {read:?}"));
        let source = map.source(at..at + looked.len());
        assert_eq!(&document.text()[source], *looked, "in {text:?}");
    }
}

#[test]
fn a_place_in_a_scalars_text_leads_back_to_the_file() {
    leads_back(
        "a: |\n\n    one\n      two é\n\n    three\nb: 1\n",
        &["one", "  two é", "é", "three"],
    );
    leads_back("a: |2\n    one\n   two\n", &["  one", " two"]);
    leads_back(
        "a: >-\n  one\n  two\n\n\n  three\n    four\n  five\n",
        &["one", "two", "three", "  four", "five"],
    );
    leads_back(
        "a: one\n  two  three\n\n  four\n",
        &["one", "two  three", "four"],
    );
    leads_back(
        "a: 'it''s one\n  two\n\n  three'\n",
        &["it", "s one", "two", "three"],
    );
    leads_back(
        "a: \"\\u00e9 one\\n \\\"two\\x41\\\n   \\ three\n\n\n  four\"\n",
        &[" one", "two", "three", "four"],
    );
    let document = compose_with_positions("a: \"x\\ty\"\n");
    let node = &document.root.as_ref().unwrap().pairs()[0].1;
    let map = document.text_map(node).unwrap();
    assert_eq!(&document.text()[map.source(1..2)], "\\t");
    assert_eq!(&document.text()[map.source(0..3)], "x\\ty");
    assert!(matches!(
        node.kind,
        Kind::Scalar {
            style: Style::DoubleQuoted,
            ..
        }
    ));
}

#[test]
fn a_broken_text_gives_what_was_read_before_it_and_how_far_that_is() {
    let text = "name: x\neffects:\n  - type: tool\n    name: a\n  - type: \"prompt\n";
    let document = compose_with_positions(text);
    assert_eq!(document.error, Some(load_yaml(text).unwrap_err()));
    assert_eq!(document.read_to().line, 4);
    let root = document.root.as_ref().unwrap();
    assert_eq!(root.pairs().len(), 2);
    let steps = root.pairs()[1].1.items();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].pairs()[1].1.text(), Some("a"));
    assert_eq!(steps[1].pairs()[0].0.text(), Some("type"));
    assert!(document.value().as_dict().is_some());

    for broken in [
        "a: [1, 2",
        "a: b: c",
        "a: @x",
        "a: *nope",
        "a: &a [*a]",
        "\u{0}",
    ] {
        let document = compose_with_positions(broken);
        assert!(load_yaml(broken).is_err(), "{broken:?}");
        let _ = document.value();
    }
    let flow = compose_with_positions("a: [1, {b: 2");
    let list = &flow.root.as_ref().unwrap().pairs()[0].1;
    assert_eq!(list.items().len(), 2);
    assert_eq!(&flow.text()[list.range.clone()], "[1, {b: 2");
}

#[test]
fn nothing_no_document_and_too_deep_are_no_panic() {
    assert!(compose_with_positions("").root.is_none());
    assert!(compose_with_positions("# only a comment").root.is_none());
    assert!(compose_with_positions("--- a\n--- b\n").error.is_some());
    assert_eq!(covered("%YAML 1.1\n--- # c\na: 1\n...\n"), [".a: \"1\""]);
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut deep = String::new();
            for level in 0..2000 {
                deep.push_str(&" ".repeat(level));
                deep.push_str("a:\n");
            }
            let document = compose_with_positions(&deep);
            assert!(document.error.is_some());
            let _ = document.value();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Over every text the loader is tested with and every bundled document: the
/// tree holds the value a run reads, and each character of a scalar leads to
/// the same character in the file, apart from escapes and folds.
#[test]
fn the_tree_and_the_loader_read_the_same_text() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let corpus = std::fs::read_to_string(manifest.join("tests/golden/corpus.json")).unwrap();
    let corpus: serde_json::Value = serde_json::from_str(&corpus).unwrap();
    let mut texts: Vec<String> = corpus
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|case| case["yaml"].as_str().map(str::to_string))
        .collect();
    assert!(texts.len() > 100, "the corpus holds its texts under `yaml`");
    let mut folders = vec![manifest.join("../../../src/circuitry/curation")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "yml") {
                texts.push(std::fs::read_to_string(path).unwrap());
            }
        }
    }
    for text in &texts {
        let document = compose_with_positions(text);
        if let Ok(value) = load_yaml(text) {
            assert_eq!(document.error, None, "{text:?}");
            if !format!("{value:?}").contains("NaN") {
                assert_eq!(document.value(), value, "{text:?}");
            }
        }
        if let Some(root) = &document.root {
            check_scalars(&document, root);
        }
    }
}

fn check_scalars(document: &Document, node: &Node) {
    match &node.kind {
        Kind::Mapping { pairs, .. } => {
            for (key, value) in pairs {
                check_scalars(document, key);
                check_scalars(document, value);
            }
        }
        Kind::Sequence { items, .. } => items.iter().for_each(|item| check_scalars(document, item)),
        Kind::Alias { .. } => {}
        // A block of only blanks has no line to measure the indentation by.
        Kind::Scalar { text, .. } if text.trim().is_empty() => {}
        Kind::Scalar { text, .. } => {
            let map = document.text_map(node).unwrap();
            for (at, ch) in text.char_indices() {
                let source = map.source(at..at + ch.len_utf8());
                let source = &document.text()[source];
                assert!(
                    source.starts_with(ch)
                        || source.starts_with(['\\', ' ', '\t', '\n'])
                        || (ch == '\n' && source.is_empty()),
                    "{ch:?} of {text:?} leads to {source:?}"
                );
            }
        }
    }
}

/// JSON holds what YAML refuses, half a surrogate pair for one, and reads
/// some words as something else.
#[test]
fn a_json_text_is_read_as_json() {
    for text in [
        r#"{"a": "\ud83d\ude00 x \uD83D\uDE00\ud83d\ude01", "b": "after"}"#,
        r#"{"half": "\ud83d x", "other half": "\ude00", "swapped": "\ude00\ud83d!"}"#,
        r#"{"no pair": "\\ud83d\\ude00", "one": "\\\ud83d\ude00", "\ud83d\ude00": ["\u00e9\/\"\\"]}"#,
        "{\"deleted\": \"\u{7f}é\u{80}\u{9f}\u{ffff}\u{fffe}😀\", \"breaks\": \"a\u{85}b\u{2028}c\"}",
        r#"{"a":1e5,"b":[1E400,-1.5e-3,-7,0,-0],"c":"1e5","d":"12:30","e":"yes","f":null,"g":true}"#,
        "{\r\n\t\"a\" : [\r\n\t\t1,\t{\"b\": \"  two  spaces \\n\"}\r\n\t],\r\n\t\"<<\": {\"=\": \"# x: y\"}\r\n}\r\n",
        "\n[]\n",
    ] {
        let document = compose_json_with_positions(text);
        assert_eq!(document.error, None, "{text:?}");
        assert_eq!(document.read_to().offset, text.len(), "{text:?}");
        assert_eq!(
            document.value(),
            electricity_json::load_json(text).unwrap(),
            "{text:?}"
        );
        check_scalars(&document, document.root.as_ref().unwrap());
    }

    let text = r#"{"a": "é\ud83d\ude00{{b}}"}"#;
    let document = compose_json_with_positions(text);
    let value = &document.root.as_ref().unwrap().pairs()[0].1;
    assert_eq!(value.text(), Some("é😀{{b}}"));
    let map = document.text_map(value).unwrap();
    assert_eq!(&document.text()[map.source(2..6)], r"\ud83d\ude00");
    assert_eq!(&document.text()[map.source(6..11)], "{{b}}");
}
