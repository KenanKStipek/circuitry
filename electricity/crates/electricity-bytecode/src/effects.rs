//! The per-effect-type option structs, field for field from
//! Circuitry's `PromptDefinition`, `ToolDefinition`, `UseDefinition`,
//! `YieldDefinition` and `ReflectorDefinition` (issue #408's Scope
//! section). Each struct's doc comment maps every field back to the
//! Python dataclass field it carries; `tests/definition_fields.rs`
//! checks this mapping stays exhaustive as Circuitry's dataclasses grow.
//!
//! Fields shared by every effect type live on [`crate::op::Op`] instead
//! of being repeated here: `name` (the Python dataclass's own `name`),
//! `on_error`, and `enabled`. `group` is per-type (only `PromptDefinition`
//! and `ToolDefinition` have it), so it stays on [`PromptOp`]/[`ToolOp`].

use crate::param::ParamNode;
use crate::region::{ExpectCondition, Region};
use crate::template::TemplateText;
use electricity_value::Value;
use indexmap::IndexMap;
use serde::Serialize;

/// `RetryPolicyDef`. Defaults: `max_attempts` 1, `backoff_ms` 1000.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub backoff_ms: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_attempts: crate::defaults::RETRY_MAX_ATTEMPTS,
            backoff_ms: crate::defaults::RETRY_BACKOFF_MS,
        }
    }
}

/// `core/timeout_ref.py::TimeoutFrom` -- a `timeout_ms: {from: <path>,
/// default: <int>}` (issue #564). Field names are the Python
/// dataclass's own (`path`, `default`), so a projection of either side
/// reads the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimeoutFrom {
    pub path: String,
    /// A positive integer when present (checked at compile time).
    pub default: Option<i64>,
}

/// `PromptDefinition.timeout_ms`/`ToolDefinition.timeout_ms`
/// (`int | TimeoutFrom | None`): an integer literal, or a reference
/// read from state at each attempt's dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TimeoutMs {
    Literal(i64),
    From(TimeoutFrom),
}

/// `AssetRefDef`. `reference` carries Python's `ref` field — renamed
/// since `ref` is a Rust keyword.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssetRef {
    pub kind: String,
    pub reference: String,
}

/// `MessageDef.role`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// `core/prompt_files.py::DispatchFileSource` -- a prompt's `template`/
/// message `content` of `{file: {from: <state path>}, within: <dir>}`
/// (issue #578), read when the effect dispatches. Field names are the
/// Python dataclass's own, so a projection of either side reads the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DispatchFile {
    /// The state path holding the file's path.
    pub path_from: String,
    /// A literal absolute `within` directory.
    pub within: Option<String>,
    /// `input.<name>`, when `within` is read from the run's inputs.
    pub within_from: Option<String>,
    /// For a limited document, the project the resolved `within` must stay
    /// inside; `None` for a trusted one.
    pub confine_to: Option<String>,
}

/// `MessageDef`.
#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: TemplateText,
    /// `MessageDef.file`: `content` is read from this file at dispatch (and
    /// is then empty).
    pub file: Option<DispatchFile>,
}

/// `PromptDefinition.prompt_type`. `"image"` is refused at compile time
/// (`core/compiler.py`) and so has no variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PromptType {
    Text,
    Json,
    Boolean,
    Tool,
    Number,
    Array,
    Object,
}

/// `PromptDefinition.routing_override` (`bool | str | None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum RoutingOverride {
    Bool(bool),
    Named(String),
}

/// `PromptDefinition.template`/`.messages` — exactly one of the two is
/// present, mirroring the Python dataclass's own either/or fields rather
/// than inventing a third "neither" state the compiler already rejects.
///
/// Known divergence (crate docs): Python's two fields aren't mutually
/// exclusive by construction, only by convention — a document setting
/// both compiles, and `template` wins at run time (`core/prompt.py`'s
/// `_materialize_input`), so the compiler discards `messages` in that
/// case rather than carrying a value nothing ever reads.
#[derive(Debug, Clone, Serialize)]
pub enum PromptContent {
    Template(TemplateText),
    /// `PromptDefinition.template_file` (`template` is then `None`): the
    /// template is read from this file at dispatch (issue #578).
    TemplateFile(Box<DispatchFile>),
    Messages(Vec<Message>),
}

