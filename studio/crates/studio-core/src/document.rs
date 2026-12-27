//! A document's text, as the page needs it: what `electricity_compiler::inspect` finds in it, and
//! the few values that the drawing shows and `inspect` only gives the places of.
//! `electricity/docs/inspect.md` describes the rest.

use electricity_compiler::inspect::{self as found, InspectOptions};
use electricity_yaml::{Node, compose_with_positions};
use serde::Serialize;
use specta::Type;

/// Everything there is to know about a text without running it. Reads nothing from the disk.
pub fn inspect(text: &str) -> Inspection {
    let found = found::inspect(text, &InspectOptions::default());
    let nodes = compose_with_positions(text);
    let root = nodes.root.as_deref();
    Inspection {
        outline: Outline {
            name: found.outline.name.map(Text::from),
            flow: flow_or_strategy(root),
            fields: all(found.outline.fields),
            steps: steps(found.outline.steps, root),
            reads: all(found.outline.reads),
            read_to: found.outline.read_to.map(Position::from),
        },
        inputs: all(found.inputs),
        problems: all(found.problems),
        unsupported: all(found.unsupported),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Inspection {
    pub outline: Outline,
    pub inputs: Vec<Input>,
    /// What a check says: its errors, then its warnings.
    pub problems: Vec<Problem>,
    /// What `cof` runs and electricity can't.
    pub unsupported: Vec<Unsupported>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Outline {
    pub name: Option<Text>,
    /// How the document's own steps run.
    pub flow: Flow,
    pub fields: Vec<Field>,
    pub steps: Vec<Step>,
    pub reads: Vec<Read>,
    /// How far a text was read that doesn't parse.
    pub read_to: Option<Position>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Step {
    /// Its `type`, or empty for a step without one.
    pub kind: String,
    pub name: Option<Text>,
    pub branch: Branch,
    /// Where it is in the document, `effects[1].then[0]`: the step's id.
    pub document_path: String,
    /// Where its result is in the state, `prime.triage.fix`.
    pub state_path: Option<String>,
    pub span: Span,
    /// Whether it is written elsewhere and only used here.
    pub alias: bool,
    pub fields: Vec<Field>,
    /// How the steps in it run, or a loop's passes.
    pub flow: Flow,
    /// What a loop goes over.
    pub each: Option<Each>,
    /// The passes that a loop makes before its `while` is asked. `None` if that isn't written.
    pub min_iterations: Option<u32>,
    /// The tool that a `tool` runs.
    pub provider: Option<String>,
    /// What an `if` or a `while` asks.
    pub condition: Option<Condition>,
    pub limits: Vec<Limit>,
    pub reads: Vec<Read>,
    /// The document that a `use` runs.
    pub uses: Option<Used>,
    pub steps: Vec<Step>,
}

/// One after the other, or side by side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum Flow {
    #[default]
    Chain,
    Tree,
}

/// `each: {in: input.languages, as: language}`
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Each {
    /// The path of the list. `None` for anything else that is written there.
    pub r#in: Option<String>,
    pub r#as: String,
}

/// Which list of the step around it (or of the document) a step is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum Branch {
    Effects,
    Finally,
    Then,
    Else,
    Body,
}

/// Lines and columns count from 0, columns in characters; `offset` is in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
pub struct Position {
    pub line: u32,
    pub column: u32,
    pub offset: u32,
}

/// From `start` up to, not including, `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Text {
    pub text: String,
    pub span: Span,
}

/// A key of a step and its value.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Field {
    pub name: String,
    pub key: Span,
    pub value: Span,
    pub alias: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Condition {
    /// `if` or `while`.
    pub field: String,
    /// `cel`, `model` or `decision`.
    pub mode: String,
    /// The expression, or the question.
    pub text: Option<Text>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Limit {
    /// The key, `max_iterations`.
    pub name: String,
    pub value: i32,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Read {
    /// As it is written, `prime.fetch.value`.
    pub path: String,
    /// The step whose result it is. `None` for an input, and for what no step writes.
    pub step: Option<String>,
    pub document_path: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Used {
    pub by: UsedBy,
    /// The path, or the library's name for it.
    pub document: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum UsedBy {
    Path,
    Ref,
    /// The old name for either.
    Orchestration,
    Inline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Input {
    pub name: String,
    /// Whether it is under `interface.inputs`, or only read.
    pub declared: bool,
    pub r#type: Option<String>,
    pub required: bool,
    /// As JSON.
    pub default: Option<String>,
    pub description: Option<String>,
    pub document_path: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Problem {
    /// What kind of problem it is, in the word that `cof check --json` has for it:
    /// `unknown-key`. Later versions have more of them, so one that isn't known
    /// is like `other`.
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub document_path: String,
    pub span: Option<Span>,
    /// The one edit that puts it right.
    pub fix: Option<Fix>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// `text` in place of what `span` covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct Fix {
    pub span: Span,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Unsupported {
    pub kind: UnsupportedKind,
    pub name: String,
    /// The sentence that a run is refused with.
    pub message: String,
    pub document_path: String,
    pub span: Option<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum UnsupportedKind {
    Tool,
    Adapter,
    Field,
    Format,
}

fn steps(found: Vec<found::Step>, around: Option<&Node>) -> Vec<Step> {
    let one = |step: found::Step| {
        let node = around.and_then(|around| listed(around, &step.document_path));
        Step {
            // A loop doesn't know the old name.
            flow: match step.kind.as_str() {
                "loop" => flow(node, &["flow"]),
                _ => flow_or_strategy(node),
            },
            each: node.filter(|_| step.kind == "loop").and_then(each),
            min_iterations: node
                .filter(|_| step.kind == "loop")
                .and_then(|node| text(node, "min_iterations")?.parse().ok()),
            provider: node
                .filter(|_| step.kind == "tool")
                .and_then(|node| text(node, "provider")),
            kind: step.kind,
            name: step.name.map(Text::from),
            branch: step.branch.into(),
            document_path: step.document_path,
            state_path: step.state_path,
            span: step.span.into(),
            alias: step.alias,
            fields: all(step.fields),
            condition: step.condition.map(Condition::from),
            limits: all(step.limits),
            reads: all(step.reads),
            uses: step.uses.map(Used::from),
            steps: steps(step.steps, node),
        }
    };
    found.into_iter().map(one).collect()
}

/// The step that the end of `path` (`...then[0]`) names in the node around it.
fn listed<'d>(around: &'d Node, path: &str) -> Option<&'d Node> {
    let last = path.rsplit('.').next()?;
    let (list, index) = last.strip_suffix(']')?.split_once('[')?;
    let items = value(around, list)?.items();
    Some(items.get(index.parse::<usize>().ok()?)?.resolved())
}

/// How deep `<<` is followed into the mappings it brings in.
const MAX_MERGE_DEPTH: usize = 16;
/// The most mappings that are looked at for one key: a few lines of aliases
/// can ask for billions.
const MAX_MERGED: usize = 1000;

/// The value of a mapping's key, its own before one that `<<` brings in. Of a
/// key that is there twice it's the last, as in `inspect`.
fn value<'d>(node: &'d Node, name: &str) -> Option<&'d Node> {
    merged_value(node, name, 0, &mut { MAX_MERGED })
}

fn merged_value<'d>(
    node: &'d Node,
    name: &str,
    depth: usize,
    budget: &mut usize,
) -> Option<&'d Node> {
    let pairs = node.pairs();
    let own = pairs
        .iter()
        .rev()
        .find(|(key, _)| !key.is_merge_key() && key.text() == Some(name));
    if let Some((_, value)) = own {
        return Some(value.resolved());
    }
    if depth == MAX_MERGE_DEPTH {
        return None;
    }
    for (_, from) in pairs.iter().filter(|(key, _)| key.is_merge_key()) {
        let sources = match from.items() {
            [] => std::slice::from_ref(from),
            several => several,
        };
        for source in sources {
            *budget = budget.checked_sub(1)?;
            let found = merged_value(source.resolved(), name, depth + 1, budget);
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn text(node: &Node, name: &str) -> Option<String> {
    Some(value(node, name)?.text()?.trim().to_string())
}

/// `flow`, or its old name.
fn flow_or_strategy(node: Option<&Node>) -> Flow {
    flow(node, &["flow", "strategy"])
}

fn flow(node: Option<&Node>, names: &[&str]) -> Flow {
    let written = node.and_then(|node| {
        let mut texts = names.iter().filter_map(|name| text(node, name));
        texts.find(|text| !text.is_empty())
    });
    match written.unwrap_or_default().to_lowercase().as_str() {
        // With its old names.
        "tree" | "tree_of_thought" | "tot" => Flow::Tree,
        _ => Flow::Chain,
    }
}

fn each(node: &Node) -> Option<Each> {
    let each = value(node, "each")?;
    Some(Each {
        r#in: text(each, "in"),
        r#as: text(each, "as").unwrap_or_else(|| "item".to_string()),
    })
}

// `inspect`'s own types, turned into these. They say nothing about TypeScript, and count with
// numbers that it has no type for.

fn all<A, B: From<A>>(items: Vec<A>) -> Vec<B> {
    items.into_iter().map(B::from).collect()
}

fn count(number: usize) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

impl From<electricity_yaml::Position> for Position {
    fn from(at: electricity_yaml::Position) -> Self {
        Position {
            line: count(at.line),
            column: count(at.column),
            offset: count(at.offset),
        }
    }
}

impl From<electricity_yaml::Span> for Span {
    fn from(span: electricity_yaml::Span) -> Self {
        Span {
            start: span.start.into(),
            end: span.end.into(),
        }
    }
}

impl From<found::Text> for Text {
    fn from(found: found::Text) -> Self {
        Text {
            text: found.text,
            span: found.span.into(),
        }
    }
}

impl From<found::Field> for Field {
    fn from(found: found::Field) -> Self {
        Field {
            name: found.name,
            key: found.key.into(),
            value: found.value.into(),
            alias: found.alias,
        }
    }
}

impl From<found::Branch> for Branch {
    fn from(found: found::Branch) -> Self {
        match found {
            found::Branch::Effects => Branch::Effects,
            found::Branch::Finally => Branch::Finally,
            found::Branch::Then => Branch::Then,
            found::Branch::Else => Branch::Else,
            found::Branch::Body => Branch::Body,
        }
    }
}

impl From<found::Condition> for Condition {
    fn from(found: found::Condition) -> Self {
        Condition {
            field: found.field,
            mode: found.mode,
            text: found.text.map(Text::from),
            span: found.span.into(),
        }
    }
}

impl From<found::Limit> for Limit {
    fn from(found: found::Limit) -> Self {
        let most = if found.value < 0 { i32::MIN } else { i32::MAX };
        Limit {
            name: found.name,
            value: i32::try_from(found.value).unwrap_or(most),
            span: found.span.into(),
        }
    }
}

impl From<found::Read> for Read {
    fn from(found: found::Read) -> Self {
        Read {
            path: found.path,
            step: found.step,
            document_path: found.document_path,
            span: found.span.into(),
        }
    }
}

impl From<found::Used> for Used {
    fn from(found: found::Used) -> Self {
        Used {
            by: match found.by {
                found::UsedBy::Path => UsedBy::Path,
                found::UsedBy::Ref => UsedBy::Ref,
                found::UsedBy::Orchestration => UsedBy::Orchestration,
                found::UsedBy::Inline => UsedBy::Inline,
            },
            document: found.document.into(),
        }
    }
}

impl From<found::Input> for Input {
    fn from(found: found::Input) -> Self {
        Input {
            name: found.name,
            declared: found.declared,
            r#type: found.type_,
            required: found.required,
            default: found.has_default.then(|| found.default.to_string()),
            description: found.description,
            document_path: found.document_path,
            span: found.span.into(),
        }
    }
}

impl From<found::Problem> for Problem {
    fn from(found: found::Problem) -> Self {
        Problem {
            code: word_for(found.code),
            severity: match found.severity {
                found::Severity::Error => Severity::Error,
                found::Severity::Warning => Severity::Warning,
            },
            message: found.message,
            document_path: found.document_path,
            span: found.span.map(Span::from),
            fix: found.fix.map(|fix| Fix {
                span: fix.span.into(),
                text: fix.text,
            }),
        }
    }
}

fn word_for(code: found::Code) -> String {
    match serde_json::to_value(code) {
        Ok(serde_json::Value::String(word)) => word,
        _ => "other".to_string(),
    }
}

impl From<found::Unsupported> for Unsupported {
    fn from(found: found::Unsupported) -> Self {
        Unsupported {
            kind: match found.kind {
                found::UnsupportedKind::Tool => UnsupportedKind::Tool,
                found::UnsupportedKind::Adapter => UnsupportedKind::Adapter,
                found::UnsupportedKind::Field => UnsupportedKind::Field,
                found::UnsupportedKind::Format => UnsupportedKind::Format,
            },
            name: found.name,
            message: found.message,
            document_path: found.document_path,
            span: found.span.map(Span::from),
        }
    }
}
