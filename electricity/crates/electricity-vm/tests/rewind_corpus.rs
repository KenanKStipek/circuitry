//! Replays `tests/golden/rewind.json`, which `electricity/scripts/
//! generate_rewind_corpus.py` writes with Circuitry's own `core/rewind.py`: where
//! a run begins that starts from a step of an earlier one, what it reuses, and
//! where a run can't end (#1106).

use electricity_bytecode::Program;
use electricity_compiler::DocumentOrigin;
use electricity_value::{Dict, Value};
use electricity_vm::Level;
use electricity_vm::exec::use_::child_loader;
use electricity_vm::rewind::{ChildLoader, Rewound, Start, rewind, until_error};
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn get<'a>(value: &'a Value, name: &str) -> &'a Value {
    value
        .as_dict()
        .and_then(|dict| dict.get(&Value::from(name)))
        .unwrap_or_else(|| panic!("no {name:?} in {}", value.py_repr()))
}

fn dict(entries: Vec<(&str, Value)>) -> Value {
    Value::Dict(
        entries
            .into_iter()
            .map(|(name, value)| (Value::from(name), value))
            .collect(),
    )
}

/// The form of a level that `core/rewind.py` describes.
fn level_value(level: &Level) -> Value {
    let numbers = |numbers: Vec<i64>| Value::List(numbers.into_iter().map(Value::from).collect());
    match level {
        Level::Effect { at, done, keep } => {
            let mut entries = vec![("at", Value::from(*at as i64))];
            if let Some(keep) = keep {
                let keep = keep.iter().map(|i| *i as i64).collect();
                entries.push(("keep", numbers(keep)));
            }
            if *done {
                entries.push(("done", Value::Bool(true)));
            }
            dict(entries)
        }
        Level::Branch { then } => dict(vec![(
            "branch",
            Value::from(if *then { "then" } else { "else" }),
        )]),
        Level::Pass { pass, keep } => {
            let mut entries = vec![("pass", Value::from(i64::from(*pass)))];
            if let Some(keep) = keep {
                let keep = keep.iter().map(|i| i64::from(*i)).collect();
                entries.push(("keep", numbers(keep)));
            }
            dict(entries)
        }
        Level::Child { sha256 } => dict(vec![(
            "child",
            sha256.clone().map_or(Value::None, Value::Str),
        )]),
        Level::Iteration {
            iteration,
            planning,
        } => dict(vec![
            ("iteration", Value::from(i64::from(*iteration))),
            ("planning", Value::Bool(*planning)),
        ]),
    }
}

/// `differences` of the generator.
fn differences(old: &Value, new: &Value, path: &str, found: &mut Dict) {
    let (Some(old), Some(new)) = (old.as_dict(), new.as_dict()) else {
        if old != new {
            found.insert(Value::from(path), new.clone());
        }
        return;
    };
    for name in old
        .keys()
        .chain(new.keys().filter(|k| !old.contains_key(*k)))
    {
        let path = format!("{path}.{}", name.py_str());
        match (old.get(name), new.get(name)) {
            (Some(old), Some(new)) => differences(old, new, &path, found),
            (None, Some(new)) => {
                found.insert(Value::from(path), new.clone());
            }
            _ => {
                found.insert(Value::from(path), Value::None);
            }
        }
    }
}

struct Case<'a> {
    program: Program,
    prime: &'a Value,
    /// The same with every `last` in place of its reference, as a run has it.
    linked: Value,
    load: Rc<ChildLoader>,
    now: &'a str,
}

impl Case<'_> {
    fn rewound(&self, from: Option<&str>, set: &[(String, Value)]) -> Result<Rewound, String> {
        let load = self.load.as_ref();
        rewind(&self.program.root, self.prime, from, set, load, self.now)
    }

    fn told(&self, result: &Result<Rewound, String>) -> Value {
        let rewound = match result {
            Ok(rewound) => rewound,
            Err(sentence) => return Value::from(sentence.as_str()),
        };
        let mut state = Dict::new();
        differences(self.prime, &rewound.prime, "prime", &mut state);
        let texts = |texts: &[String]| {
            texts
                .iter()
                .map(|text| Value::from(text.as_str()))
                .collect()
        };
        dict(vec![
            ("state", Value::Dict(state)),
            (
                "cursor",
                Value::List(rewound.cursor.iter().map(level_value).collect()),
            ),
            ("reused", rewound.reused.clone()),
            ("steps", Value::List(texts(&rewound.steps))),
            ("notes", Value::List(texts(&rewound.notes))),
        ])
    }

    fn until(&self, paths: &[&str], start: &Start<'_>) -> Value {
        Value::Dict(
            paths
                .iter()
                .filter_map(|path| {
                    let problem = until_error(&self.program.root, path, start, self.load.as_ref())?;
                    Some((Value::from(*path), Value::from(problem)))
                })
                .collect(),
        )
    }
}