/// `PromptDefinition`, minus `name`/`on_error`/`enabled` (on
/// [`crate::op::Op`]).
#[derive(Debug, Clone, Serialize)]
pub struct PromptOp {
    /// `template`/`messages`.
    pub content: PromptContent,
    /// `prompt_type`. Default `Text` (Python default `"text"`).
    pub prompt_type: PromptType,
    pub schema: Option<Value>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub provider_fallbacks: Vec<String>,
    pub routing_override: Option<RoutingOverride>,
    /// `params` — the adapter's own model parameters, not a tool's
    /// `params:` (that's [`ToolOp::params`]).
    pub model_params: Option<ParamNode>,
    pub timeout_ms: Option<TimeoutMs>,
    /// Default `false`.
    pub deterministic: bool,
    pub inputs: Option<ParamNode>,
    pub assets: Vec<AssetRef>,
    /// What the document has whoever runs the model do
    /// (`electricity_config::prompt_capabilities` of the effect as it is
    /// written): checked against its consent when the prompt runs. A model or
    /// provider that the user's own profile puts here isn't in it.
    pub needs: std::collections::BTreeSet<String>,
    /// `None` unless `retries:` was a *non-empty* mapping (Python's `if
    /// retries_raw and isinstance(retries_raw, dict)`, `core/compiler.py:
    /// 1582-1589`) -- `retries: {}` is `None` too, so `runtime.
    /// default_prompt_retries` applies (issue #498). Unlike
    /// `ToolOp`/`UseOp::retries`, which default to `RetryPolicy::default()`
    /// right here because a tool/`use` effect always has *some* retry
    /// policy, a prompt's own run-time default can come from `runtime:`
    /// instead, so the "absent" state has to survive compilation.
    pub retries: Option<RetryPolicy>,
    pub description: Option<String>,
    pub group: Option<String>,
    /// `split.budget_tokens`, when the effect's own `split:` block sets it
    /// (issue #672/#682): outranks `runtime.complexity.splitting.models`/
    /// `max_input_tokens`, and splits even when the runtime switch is off.
    pub split_budget_tokens: Option<i64>,
    /// `split.enabled` (issue #682): `Some(false)` always opts this effect
    /// out, even with the runtime switch on; `Some(true)`/`None` follow
    /// the runtime switch (`split_budget_tokens` above still splits
    /// regardless, Python's own precedence).
    pub split_enabled: Option<bool>,
    /// `split.max_parts` (issue #682): overrides `runtime.complexity.
    /// splitting.max_parts` for this effect's own widest fan-out.
    pub split_max_parts: Option<i64>,
    /// `split.separator` (issue #682): the native `join` merge's own
    /// joiner for a `text` prompt, overriding the default blank line.
    pub split_separator: Option<String>,
    /// `split.merge.template` (issue #682): a reduce prompt's own Mustache
    /// template, `parts` bound to the collected part values -- required
    /// for any `prompt_type` the native `join`/`concat` rule doesn't
    /// cover. Forwarded onto both generated prompts unrewritten (every
    /// level rewrites its own copy against its own loop's collected
    /// value).
    pub split_merge_template: Option<String>,
}

