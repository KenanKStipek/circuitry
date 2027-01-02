//! Both engines find the same problems, at the same places and with the same
//! fix, in the documents of `golden/problems.json`, which
//! `scripts/generate_problem_corpus.py` writes from `cof check --json`
//! (issue #1024).

mod support;

use electricity_compiler::inspect::{Code, Format};
use electricity_compiler::{InspectOptions, inspect};
use electricity_platform::test_support::with_slashes;
use electricity_yaml::Span;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use support::corpus::{TempCase, has_a_unix_path, materialize};
use support::reference::{Case, FileContent};

const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");

/// What only `cof check` looks for (`docs/inspect.md`), and a file whose name
/// says it is no document, which a text can't.
const ONLY_COF: [&str; 3] = [
    "missing-merge-template",
    "image-not-sent",
    "unsupported-format",
];

#[derive(Deserialize)]
struct Found {
    /// A file of the repository, a case of another corpus, or the text itself.
    file: Option<String>,
    case: Option<(String, String)>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    entry: String,
    #[serde(default)]
    text: String,
    /// The files of a document that uses others.
    #[serde(default)]
    files: BTreeMap<String, FileContent>,
    problems: Vec<Value>,
}

fn golden() -> (HashMap<String, String>, Vec<Found>) {
    let mut entries: Vec<Value> =
        serde_json::from_str(include_str!("golden/problems.json")).unwrap();
    let codes = entries.remove(0)["codes"].take();
    let found = entries.into_iter().map(serde_json::from_value);
    (
        serde_json::from_value(codes).unwrap(),
        found.collect::<Result<_, _>>().unwrap(),
    )
}

fn cases() -> HashMap<(String, String), Case> {
    let corpora = [
        ("compile", include_str!("golden/compile.json")),
        ("compose", include_str!("golden/compose.json")),
        ("load", include_str!("golden/load.json")),
    ];
    let mut all = HashMap::new();
    for (corpus, text) in corpora {
        let cases: Vec<Case> = serde_json::from_str(text).unwrap();
        all.extend(
            cases
                .into_iter()
                .map(|case| ((corpus.to_string(), case.name.clone()), case)),
        );
    }
    all
}

fn place(span: Option<Span>) -> Option<String> {
    let at = |p: electricity_yaml::Position| format!("{}:{}@{}", p.line, p.column, p.offset);
    span.map(|span| format!("{}-{}", at(span.start), at(span.end)))
}

/// The problems of the document at *path*, as the corpus writes them, with
/// *root* left out.
fn problems(path: &Path, root: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(path).unwrap();
    let options = InspectOptions {
        format: Format::of(path).unwrap_or_default(),
        path: Some(path.to_path_buf()),
        read_files: true,
        config_runtime: None,
        working_dir: Some(root.to_path_buf()),
        own_names: Default::default(),
    };
    let found = inspect(&text, &options).problems.into_iter();
    found
        .map(|problem| {
            json!({
                "code": problem.code,
                "severity": problem.severity,
                "message": with_slashes_in_its_paths(
                    problem.code,
                    &support::reference::normalize(&problem.message, root),
                ),
                "document_path": problem.document_path,
                "span": place(problem.span),
                "fix": problem.fix.map(|fix| (place(Some(fix.span)), fix.text)),
            })
        })
        .collect()
}

/// A problem of a used document begins with that document's path, as the system
/// writes it: `sub\d.yml: ...` on Windows, where the corpus has `sub/d.yml: ...`.
/// One about two files names both in its sentence.
fn with_slashes_in_its_paths(code: Code, message: &str) -> String {
    if code == Code::AmbiguousPath {
        return with_slashes(message);
    }
    match message.split_once(": ") {
        Some((label, rest)) if cfg!(windows) => format!("{}: {rest}", label.replace('\\', "/")),
        _ => message.to_string(),
    }
}

/// Whether the sentence has the words of a parser, which each engine has its
/// own of.
fn has_words_of_its_own(problem: &Value) -> bool {
    let message = problem["message"].as_str().unwrap();
    match problem["code"].as_str().unwrap() {
        "yaml-syntax" => true,
        "cel-syntax" => message.contains("does not parse"),
        "invalid-schema" => true,
        "prompt-file" => message.contains("could not be read"),
        "other" => message.contains("constructor"),
        // Infinity: electricity's schema check lets it through, and the
        // compiler has a sentence of its own.
        _ => message.contains("inf is greater than"),
    }
}

#[test]
fn both_engines_find_the_same_problems() {
    let (_, documents) = golden();
    let cases = cases();
    let repository = std::fs::canonicalize(REPOSITORY).unwrap();
    let mut wrong = Vec::new();
    let mut compared = 0;
    for found in documents {
        let folder: TempCase;
        let (name, path, root): (String, PathBuf, &Path) = if let Some(file) = &found.file {
            (file.clone(), repository.join(file), &repository)
        } else {
            let (name, files, entry) = match &found.case {
                Some(key) => {
                    let case = &cases[key];
                    (key.1.clone(), case.files.clone(), case.entry.clone())
                }
                None if !found.files.is_empty() => {
                    (found.name.clone(), found.files.clone(), found.entry.clone())
                }
                None => (
                    found.name.clone(),
                    BTreeMap::from([(found.entry.clone(), FileContent::Text(found.text.clone()))]),
                    found.entry.clone(),
                ),
            };
            // (Nor has Windows a file that its owner can't read by its mode.)
            if cfg!(windows) && (has_a_unix_path(&files) || name == "prompts_file_unreadable") {
                continue;
            }
            folder = materialize("problems", &files);
            (name, folder.entry_path(&entry), &folder.root)
        };
        let ours = problems(&path, root);
        let mut theirs = found.problems;
        theirs.retain(|problem| {
            let code = problem["code"].as_str().unwrap();
            // TOON is no problem but `unsupported`.
            if found
                .case
                .as_ref()
                .is_some_and(|(_, name)| name == "toon_refused")
            {
                return false;
            }
            let is_name = code == "template-syntax" && problem["document_path"] == "name";
            !ONLY_COF.contains(&code) && !is_name
        });
        let mut same = ours.len() == theirs.len();
        for (ours, theirs) in ours.iter().zip(&theirs) {
            let mut theirs = theirs.clone();
            if has_words_of_its_own(&theirs) {
                theirs["message"] = ours["message"].clone();
            }
            compared += 1;
            same &= *ours == theirs;
        }
        if !same {
            let show = |found: &[Value]| -> String {
                found
                    .iter()
                    .map(|problem| format!("\n    {problem}"))
                    .collect()
            };
            wrong.push(format!(
                "{name}\n  cof:{}\n  electricity:{}",
                show(&theirs),
                show(&ours)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(compared > 300, "{compared}");
}

/// One list for both engines and for the page that documents it.
#[test]
fn both_engines_have_the_same_codes() {
    let (codes, _) = golden();
    let ours: Vec<String> = Code::ALL
        .iter()
        .map(|code| serde_json::from_value(json!(code)).unwrap())
        .collect();
    assert_eq!(ours.len(), codes.len());
    let page = include_str!("../../../docs/inspect.md");
    for code in &ours {
        let row = format!("| `{code}` | {} |\n", codes[code]);
        assert!(page.contains(&row), "{row}");
    }
}
