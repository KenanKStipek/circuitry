//! A document's text, as the page needs it: what `electricity_compiler::inspect` finds in it, and
//! the few values that the drawing shows and `inspect` only gives the places of.
//! `electricity/docs/inspect.md` describes the rest.

use std::path::{Path, PathBuf};

use electricity_compiler::inspect::{self as found, Format, InspectOptions};
use electricity_compiler::use_children::find_file_of_run;
use electricity_yaml::{Node, compose_json_with_positions, compose_with_positions};
use oscilloscope_core::plan::UsedText;
use serde::Serialize;
use specta::Type;

use crate::files;
use crate::project::{Runtime, path_in_folder};
use crate::run_document::{place_in, text_that_ran};

/// Everything there is to know about a text without running it, and without a look at the disk. It is
/// the text of the file `name` of the open folder `root`, which may have changes that aren't saved;
/// `config_runtime` is the `runtime:` of the config that it would run with.
pub fn inspect(root: &Path, name: &str, text: &str, config_runtime: Option<Runtime>) -> Inspection {
    inspect_with(text, &options(root, name, config_runtime))
}

/// The outline of a document that ran, whose file is in *root*. A `use` has the steps of what it ran, as
/// far as that is in *used*.
pub fn outline_of_run(root: &Path, name: &str, text: &str, used: &[UsedText]) -> Outline {
    let mut outline = inspect(root, name, text, None).outline;
    Used::fold_in_what_ran(&mut outline.steps, "prime", root, used);
    outline
}

/// The same with what needs the disk: the documents it uses and its prompt files. A `use` has the steps
/// of its document.
pub fn check(root: &Path, name: &str, text: &str, config_runtime: Option<Runtime>) -> Inspection {
    let mut options = options(root, name, config_runtime);
    let mut inspection = inspect_with(text, &options);
    // A file that isn't there ends a check before it has said all that it says without the disk.
    options.read_files = true;
    let problems: Vec<Problem> = all(found::inspect(text, &options).problems);
    for problem in problems {
        if !inspection.problems.contains(&problem) {
            inspection.problems.push(Problem {
                needs_disk: true,
                ..problem
            });
        }
    }
    inspection
        .problems
        .sort_by_key(|problem| problem.severity == Severity::Warning);
    let mut around = vec![root.join(name)];
    Used::fold_in(&mut inspection.outline.steps, root, &mut around, &mut {
        MAX_USED
    });
    inspection
}

fn options(root: &Path, name: &str, config_runtime: Option<Runtime>) -> InspectOptions {
    let path = root.join(name);
    InspectOptions {
        format: Format::of(&path).unwrap_or_default(),
        path: Some(path),
        read_files: false,
        config_runtime,
        // Where the studio starts its runs.
        working_dir: Some(root.to_path_buf()),
        own_names: Default::default(),
    }
}