/// `ToolDefinition`, minus `name`/`on_error`/`enabled`.
#[derive(Debug, Clone, Serialize)]
pub struct ToolOp {
    pub provider: String,
    /// `params` — already past the security-sensitive-key literal check
    /// (DESIGN.md §5.2) and `allowed_commands` must-be-literal check.
    pub params: ParamNode,
    /// `params_json`, parsed as JSON once rendered (DESIGN.md §5.2) at
    /// run time.
    pub params_json: Option<TemplateText>,
    pub prompt: Option<TemplateText>,
    pub model: Option<String>,
    pub timeout_ms: Option<TimeoutMs>,
    pub retries: RetryPolicy,
    pub expect: Option<ExpectCondition>,
    pub description: Option<String>,
    pub group: Option<String>,
    /// `http`'s own literal `params.headers` entries whose value is a
    /// `{secret: <name>, prefix?: <text>}` reference (issue #725), by
    /// header name -- extracted once, at compile time, from the
    /// document's own literal `params.headers` only (never from
    /// `params_json`, which the compiler's own placement check refuses
    /// to carry one in at all). Empty for every provider but `http`,
    /// and for `http` whenever its own `headers` names no secret.
    pub secret_headers: IndexMap<String, crate::secrets::SecretRef>,
    /// `ToolDefinition.prompt_file`: an `agent` effect's `params.prompt` of
    /// `{file: {from: <state path>}, within: <dir>}` (issue #591), compiled
    /// for parity with `cof check`; `prompt` is then absent from `params`.
    /// `electricity_tools::agent::AgentPlugin` reads it, once per dispatch,
    /// strictly before `params_json` is rendered (issue #720).
    pub prompt_file: Option<DispatchFile>,
    /// `ToolDefinition.limited`: true for a tool effect compiled from a
    /// document not run by path (a `use`-nested child, a reflector or
    /// decomposition plan, stdin, an SDK string). An `http` effect on a
    /// limited document may never name `save_to`/`within`
    /// (`core/tool.py::reject_limited_save_to`'s own check, ported), whether
    /// from its literal `params`, a rendered `params_json` overlay, or a
    /// profile that switched the provider to `http`, checked at dispatch
    /// against the fully rendered params. The `systemone` provider's file
    /// access is confined by this too.
    pub limited: bool,
    /// `ToolDefinition.confine_to`: the project a limited `systemone`
    /// effect's `within` must stay inside, from the document's own
    /// `confinement_root`; `None` when not limited, or when a limited
    /// document has no project of its own.
    pub confine_to: Option<String>,
}

/// `UseDefinition.ref`/`.path`/`.orchestration`/`.inline` — exactly one
/// present (checked at compile time).
#[derive(Debug, Clone, Serialize)]
pub enum UseSource {
    /// A name in a library, looked up when the effect runs.
    Ref(String),
    Path(String),
    Orchestration(String),
    Inline(TemplateText),
    /// `UseDefinition.inline_document` (#778): a reflector's generated
    /// plan, already parsed and normalized -- never set from a document's
    /// own YAML, only built by `exec::reflector`'s own synthetic `use`.
    /// Unlike `Inline`, there is no YAML text here to dump and reparse:
    /// every string leaf still composes against the enclosing scope
    /// (`exec::use_::load_child`'s own leaf-by-leaf walk), but the
    /// document's own key order survives, and its digest is the sha256
    /// of its canonical JSON text, not of rendered YAML.
    InlineDocument(Value),
}

/// `core/resume.py::ResumeMode` -- a `use`'s or a `dynamic`'s own
/// `resume:` (#590), carried into the compiled IR (issue #727) so
/// `--resume` can tell a saved node that did not finish without error
/// apart: `Continue` (the default) reuses it -- a `use`'s own finished
/// child record, when one is saved (`runtime.state.record_children`),
/// or a `dynamic` continuing inside its own unfinished scope; `Restart`
/// drops whatever was saved and runs fresh, like a first attempt.
/// `UseOp::resume_mode` carries a `use`'s own value; `Op::resume_mode`
/// carries a `dynamic`'s (every other `NodeKind` leaves it at
/// `Continue`, never read).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum ResumeMode {
    #[default]
    Continue,
    Restart,
}

