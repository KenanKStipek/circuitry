//! The tree of a document's steps, read from its nodes rather than from a
//! compiled program, so that a document with mistakes has one too.

use super::place::At;
use super::reads::{Scopes, Written};
use crate::compile::leaves::ref_refusal;
use electricity_bytecode::decision::DECISION_PROVIDER;
use electricity_bytecode::{ConditionMode, EffectPath, LoopId, PathSegment, condition_mode};
use electricity_value::{IntValue, Value, pycompat::py_strip};
use electricity_yaml::{Position, Span};
use serde::Serialize;

/// A document's steps, and what the document itself says beside them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Outline {
    pub name: Option<Text>,
    /// The document's own keys, as they are written.
    pub fields: Vec<Field>,
    pub steps: Vec<Step>,
    /// What the `prompts:` and the `interface.outputs` read.
    pub reads: Vec<Read>,
    /// For a text that doesn't parse, how far it was read: everything up to
    /// here is in the outline, nothing after it.
    pub read_to: Option<Position>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    /// Its `type`: `prompt`, `tool`, `use`, `yield`, `report`, `dynamic`,
    /// `if`, `loop` or `reflector`; any other word as it is written, and
    /// empty for a step without one.
    pub kind: String,
    pub name: Option<Text>,
    /// Which list of the step around it (or of the document) it is in.
    pub branch: Branch,
    /// Where it is in the document, `effects[1].then[0]`.
    pub document_path: String,
    /// Where its result is in the state, `prime.triage.fix`; inside a named
    /// loop with the pass left open, `prime.poll.iter_<N>.fetch`. A step
    /// without a name has none.
    pub state_path: Option<String>,
    pub span: Span,
    /// Whether the step is written elsewhere and only used here (`*alias`):
    /// every place in it is then the place where it is used.
    pub alias: bool,
    /// Its keys, as they are written.
    pub fields: Vec<Field>,
    /// What an `if` or a `while` asks.
    pub condition: Option<Condition>,
    pub limits: Vec<Limit>,
    pub reads: Vec<Read>,
    /// The document a `use` runs.
    pub uses: Option<Used>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Branch {
    /// `effects:`, or its old name `steps:`.
    Effects,
    Finally,
    Then,
    Else,
    Body,
}

/// A text of the document and where it is written, its quotes included.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Text {
    pub text: String,
    pub span: Span,
}

/// One key and its value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Field {
    pub name: String,
    pub key: Span,
    pub value: Span,
    /// Whether it comes from elsewhere, by `<<: *alias`.
    pub alias: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Condition {
    /// `if` or `while`.
    pub field: String,
    /// `cel`, `model` or `decision`.
    pub mode: String,
    /// The expression, or the question.
    pub text: Option<Text>,
    pub span: Span,
}

/// A number that keeps a step from going on for ever.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Limit {
    /// The key: `max_iterations`, `max_effects`, `max_concurrency`,
    /// `timeout_ms`.
    pub name: String,
    pub value: i64,
    pub span: Span,
}

/// A place in the state that a template or an expression reads.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Read {
    /// As it is written, `prime.fetch.value`; without CEL's `state.`.
    pub path: String,
    /// The `document_path` of the step whose result, or whose loop value, it
    /// is. `None` for an input, and for a path no step here writes.
    pub step: Option<String>,
    /// The field it is written in, `effects[2].messages[0].content`.
    pub document_path: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Used {
    pub by: UsedBy,
    /// The path, the library's name for it, or the document itself.
    pub document: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsedBy {
    Path,
    Ref,
    /// The old name for `path` or `ref`.
    Orchestration,
    Inline,
}

/// The lists of steps, in the order the compiler goes through them.
const CHILD_LISTS: [(&str, Branch); 6] = [
    ("effects", Branch::Effects),
    ("steps", Branch::Effects),
    ("finally", Branch::Finally),
    ("then", Branch::Then),
    ("else", Branch::Else),
    ("body", Branch::Body),
];
const LIMITS: [&str; 5] = [
    "max_iterations",
    "max_effects",
    "max_steps",
    "max_concurrency",
    "timeout_ms",
];
/// The compiler goes no deeper either.
const MAX_STEP_DEPTH: usize = 128;
/// A few lines of aliases can ask for billions of steps.
const MAX_STEPS: usize = 20_000;

/// A step, and what the rest of `inspect` needs to know about it.
pub(super) struct Flat<'d> {
    pub at: At<'d>,
    pub step: Step,
    /// The path the compiler gives it: its own, or, without a name, that of
    /// the step around it.
    pub path: EffectPath,
    /// Where the compiler says it is, `prime.effects[0]`.
    compiled_at: String,
    pub parent: Option<usize>,
    /// What its body calls the current item, for a loop.
    pub binding: Option<String>,
    /// The tool it runs or asks through.
    pub tool: Option<Tool<'d>>,
    /// Where it names an adapter.
    pub adapters: Vec<At<'d>>,
}