/// *node* with its passes' own nodes where a saved state only refers to them.
fn linked(node: &Value) -> Value {
    let Some(dict) = node.as_dict() else {
        return node.clone();
    };
    let target = |value: &Value| {
        let name = value.as_dict()?.get(&Value::from("$ref"))?;
        dict.get(name).map(linked)
    };
    Value::Dict(
        dict.iter()
            .map(|(name, value)| {
                let value = match name.as_str() {
                    Some("last") => target(value).unwrap_or_else(|| linked(value)),
                    _ => linked(value),
                };
                (name.clone(), value)
            })
            .collect(),
    )
}

fn names(value: &Value) -> Vec<&str> {
    let dict = value.as_dict().expect("a mapping");
    dict.keys().filter_map(Value::as_str).collect()
}

#[test]
fn a_state_is_rewound_as_in_cof() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/rewind.json");
    let text = std::fs::read_to_string(golden).unwrap();
    let corpus = electricity_json::loads(&text).unwrap();
    let Value::List(cases) = get(&corpus, "cases") else {
        panic!("no cases");
    };
    let mut compared = 0;
    let mut wrong = Vec::new();
    let mut compare = |what: String, ours: Value, expected: &Value| {
        compared += 1;
        if ours != *expected {
            wrong.push(format!(
                "{what}\n  ours: {}\n  cof:  {}",
                ours.py_repr(),
                expected.py_repr()
            ));
        }
    };
    for saved_case in cases {
        let name = get(saved_case, "name").as_str().unwrap();
        let document =
            electricity_yaml::load_yaml(get(saved_case, "document").as_str().unwrap()).unwrap();
        let origin = DocumentOrigin::File {
            document_dir: PathBuf::from("."),
            confinement_root: PathBuf::from("."),
        };
        let program = electricity_compiler::compile_document(&document, &origin).unwrap();
        let saved = get(saved_case, "saved");
        let state = Rc::new(linked(saved));
        let load = child_loader(
            &Value::Dict(Dict::new()),
            Path::new("."),
            &program,
            Rc::clone(&state),
        );
        let case = Case {
            program,
            prime: get(saved, "prime"),
            linked: get(&state, "prime").clone(),
            load,
            now: get(&corpus, "now").as_str().unwrap(),
        };
        let mut paths = names(get(saved_case, "from"));
        let mine = |path: &str| vec![(path.to_string(), Value::from("mine"))];
        for path in paths.clone() {
            let ours = case.told(&case.rewound(Some(path), &[]));
            compare(
                format!("{name}: from {path}"),
                ours,
                get(get(saved_case, "from"), path),
            );
        }
        for path in names(get(saved_case, "set")) {
            let ours = case.told(&case.rewound(None, &mine(path)));
            compare(
                format!("{name}: set {path}"),
                ours,
                get(get(saved_case, "set"), path),
            );
        }
        let both = get(saved_case, "both");
        for path in names(both) {
            let first = names(both)[0].to_string();
            let set = [(first, dict(vec![("mine", Value::from(1))]))];
            let ours = case.told(&case.rewound(Some(path), &set));
            compare(format!("{name}: both {path}"), ours, get(both, path));
        }
        paths.sort_unstable();
        for start in names(get(saved_case, "until")) {
            let expected = get(get(saved_case, "until"), start);
            let ours = match start {
                "" => case.until(&paths, &Start::Anew),
                "resume" => case.until(&paths, &Start::Saved(&case.linked)),
                start => {
                    let (path, rewound) = match start.strip_prefix("set ") {
                        Some(path) => (path, case.rewound(None, &mine(path))),
                        None => (start, case.rewound(Some(start), &[])),
                    };
                    let rewound = rewound.unwrap();
                    let start = Start::At {
                        from_path: path,
                        prime: &linked(&rewound.prime),
                        cursor: &rewound.cursor,
                    };
                    case.until(&paths, &start)
                }
            };
            compare(format!("{name}: until, {start:?}"), ours, expected);
        }
    }
    assert!(compared > 500, "only {compared} compared");
    assert!(
        wrong.is_empty(),
        "{} of {compared} differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(12)].join("\n")
    );
}