/// `UseDefinition`, minus `name`/`on_error`/`enabled`.
#[derive(Debug, Clone, Serialize)]
pub struct UseOp {
    /// `UseDefinition.parent_trusted`: whether the document carrying this
    /// effect is trusted (run by path: `DocumentOrigin::File`). A child named
    /// by `path:` gets this trust; one from a library is always limited.
    pub parent_trusted: bool,
    /// `UseDefinition.resume` (#590/#727): `continue` or `restart`.
    pub resume_mode: ResumeMode,
    pub source: UseSource,
    pub inputs: Option<ParamNode>,
    /// `outputs`, already normalized (DESIGN.md §4 step 3) to a name ->
    /// source-path mapping.
    pub outputs: Option<IndexMap<String, String>>,
    /// Default `true`.
    pub validate: bool,
    pub retries: RetryPolicy,
    pub expect: Option<ExpectCondition>,
    pub description: Option<String>,
    /// `UseDefinition.allow_tools` (#772): tool providers a generated
    /// child may use beyond what the enclosing document uses itself,
    /// statically. Literal only -- checked at compile time.
    pub allow_tools: std::collections::BTreeSet<String>,
    /// `UseDefinition.force_generated` (#772): true only for the
    /// synthetic 'use' a reflector builds for its own generated plan,
    /// which has no author template of its own to compare against and
    /// so is unconditionally generated.
    pub force_generated: bool,
    /// `UseDefinition.generating_effect_path_override` (#772): the
    /// dotted state path of the effect that actually generated this
    /// child, named in a generated-document refusal so the fix is
    /// actionable. `None` for an ordinary 'use' effect (its own node
    /// path is the generating effect); `Some` for the reflector's own
    /// synthetic 'use', set to the reflector's own path.
    pub generating_effect_path_override: Option<String>,
    /// `UseDefinition.model` (#1115): what a profile says for this step, never
    /// the document -- the model that the called document runs with, where its
    /// own steps name none.
    pub model: Option<String>,
    /// `UseDefinition.provider` (#1115): the same for the adapter, or
    /// `adapter:model`.
    pub provider: Option<String>,
}

/// `YieldDefinition`, minus `name`/`on_error`/`enabled`.
#[derive(Debug, Clone, Serialize)]
pub struct YieldOp {
    /// `template`, non-empty (checked at compile time). `Escape::None`
    /// (prompt-shaped text, #397).
    pub template: TemplateText,
    pub inputs: Option<ParamNode>,
    pub description: Option<String>,
}

/// `ReportDefinition.level` (#605). Defaults to `Info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ReportLevel {
    Info,
    Warning,
}

/// `ReportDefinition`, minus `name`/`enabled` (`ReportDefinition` has no
/// `on_error` field of its own -- a report never fails the run, #605).
#[derive(Debug, Clone, Serialize)]
pub struct ReportOp {
    /// Rendered like a prompt template: `Escape::None`, composable
    /// (`{{> name}}` partials allowed), the same scope a prompt template
    /// sees.
    pub message: TemplateText,
    /// `data`, already walked into a [`ParamNode`] tree: a bare
    /// `{from: <path>}` leaf (no `default:`/`as:` -- a report never fails
    /// on an unresolved path, so there is nothing either would be for)
    /// becomes `ParamNode::From`; a string becomes `ParamNode::Template`
    /// (`Escape::None`); anything else is kept as written. `None` when
    /// the effect has no `data:` at all.
    pub data: Option<ParamNode>,
    pub level: ReportLevel,
    pub description: Option<String>,
}

/// `ReflectorDefinition`, minus `name`/`enabled` (`ReflectorDefinition`
/// has no `on_error` field of its own).
#[derive(Debug, Clone, Serialize)]
pub struct ReflectorOp {
    /// `inner` — the reflector's own `effects:`, compiled as an ordinary
    /// nested region (DESIGN.md §5.2), not folded into `LeafKind`.
    pub inner: Box<Region>,
    /// Default `"propose_steps"`.
    pub plan_from_step: String,
    /// Default `1`.
    pub max_iterations: u32,
    /// Default `"generated"`.
    pub generated_key: String,
    /// Default `true`.
    pub stop_on_done: bool,
    /// Defaults to Circuitry's reflector prime, copied byte for byte by
    /// `electricity/scripts/generate_reflector_prime.py --check` into
    /// `electricity-compiler`'s `src/reflector_prime.txt`.
    pub prime_template: TemplateText,
    /// Default `8`.
    pub max_effects: u32,
    /// Default `3`; `0` asks nobody again.
    pub max_repairs: u32,
    /// `ReflectorDefinition.allow_tools` (#772): tool providers the
    /// generated plan may use beyond what the enclosing document uses
    /// itself, statically.
    pub allow_tools: std::collections::BTreeSet<String>,
}