fn inspect_with(text: &str, options: &InspectOptions) -> Inspection {
    let found = found::inspect(text, options);
    let nodes = match options.format {
        Format::Json => compose_json_with_positions(text),
        _ => compose_with_positions(text),
    };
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
    /// The file of the open folder that the step is written in, if it isn't the document itself but
    /// one that it uses. Its places are in that file. `../a.yml` is outside the folder.
    pub file: Option<String>,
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
    /// Only `check` can say it: a file that isn't there, or a mistake in a document that this one uses.
    pub needs_disk: bool,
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

/// How deep documents that use documents are followed, and how many of them. A drawing of more
/// says nothing, and a few files can use each other in very many ways.
const MAX_USE_DEPTH: usize = 6;
const MAX_USED: usize = 50;

impl Used {
    /// Gives each `use` of a file the steps of that file. `around` are the documents that are being
    /// read: one of them that is used again is a mistake, which a check tells about.
    fn fold_in(steps: &mut [Step], root: &Path, around: &mut Vec<PathBuf>, left: &mut usize) {
        for step in steps {
            Used::fold_in(&mut step.steps, root, around, left);
            let names_a_file =
                |used: &&Used| matches!(used.by, UsedBy::Path | UsedBy::Orchestration);
            let Some(used) = step.uses.as_ref().filter(names_a_file) else {
                continue;
            };
            let Some(folder) = around.last().and_then(|path| path.parent()) else {
                continue;
            };
            // As for a run that is started in the open folder.
            let named = &used.document.text;
            let Some(path) = find_file_of_run(named, Some(folder), None, Some(root)) else {
                continue;
            };
            let is_open = |path: &Path| {
                let real = path.canonicalize().ok();
                around.iter().any(|open| open.canonicalize().ok() == real)
            };
            if !step.steps.is_empty()
                || around.len() > MAX_USE_DEPTH
                || *left == 0
                || is_open(&path)
            {
                continue;
            }
            *left -= 1;
            let Some(text) = files::text_at(&path) else {
                continue;
            };
            let mut inside = Used::outline(&text, &path);
            let file = shown_path(root, &path);
            around.push(path);
            Used::fold_in(&mut inside.steps, root, around, left);
            around.pop();
            step.take_in(inside, &file);
        }
    }

    /// Gives each `use` the steps of the text in *texts* that it ran. *around* is the place in the
    /// state of what runs the *steps*.
    fn fold_in_what_ran(steps: &mut [Step], around: &str, root: &Path, texts: &[UsedText]) {
        for step in steps {
            Used::fold_in_what_ran(&mut step.steps, around, root, texts);
            let place = step.state_path.as_ref().map(|own| place_in(around, own));
            let Some((place, used)) = place.zip(step.uses.as_ref()) else {
                continue;
            };
            let Some(ran) = text_that_ran(texts, &place, &used.document.text) else {
                continue;
            };
            let mut inside = Used::outline(&ran.text, &ran.file);
            Used::fold_in_what_ran(&mut inside.steps, &place, root, texts);
            // The file of a library is nothing that anybody would open.
            let file = match used.by {
                UsedBy::Ref => used.document.text.clone(),
                _ => shown_path(root, &ran.file),
            };
            step.take_in(inside, &file);
        }
    }

    fn outline(text: &str, path: &Path) -> Outline {
        let options = InspectOptions {
            format: Format::of(path).unwrap_or_default(),
            ..InspectOptions::default()
        };
        inspect_with(text, &options).outline
    }
}

impl Step {
    /// It is a `use`, and runs the document of this outline.
    fn take_in(&mut self, mut document: Outline, file: &str) {
        self.flow = document.flow;
        for step in &mut document.steps {
            step.move_into(&self.document_path, file);
        }
        self.steps = document.steps;
    }

    /// Its id, and those that it reads, are now those of a step in the `use` step `user`.
    fn move_into(&mut self, user: &str, file: &str) {
        let moved = |id: &str| format!("{user}.use.{id}");
        let id = moved(&self.document_path);
        self.document_path = id;
        for read in &mut self.reads {
            read.step = read.step.as_deref().map(moved);
            read.document_path = moved(&read.document_path);
        }
        // Where the results of a document that is used are depends on what it says it puts out.
        self.state_path = None;
        self.file.get_or_insert_with(|| file.to_string());
        for step in &mut self.steps {
            step.move_into(user, file);
        }
    }
}

/// The path of a file in the folder *root* as the page knows it. Nothing for one that is elsewhere.
pub(crate) fn path_seen_from(root: &Path, path: &Path) -> Option<String> {
    let inside = path.strip_prefix(root).ok()?.to_str()?;
    path_in_folder("", &inside.replace('\\', "/"))
}

/// The path of a file as the page knows it, seen from the open folder.
fn shown_path(root: &Path, path: &Path) -> String {
    path_seen_from(root, path).unwrap_or_else(|| {
        let name = path.file_name().unwrap_or_default();
        format!("../{}", name.to_string_lossy())
    })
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
            file: None,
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
            needs_disk: false,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        folder
    }

    fn messages(inspection: &Inspection) -> Vec<&str> {
        let problems = inspection.problems.iter();
        problems.map(|problem| problem.message.as_str()).collect()
    }

    #[test]
    fn a_check_of_a_file_reads_what_it_names() {
        let folder = folder(&[("here.md", "Hello")]);
        let text = "effects:\n\
             - {type: prompt, name: a, template: {file: here.md}}\n\
             - {type: prompt, name: b, template: {file: gone.md}}\n";
        assert_eq!(
            messages(&inspect(folder.path(), "a.yml", text, None)),
            [""; 0]
        );
        let found = check(folder.path(), "a.yml", text, None);
        assert_eq!(messages(&found).len(), 1);
        assert!(messages(&found)[0].contains("gone.md"));
        assert!(found.problems[0].needs_disk);
    }

    /// Or its problems would come and go with every pause in the typing.
    #[test]
    fn a_check_says_all_that_is_said_without_the_disk() {
        let folder = folder(&[]);
        let text = "effects:\n\
             - {type: prompt, name: a, template: {file: gone.md}}\n\
             - {type: prompt, name: b, template: Hello, group: gpu, nonsense: 1}\n";
        let quick = inspect(folder.path(), "a.yml", text, None);
        assert_eq!(quick.problems.len(), 2);
        let found = check(folder.path(), "a.yml", text, None);
        let (disk, rest): (Vec<_>, Vec<_>) = found
            .problems
            .iter()
            .partition(|problem| problem.needs_disk);
        assert_eq!(disk.len(), 1);
        assert_eq!(rest, quick.problems.iter().collect::<Vec<_>>());
        let severities: Vec<_> = found.problems.iter().map(|it| it.severity).collect();
        assert_eq!(
            severities,
            [Severity::Error, Severity::Error, Severity::Warning]
        );
        assert_eq!(found.unsupported, quick.unsupported);
    }

    #[test]
    fn a_use_has_the_steps_of_its_document() {
        let folder = folder(&[
            (
                "shared/child.yml",
                "flow: tree\r\neffects:\r\n\
                 - {type: yield, name: one, value: 1}\r\n\
                 - {type: prompt, name: two, template: '{{prime.one.value}}'}\r\n\
                 - {type: use, name: deeper, path: ../last.yml}\r\n",
            ),
            ("last.yml", "effects: [{type: yield, name: end, value: 1}]"),
        ]);
        let text = "effects:\n- {type: use, name: child, path: shared/child.yml}\n";
        let quick = inspect(folder.path(), "a.yml", text, None);
        assert_eq!(quick.outline.steps[0].steps, []);
        let outline = check(folder.path(), "a.yml", text, None).outline;
        let used = &outline.steps[0];
        assert_eq!(used.flow, Flow::Tree);
        assert_eq!(used.file, None);
        let ids: Vec<_> = used.steps.iter().map(|step| &step.document_path).collect();
        assert_eq!(
            ids,
            [
                "effects[0].use.effects[0]",
                "effects[0].use.effects[1]",
                "effects[0].use.effects[2]"
            ]
        );
        assert_eq!(used.steps[1].file.as_deref(), Some("shared/child.yml"));
        assert_eq!(used.steps[1].reads[0].step.as_ref(), Some(ids[0]));
        let last = &used.steps[2].steps[0];
        assert_eq!(
            last.document_path,
            "effects[0].use.effects[2].use.effects[0]"
        );
        assert_eq!(last.file.as_deref(), Some("last.yml"));
    }

    #[test]
    fn a_use_is_looked_for_beside_its_document_and_then_in_the_open_folder() {
        let one = |name: &str| format!("effects: [{{type: yield, name: {name}, template: x}}]");
        let folder = folder(&[
            ("both.yml", &one("in_the_folder")),
            ("flows/both.yml", &one("beside")),
            ("own.yml", &one("own")),
        ]);
        let text = "effects:\n\
             - {type: use, name: a, path: both.yml}\n\
             - {type: use, name: b, path: own.yml}\n";
        std::fs::write(folder.path().join("flows/a.yml"), text).unwrap();
        let found = check(folder.path(), "flows/a.yml", text, None);
        let steps = &found.outline.steps;
        let files: Vec<_> = steps.iter().map(|it| it.steps[0].file.as_deref()).collect();
        assert_eq!(files, [Some("flows/both.yml"), Some("own.yml")]);
        let [warning] = &found.problems[..] else {
            panic!("{:?}", found.problems);
        };
        assert_eq!(warning.code, "ambiguous-path");
        assert_eq!(warning.document_path, "effects[0].path");
        assert!(warning.needs_disk);
    }

    #[test]
    fn a_whole_step_in_a_text_is_a_warning_at_its_place_with_a_fix() {
        let text = "name: Whole step\n\
             effects:\n\
             \x20 - {type: yield, name: draft, template: \"Hello\"}\n\
             \x20 - {type: yield, name: post, template: \"Post: {{draft}}\"}\n";
        let folder = folder(&[("a.yml", text)]);
        let [warning] = &check(folder.path(), "a.yml", text, None).problems[..] else {
            panic!("not one warning");
        };
        assert_eq!(warning.code, "whole-step");
        assert_eq!(
            warning.message,
            "effects[1]: `{{draft}}` is the whole step, with its times and cost. \
             Its text is `{{draft.value}}`."
        );
        assert_eq!(warning.document_path, "effects[1].template");
        let fix = warning.fix.as_ref().unwrap();
        let (start, end) = (fix.span.start.offset, fix.span.end.offset);
        assert_eq!(&text[start as usize..end as usize], "draft");
        assert_eq!(fix.text, "draft.value");
    }

    #[test]
    fn a_loop_that_asks_and_has_no_name_is_a_warning_at_the_loop() {
        let text = "name: Pages\n\
             effects:\n\
             \x20 - type: loop\n\
             \x20   each: {in: input.pages, as: page}\n\
             \x20   body:\n\
             \x20     - {type: tool, name: go, provider: ask, params: {question: Publish it?}}\n";
        let folder = folder(&[("a.yml", text)]);
        let asks_again = |text: &str| -> Vec<String> {
            let found = check(folder.path(), "a.yml", text, None).problems;
            let found = found.into_iter().filter(|it| it.code == "asks-again");
            found.map(|it| it.document_path).collect()
        };
        assert_eq!(asks_again(text), ["effects[0].type"]);
        assert!(asks_again(&text.replace("type: loop", "type: loop\n    name: pages")).is_empty());
    }

    #[test]
    fn a_use_of_what_is_no_file_or_too_long_stays_one_step() {
        let long = format!(
            "effects: [{{type: yield, name: a, value: 1}}]\n{}",
            "#".repeat(2_000_000)
        );
        let folder = folder(&[("long.yml", &long), ("folder.yml/a.yml", "")]);
        for name in ["/dev/zero", "long.yml", "folder.yml", "gone.yml"] {
            let text = format!("effects: [{{type: use, name: a, path: {name}}}]");
            let found = check(folder.path(), "a.yml", &text, None);
            assert_eq!(found.outline.steps[0].steps, [], "{name}");
        }
    }

    #[test]
    fn documents_that_use_each_other_are_followed_once() {
        let twice = |name: &str| {
            format!(
                "effects: [{{type: use, name: x, path: {name}}}, {{type: use, name: y, path: {name}}}]"
            )
        };
        let folder = folder(&[("a.yml", &twice("b.yml")), ("b.yml", &twice("a.yml"))]);
        let found = check(folder.path(), "a.yml", &twice("b.yml"), None);
        assert_eq!(found.outline.steps[0].steps.len(), 2);
        assert_eq!(found.outline.steps[0].steps[0].steps, []);
        assert!(
            messages(&found)
                .iter()
                .any(|message| message.contains("Cycle"))
        );
    }

    /// A path is looked up from the open folder too, in which the studio starts its runs.
    #[test]
    fn what_is_wrong_with_a_used_document_is_at_the_step_until_it_is_put_right() {
        let folder = folder(&[]);
        let text = "effects:\n\
             - {type: yield, name: a, template: x}\n\
             - {type: use, name: b, path: flows/b.yml}\n";
        let uses = |path: &str| format!("effects: [{{type: use, name: x, path: {path}}}]");
        let look = || check(folder.path(), "flows/a.yml", text, None).problems;
        let write = |name: &str, text: &str| {
            std::fs::create_dir_all(folder.path().join("flows")).unwrap();
            std::fs::write(folder.path().join("flows").join(name), text).unwrap();
        };
        let shown = |code: &str, part: &str| {
            let problems = look();
            assert_eq!(problems.len(), 1, "{problems:?}");
            let problem = &problems[0];
            assert_eq!(problem.code, code);
            assert!(problem.message.contains(part), "{}", problem.message);
            assert_eq!(problem.document_path, "effects[1]");
            assert_eq!(problem.span.map(|span| span.start.line), Some(2));
            assert!(problem.needs_disk);
        };

        shown("child-document", "path 'flows/b.yml' not found");
        write("a.yml", text);
        write("b.yml", &uses("flows/a.yml"));
        shown("use-cycle", "Cycle");
        write(
            "b.yml",
            "effects: [{type: tool, name: x, provider: nosuch}]",
        );
        shown("child-document", "nosuch");
        write("b.yml", "effects: [{type: yield, name: x, template: x}]");
        assert_eq!(look(), []);
    }

    #[test]
    fn a_json_document_has_its_flow_too() {
        let folder = folder(&[]);
        let text = r#"{"flow": "tree", "effects": []}"#;
        let found = check(folder.path(), "a.json", text, None);
        assert_eq!(found.outline.flow, Flow::Tree);
        let with_comma = r#"{"flow": "tree", "effects": [],}"#;
        for found in [
            inspect(folder.path(), "a.json", with_comma, None),
            check(folder.path(), "a.json", with_comma, None),
        ] {
            assert_eq!(messages(&found).len(), 1);
        }
    }

    #[test]
    fn a_group_that_the_config_names_is_no_mistake() {
        let home = folder(&[(
            ".config/circuitry/config.json",
            r#"{"runtime": {"concurrency_groups": {"gpu": 1}}}"#,
        )]);
        let folder = folder(&[]);
        let text = "effects:\n- {type: prompt, name: a, template: Hello, group: gpu}\n";
        let runtime = crate::project::config_runtime(folder.path(), home.path());
        for look in [inspect, check] {
            let look = |runtime| look(folder.path(), "a.yml", text, runtime);
            assert_eq!(messages(&look(None)).len(), 1);
            assert_eq!(messages(&look(runtime.clone())), [""; 0]);
        }
    }
}