pub(super) struct Tool<'d> {
    pub name: String,
    pub at: At<'d>,
}

impl Flat<'_> {
    pub fn name(&self) -> Option<&str> {
        self.step.name.as_ref().map(|name| name.text.as_str())
    }

    pub fn is_loop(&self) -> bool {
        self.step.kind == "loop"
    }

    /// Why a run would refuse this `use: ref:`.
    pub fn ref_refusal(&self) -> Option<String> {
        let uses = self.step.uses.as_ref()?;
        (uses.by == UsedBy::Ref)
            .then(|| ref_refusal(self.name().unwrap_or_default(), &self.compiled_at))
    }
}

/// Every step of a document, a step before those inside it.
pub(super) struct Tree<'d> {
    pub root: At<'d>,
    pub steps: Vec<Flat<'d>>,
    reads: Vec<Read>,
    named_loops: u32,
}

impl<'d> Tree<'d> {
    pub fn read(root: At<'d>) -> Self {
        let mut tree = Tree {
            root: root.clone(),
            steps: Vec::new(),
            reads: Vec::new(),
            named_loops: 0,
        };
        tree.read_children(&root, None, &EffectPath::root(), "prime", 0);
        tree
    }

    fn read_children(
        &mut self,
        around: &At<'d>,
        parent: Option<usize>,
        path: &EffectPath,
        compiled_at: &str,
        depth: usize,
    ) {
        if depth == MAX_STEP_DEPTH {
            return;
        }
        let mut has_effects = false;
        for (key, branch) in CHILD_LISTS {
            // The old name is only read where the new one has nothing.
            if key == "steps" && has_effects {
                continue;
            }
            let Some(list) = around.get(key).map(|pair| pair.value) else {
                continue;
            };
            let items = list.items();
            has_effects |= key == "effects" && !items.is_empty();
            let compiled_key = if key == "steps" { "effects" } else { key };
            for (index, item) in items.into_iter().enumerate() {
                if item.is_mapping() && self.steps.len() < MAX_STEPS {
                    let compiled_at = format!("{compiled_at}.{compiled_key}[{index}]");
                    self.read_step(item, branch, parent, path, compiled_at, depth);
                }
            }
        }
    }

    fn read_step(
        &mut self,
        at: At<'d>,
        branch: Branch,
        parent: Option<usize>,
        around: &EffectPath,
        compiled_at: String,
        depth: usize,
    ) {
        let text = |key: &str| at.get(key).and_then(|pair| as_text(&pair.value));
        let kind = text("type").map_or(String::new(), |kind| py_strip(&kind.text).to_lowercase());
        let kind = match kind.as_str() {
            "conditional" => "if".to_string(),
            _ => kind,
        };
        let name = text("name").filter(|name| !name.text.is_empty());
        let path = match &name {
            Some(name) => around.push_name(&name.text),
            None => around.clone(),
        };
        let condition = ["if", "while"]
            .iter()
            .find_map(|field| condition(&at, field));
        let limits = LIMITS.iter().filter_map(|name| limit(&at, name)).collect();
        let step = Step {
            state_path: name.is_some().then(|| state_path(&path)),
            name,
            branch,
            document_path: at.path.clone(),
            span: at.span(),
            alias: at.through_alias,
            fields: fields(&at),
            condition,
            limits,
            reads: Vec::new(),
            uses: (kind == "use").then(|| used(&at)).flatten(),
            steps: Vec::new(),
            kind,
        };

        let mut inner = path.clone();
        if step.kind == "loop" && step.name.is_some() {
            inner = path.push_pass(LoopId(self.named_loops));
            self.named_loops += 1;
        }
        let binding = at
            .get("each")
            .filter(|_| step.kind == "loop")
            .map(|each| each.value.get("as").and_then(|pair| pair.value.text()))
            .map(|name| name.unwrap_or("item").to_string());
        let index = self.steps.len();
        self.steps.push(Flat {
            tool: tool(&at, &step),
            adapters: adapters(&at, &step),
            at: at.clone(),
            step,
            path,
            compiled_at: compiled_at.clone(),
            parent,
            binding,
        });
        self.read_children(&at, Some(index), &inner, &compiled_at, depth + 1);
    }

    /// Fills in what every step reads.
    pub fn resolve_reads(&mut self) {
        let mut written = Written::default();
        let mut found: Vec<Vec<Read>> = Vec::with_capacity(self.steps.len());
        {
            let scopes = Scopes::new(&self.steps);
            for (index, flat) in self.steps.iter().enumerate() {
                let sources = written.of_step(flat);
                found.push(scopes.resolve(Some(index), sources));
            }
            self.reads = scopes.resolve(None, written.of_document(&self.root));
        }
        for (flat, reads) in self.steps.iter_mut().zip(found) {
            flat.step.reads = reads;
        }
    }

