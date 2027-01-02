//! What a new document starts from: nothing, or one of the library's bundled documents.

use serde::{Deserialize, Serialize};
use specta::Type;

/// The least that runs.
pub const EMPTY: &str = "\
effects:
  - type: prompt
    name: answer
    template: |
      Say hello in one sentence.
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct Example {
    /// `learn/loop`
    pub name: String,
    /// `learn`, `patterns`, ...: the first part of its name.
    pub category: String,
    /// What it does, in a sentence.
    pub about: String,
}

macro_rules! texts {
    ($($name:literal)*) => {
        [$(($name, include_str!(concat!("../../../../src/circuitry/curation/", $name, ".yml")))),*]
    };
}

const TEXTS: [(&str, &str); 29] = texts![
    "learn/hello"
    "learn/prompt"
    "learn/dynamic"
    "learn/conditional"
    "learn/loop"
    "learn/reflector"
    "learn/cyberdiner_hello"
    "learn/surrealdb_roundtrip"
    "learn/http"
    "learn/service"
    "learn/rules"
    "utilities/summarize"
    "utilities/critique"
    "utilities/refine"
    "utilities/judge"
    "utilities/classify"
    "utilities/decompose"
    "utilities/extract"
    "patterns/critique_refine_loop"
    "patterns/parallel_then_judge"
    "patterns/classify_then_route"
    "recipes/comic_strip"
    "recipes/research_brief"
    "recipes/code_review"
    "recipes/meeting_notes"
    "agents/wizard"
    "agents/decompose"
    "agents/agent_loop"
    "learn/cel_showcase"
];

#[derive(Deserialize)]
struct Manifest {
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    category: String,
    intent: String,
}

/// In the library's own order.
pub fn all() -> Vec<Example> {
    let manifest = include_str!("../../../../src/circuitry/curation/manifest.json");
    let manifest: Manifest = serde_json::from_str(manifest).unwrap_or_else(|error| {
        // A test reads it, so it can't be wrong in an app that was built.
        unreachable!("the library's manifest: {error}")
    });
    let entries = manifest.entries.into_iter();
    entries
        .map(|entry| Example {
            name: entry.name,
            category: entry.category,
            about: entry.intent,
        })
        .collect()
}

pub fn text(name: &str) -> Option<&'static str> {
    let (_, text) = TEXTS.iter().find(|(known, _)| *known == name)?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Severity, inspect};
    use std::path::Path;

    #[test]
    fn every_document_of_the_library_is_one() {
        let mut names: Vec<_> = all().into_iter().map(|example| example.name).collect();
        names.sort();
        let mut texts: Vec<_> = TEXTS.iter().map(|(name, _)| name.to_string()).collect();
        texts.sort();
        assert_eq!(names, texts);
    }

    #[test]
    fn an_empty_document_has_no_mistakes() {
        let problems = inspect(Path::new(""), "new.yml", EMPTY, None).problems;
        assert!(
            problems
                .iter()
                .all(|problem| problem.severity != Severity::Error)
        );
    }
}
