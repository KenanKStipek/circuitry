//! The path of a value is the names above it, from everywhere (#1095), also in
//! the child of another document, whose templates are rendered twice (#1096).
//! `scripts/generate_state_path_corpus.py` writes the documents, and what each
//! of the readers in them must get; Circuitry's own tests run the same ones.
//!
//! So do `scripts/generate_value_text_corpus.py` and the last test for values
//! that look like tags once YAML has read them: in a child they stay text.

use electricity::run::RunRequest;
use electricity_vm::CancellationToken;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/state_paths.json");
const VALUE_TEXTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/value_texts.json");

fn temp_dir(name: &str) -> PathBuf {
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("electricity-state-paths-{name}-{id}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs *document* and gives what its steps wrote.
async fn run(dir: &Path, document: &Value) -> Value {
    let orchestration_path = dir.join("orchestration.yml");
    fs::write(&orchestration_path, document.to_string()).unwrap();
    let config_path = dir.join("config.json");
    let config = json!({"runtime": {"state": {"record_children": true}}});
    fs::write(&config_path, config.to_string()).unwrap();
    let request = RunRequest {
        config_path: Some(config_path),
        orchestration_path,
        text: None,
        inputs: IndexMap::new(),
        out_path: None,
        pretty: false,
        live_state_path: None,
        events_path: None,
        profile_path: None,
        allow_capabilities: Vec::new(),
        config_warnings: Vec::new(),
        adapter_override: None,
        model_override: None,
        label_override: None,
        armed: true,
        state_path: None,
        resume: false,
        resume_default_out: None,
        force: false,
        steps: Default::default(),
        limits: Default::default(),
        answers: None,
        no_ask: true,
        arguments: None,
        goes_on_with: None,
    };
    let result = electricity::run_orchestration(&request, &CancellationToken::new()).await;
    assert!(result.ok, "{:?}", result.error);
    let state = electricity::out::render_state(&result.state.unwrap(), false).unwrap();
    let mut state: Value = serde_json::from_str(&state).unwrap();
    state["prime"].take()
}

/// *document* as the `inline:` child of a document around it.
fn in_a_child(document: &Value) -> Value {
    let inputs: Map<String, Value> = document["interface"]["inputs"]
        .as_object()
        .unwrap()
        .keys()
        .map(|name| (name.clone(), json!({"from": format!("input.{name}")})))
        .collect();
    let child = json!({
        "type": "use", "name": "child", "inline": document.to_string(), "inputs": inputs,
    });
    json!({"interface": document["interface"], "effects": [child]})
}

/// The value of each reader in a finished state, by name; the last pass counts
/// for one in a loop.
fn add_readers(node: &Value, found: &mut Map<String, Value>) {
    let mut children: Vec<(&String, &Value)> = node.as_object().into_iter().flatten().collect();
    children.sort_by_key(|(name, _)| (name.len(), *name));
    for (name, child) in children {
        let is_reader =
            name.starts_with('r') && name[1..].starts_with(|c: char| c.is_ascii_digit());
        if is_reader && child.is_object() {
            found.insert(name.clone(), child["value"].clone());
        } else if name != "last" && name != "meta" {
            add_readers(child, found);
        }
    }
}

fn assert_readers_got(prime: &Value, expected: &Value, place: &str) {
    let mut got = Map::new();
    add_readers(prime, &mut got);
    for (name, wanted) in expected.as_object().unwrap() {
        let value = got.get(name).unwrap_or(&Value::Null);
        if let Some(wanted) = wanted.get("json") {
            let value: Value = serde_json::from_str(value.as_str().unwrap()).unwrap();
            assert_eq!(&value, wanted, "{place}: {name}");
        } else {
            assert_eq!(value, &wanted["value"], "{place}: {name}");
        }
    }
}

#[tokio::test]
async fn every_reader_gets_what_the_writer_wrote() {
    let cases: Vec<Value> = serde_json::from_str(&fs::read_to_string(GOLDEN).unwrap()).unwrap();
    assert_eq!(cases.len(), 100);
    let dir = temp_dir("corpus");
    for case in &cases {
        let document = &case["document"];
        let name = document["name"].as_str().unwrap();
        let prime = run(&dir, document).await;
        assert_readers_got(&prime, &case["expected"], name);
        let prime = run(&dir, &in_a_child(document)).await;
        assert_readers_got(&prime, &case["expected"], &format!("{name} as a child"));
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_value_in_a_child_is_text_however_it_writes_its_braces() {
    let cases = fs::read_to_string(VALUE_TEXTS).unwrap();
    let cases: Vec<Value> = serde_json::from_str(&cases).unwrap();
    assert_eq!(cases.len(), 40);
    let dir = temp_dir("value-texts");
    for (seed, case) in cases.iter().enumerate() {
        let prime = run(&dir, &case["document"]).await;
        for (name, wanted) in case["expected"].as_object().unwrap() {
            assert_eq!(&prime[name]["value"], wanted, "seed {seed}: {name}");
        }
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// Circuitry has the same limit (`_MOST_PLACES_TRIED`), and the same test.
#[tokio::test]
async fn so_many_places_for_a_value_in_a_child_are_tried() {
    let dir = temp_dir("places");
    for (places, expected) in [(50, "A"), (51, "{{prime.a.value}}")] {
        let mut inline = "effects:\n  - {type: yield, name: a, template: A}\n".to_string();
        let (mut inputs, mut outputs) = (Map::new(), Map::new());
        for n in 0..places {
            inline.push_str(&format!(
                "  {{{{{{input.s{n}}}}}}}\n  - {{type: yield, name: k{n}, template: K}}\n"
            ));
            let step = format!("- {{type: yield, name: s{n}, template: '{{{{prime.a.value}}}}'}}");
            inputs.insert(format!("s{n}"), json!({"type": "string", "default": step}));
            outputs.insert(format!("s{n}"), json!(format!("prime.s{n}.value")));
        }
        let child = json!({"type": "use", "name": "u", "inline": inline, "outputs": outputs});
        let document = json!({"interface": {"inputs": inputs}, "effects": [child]});
        let prime = run(&dir, &document).await;
        let read = prime["u"]["value"].as_object().unwrap();
        assert_eq!(read.len(), places);
        assert!(
            read.values().all(|value| value == expected),
            "{places}: {read:?}"
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}