    /// Every read, with the field it is written in.
    pub fn all_reads(&self) -> impl Iterator<Item = (&Read, &str)> {
        let of_steps = self.steps.iter().flat_map(|flat| &flat.step.reads);
        of_steps
            .chain(&self.reads)
            .map(|read| (read, read.document_path.as_str()))
    }

    pub fn into_outline(self, read_to: Option<Position>) -> Outline {
        let mut top = Vec::new();
        let mut inside: Vec<Vec<Step>> = self.steps.iter().map(|_| Vec::new()).collect();
        // From the last, so that a step has all of its own when it moves.
        for (index, flat) in self.steps.into_iter().enumerate().rev() {
            let mut step = flat.step;
            step.steps = std::mem::take(&mut inside[index]);
            step.steps.reverse();
            match flat.parent {
                Some(parent) => inside[parent].push(step),
                None => top.push(step),
            }
        }
        top.reverse();
        Outline {
            name: self.root.get("name").and_then(|pair| as_text(&pair.value)),
            fields: fields(&self.root),
            steps: top,
            reads: self.reads,
            read_to,
        }
    }
}

fn as_text(at: &At<'_>) -> Option<Text> {
    Some(Text {
        text: at.text()?.to_string(),
        span: at.span(),
    })
}

fn fields(at: &At<'_>) -> Vec<Field> {
    let pairs = at.pairs().into_iter();
    pairs
        .map(|pair| Field {
            name: pair.name().to_string(),
            key: pair.key.span(),
            value: pair.value.span(),
            alias: pair.key.through_alias,
        })
        .collect()
}

fn state_path(path: &EffectPath) -> String {
    let segments = path.0.iter().map(|segment| match segment {
        PathSegment::Name(name) => name.as_str(),
        PathSegment::Pass(_) => "iter_<N>",
    });
    segments.collect::<Vec<_>>().join(".")
}

/// The mode of the condition *at* is, by the compiler's own rule.
pub(super) fn mode_of(at: &At<'_>) -> ConditionMode {
    let value = at.value();
    value.as_dict().map_or(ConditionMode::Model, condition_mode)
}

fn condition(at: &At<'_>, field: &str) -> Option<Condition> {
    let at = at.get(field)?.value;
    if !at.is_mapping() {
        return None;
    }
    let mode = mode_of(&at);
    let asked = match mode {
        ConditionMode::Cel => "expr",
        ConditionMode::Model => "template",
        ConditionMode::Decision => "question",
    };
    Some(Condition {
        field: field.to_string(),
        mode: mode.as_str().to_string(),
        text: at.get(asked).and_then(|pair| as_text(&pair.value)),
        span: at.span(),
    })
}

fn limit(at: &At<'_>, name: &str) -> Option<Limit> {
    let at = at.get(name)?.value;
    let Value::Int(IntValue::Small(value)) = at.value() else {
        return None;
    };
    Some(Limit {
        name: name.to_string(),
        value,
        span: at.span(),
    })
}

fn used(at: &At<'_>) -> Option<Used> {
    let ways = [
        ("path", UsedBy::Path),
        ("ref", UsedBy::Ref),
        ("orchestration", UsedBy::Orchestration),
        ("inline", UsedBy::Inline),
    ];
    ways.into_iter().find_map(|(key, by)| {
        let document = as_text(&at.get(key)?.value)?;
        let is_set = !py_strip(&document.text).is_empty();
        is_set.then_some(Used { by, document })
    })
}

fn tool<'d>(at: &At<'d>, step: &Step) -> Option<Tool<'d>> {
    if step.kind == "tool" {
        let at = at.get("provider")?.value;
        let name = at.text()?.to_string();
        return Some(Tool { name, at });
    }
    let condition = step.condition.as_ref()?;
    let is_decision = condition.mode == ConditionMode::Decision.as_str();
    is_decision.then_some(())?;
    Some(Tool {
        name: DECISION_PROVIDER.to_string(),
        at: at.get(&condition.field)?.value.get("mode")?.value,
    })
}

fn adapters<'d>(at: &At<'d>, step: &Step) -> Vec<At<'d>> {
    if step.kind != "prompt" {
        return Vec::new();
    }
    let provider = at.get("provider").map(|pair| pair.value);
    let fallbacks = at.get("provider_fallbacks");
    let fallbacks = fallbacks.map_or(Vec::new(), |pair| pair.value.items());
    provider.into_iter().chain(fallbacks).collect()
}
