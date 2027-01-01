//! The plan side: compiling a document into the tree `osi` displays
//! (DESIGN.md §5, `PlanTree`). O-1 fills in the tree itself — the path
//! pattern matching against state and event paths, `use` grafting, and
//! the fallback for a document that fails to compile.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use electricity_bytecode::{
    EffectPath, LeafKind, NodeKind, OnError, Op, PathSegment, Program, Region, UseSource,
};
use electricity_compiler::bundled::BundledPath;
use electricity_compiler::library_sources::Registry;
use electricity_compiler::project_root::child_confinement_root;
use electricity_compiler::prompt_files::document_path;
use electricity_compiler::use_children::{find_file_of_run, find_orchestration_file_of_run};
use electricity_compiler::{
    CheckOptions, DocumentOrigin, DocumentText, Loaded, RunCheckError, check_for_run, file_cache,
    library, merged_runtime_block, post_state_checks, pre_state_checks, prepare_document,
    prepare_text,
};

use crate::text_of_run::{self, DocumentOfRun, KeptText, NotTheText, RecordedHashes, UseStep};

/// `-e key=value` parsing, re-exported so a caller of `compile`
/// never needs its own direct dependency on the `electricity` crate
/// just to build the `inputs` map this module's own functions take.
pub use electricity::parse_inputs;

/// The inputs of a run, as `-e` has them.
pub type RunInputs = indexmap::IndexMap<String, String>;

/// Compiles `path` with the same options a real `electricity <config>
/// <path> -e k=v...` run would check it against: calling code has
/// already decided to run the document, so preflight and trust checks
/// are skipped here, not reimplemented.
///
/// With a config, this is exactly `electricity::check_options` — the
/// one place that options a real `electricity` run uses are built, so
/// osi's own plan can't drift from what the engine itself checks a
/// document against (its `config_runtime` merge included, e.g. a
/// config-defined `concurrency_groups`). With none, this never
/// reproduces `cof`'s own config discovery (the global or project
/// `circuitry.config.json` layers `cof run` resolves with no
/// `--config`) — [`compile_with_discovery`] is the entry point that
/// does, by discovering that same config first and handing this
/// function `Some(path)` to a temp file holding it. Without a config,
/// there is nothing for `check_options` to read a `runtime:` block
/// from, so this builds
/// `CheckOptions` the same way directly — `Default` plus field
/// assignment, not a struct literal: its field list is still growing
/// as electricity's compiler lanes land, and a literal would need an
/// update, silently defaulting the rest being correct here, every time
/// one does.
pub fn compile(
    path: &Path,
    config: Option<&Path>,
    inputs: &indexmap::IndexMap<String, String>,
) -> Result<Program, RunCheckError> {
    check_for_run(path, &plan_check_options(config, inputs))
}

/// The plan of the run that wrote *state*, from the text that is that run's
/// ([`text_of_run`]); of a run that hasn't written one yet, from the document as
/// it is. Without the run's text there is no plan, and the steps of a document
/// that it uses are left out when that one is another by now;
/// [`PlanTree::change_notice`] says so. *working_dir* is as in
/// [`PlanTree::from_program_with_config`]. *replaced* is the plan that the run has
/// had until now: it knows of used documents that the state has no hash of any more.
pub fn compile_for_run(
    document: &DocumentOfRun,
    state: Option<&Value>,
    config: Option<&Path>,
    inputs: &RunInputs,
    working_dir: Option<&Path>,
    replaced: Option<&PlanTree>,
) -> Result<PlanTree, RunCheckError> {
    let _files = file_cache::enter();
    let options = plan_check_options(config, inputs);
    let runtime = options.config_runtime.as_ref();
    let found = text_of_run::text_of_run(document, state, runtime);
    let ran = state.and_then(text_of_run::hash_in).map(str::to_string);
    let mut plan = match &found.text {
        None => PlanTree::empty(),
        Some(text) => {
            let loaded = text.load(runtime)?;
            let merged = merged_runtime_block(&options, &loaded.document);
            pre_state_checks(&loaded, &options, merged.as_ref())?;
            let program = post_state_checks(&loaded, merged.as_ref())?;
            let runtime = with_own_library(&program, options.config_runtime.clone());
            let mut plan = PlanTree::from_program_with_loader(
                &program,
                working_dir,
                runtime.as_ref(),
                RanBefore {
                    state,
                    replaced,
                    kept: &document.kept,
                },
                &|child: &UseChild| compile_use_child(child, config),
            );
            plan.document_description = description_in(&loaded.document);
            plan.document_hash = program.document.and_then(|document| document.digest);
            plan
        }
    };
    plan.config_runtime = options.config_runtime;
    plan.document_hash = ran.or(plan.document_hash);
    plan.not_the_text = found.not_the_text;
    Ok(plan)
}

/// The `runtime:` block of *config*.
pub(crate) fn config_runtime(config: Option<&Path>) -> Option<electricity_value::Value> {
    plan_check_options(config, &RunInputs::default()).config_runtime
}

#[allow(clippy::field_reassign_with_default)]
fn plan_check_options(
    config: Option<&Path>,
    inputs: &indexmap::IndexMap<String, String>,
) -> CheckOptions {
    match config {
        Some(config_path) => electricity::check_options(config_path, inputs),
        None => {
            let mut options = CheckOptions::default();
            options.skip_preflight = true;
            options.trust_document = true;
            options.inputs = inputs.clone();
            options
        }
    }
}

/// [`compile`] for a `use` child (issue #943), whose inputs
/// come from its parent's `inputs:` as the run renders them, which a
/// plan can't know: each one it declares without a `default:` gets a
/// [`stand_in_inputs`] value. An input's value is only ever checked
/// against its declared type here, never compiled into the program,
/// so the stand-ins can't change the child's steps. The run's own
/// inputs are not passed: the engine gives a child its rendered
/// `use.inputs` and nothing else.
///
/// The stand-ins go in as a whole `input` namespace, not one entry
/// each, so an input named `prime` or `_token` is met too.
///
/// The files that a library's document reads can be anywhere in the folder that
/// it came in, as in a run.
fn compile_use_child(child: &UseChild, config: Option<&Path>) -> Result<Program, RunCheckError> {
    let _files = file_cache::enter();
    let mut options = plan_check_options(config, &indexmap::IndexMap::new());
    let loaded = child.load(options.config_runtime.as_ref())?;
    options.profile_inputs.insert(
        "input".to_string(),
        electricity_value::Value::Dict(stand_in_inputs(&loaded.document)),
    );
    let runtime = merged_runtime_block(&options, &loaded.document);
    pre_state_checks(&loaded, &options, runtime.as_ref())?;
    post_state_checks(&loaded, runtime.as_ref())
}

/// A value of its declared type for every input the document
/// declares without a `default:`, whatever its `required:` says: a
/// value of the declared type passes for an optional input too, and
/// the input check takes any truthy `required:` as required, so a
/// `required: 1` with no value would be called a missing input
/// instead of the schema error it is.
fn stand_in_inputs(document: &electricity_value::Value) -> electricity_value::Dict {
    use electricity_value::{Dict, Value as DocumentValue};
    fn field<'a>(mapping: &'a DocumentValue, name: &str) -> Option<&'a DocumentValue> {
        mapping.as_dict()?.get(&DocumentValue::from(name))
    }
    let mut stand_ins = Dict::new();
    let declared = field(document, "interface")
        .and_then(|interface| field(interface, "inputs"))
        .and_then(DocumentValue::as_dict);
    for (name, spec) in declared.into_iter().flatten() {
        if field(spec, "default").is_some() {
            continue;
        }
        let declared_type = match field(spec, "type") {
            Some(DocumentValue::Str(declared_type)) => declared_type.as_str(),
            _ => "string",
        };
        let stand_in = match declared_type {
            "number" | "integer" => DocumentValue::from(0i64),
            "boolean" => DocumentValue::from(false),
            "array" => DocumentValue::from(Vec::<DocumentValue>::new()),
            "object" => DocumentValue::from(Dict::new()),
            _ => DocumentValue::from(""),
        };
        stand_ins.insert(name.clone(), stand_in);
    }
    stand_ins
}

/// The inputs `osi watch` compiles a watched run's plan with (issue
/// #933): the run's own `input` namespace, read off a state it wrote,
/// with `set` (`osi watch`'s own `-e` entries) laid over it. A string
/// value is passed as its own text, and any other value as its JSON
/// text, which the compiler reads back the way it reads an `-e` value
/// (`cli_inline_entries`). A state with no `input` object gives only
/// `set`. `Err` is a malformed `-e` entry.
pub fn watched_run_inputs(
    state: &Value,
    set: &[String],
) -> Result<indexmap::IndexMap<String, String>, String> {
    let mut inputs: indexmap::IndexMap<String, String> = state
        .get("input")
        .and_then(Value::as_object)
        .map(|namespace| {
            namespace
                .iter()
                .map(|(key, value)| {
                    let text = match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (key.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default();
    for (key, value) in parse_inputs(set)? {
        inputs.insert(key, value);
    }
    Ok(inputs)
}

/// The inputs `osi <doc>` compiles its plan with: `set` (its `-e` entries)
/// over the inputs of the `--state` file, over those of the profile, as both
/// engines lay them (#1117). A file that can't be read gives none: the engine
/// says what is wrong with it. `Err` is a malformed `-e` entry.
pub fn started_run_inputs(
    orchestration: &Path,
    profile: Option<&Path>,
    state: Option<&Path>,
    set: &[String],
) -> Result<indexmap::IndexMap<String, String>, String> {
    let mut input = profile
        .and_then(|file| {
            let document = electricity_compiler::load_document(orchestration).ok()?;
            let profile = electricity_compiler::profile::load_profile(file, &document).ok()?;
            let inputs = profile.inputs.iter();
            Some(
                inputs
                    .filter_map(|(key, value)| {
                        Some((key.as_str()?.to_string(), serde_json::to_value(value).ok()?))
                    })
                    .collect::<serde_json::Map<String, Value>>(),
            )
        })
        .unwrap_or_default();
    let saved = state
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if let Some(Value::Object(saved)) = saved {
        match saved.get("input") {
            Some(Value::Object(saved)) => input.extend(saved.clone()),
            Some(_) => {}
            // A state without `input` has its inputs at the top
            // (`state_ns::migrate_legacy_state`).
            None => input.extend(saved.into_iter().filter(|(key, _)| {
                !matches!(key.as_str(), "prime" | "runtime") && !key.starts_with('_')
            })),
        }
    }
    watched_run_inputs(&serde_json::json!({ "input": input }), set)
}

/// A document's own top-level `description:` (issue #908): a string,
/// or `None` with none at all (an engine refuses a non-string one
/// when it loads the document, so osi never shows one), or when the
/// file can no longer be read.
fn read_document_description(path: &Path) -> Option<String> {
    description_in(&electricity_compiler::load_document(path).ok()?)
}

fn description_in(document: &electricity_value::Value) -> Option<String> {
    match document
        .as_dict()?
        .get(&electricity_value::Value::Str("description".to_string()))?
    {
        electricity_value::Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

/// The config [`compile_with_discovery`] actually used, when it used
/// one at all: a `use` child must
/// compile against this exact same config, not the original call's
/// own (possibly absent) `--config` argument, or a `group:` defined
/// only in a discovered global/project config -- resolved fine for the
/// root document -- would still be lost again for every child. Holding
/// the discovered case's own [`tempfile::NamedTempFile`] here, rather
/// than just its path, keeps that file from being deleted before a
/// child document gets its own chance to read it.
pub enum DiscoveredConfig {
    /// An explicit `--config`/`CIRCUITRY_CONFIG` path, or one
    /// `compile_with_discovery` was never asked to discover at all --
    /// already a real file with its own lifetime.
    Path(PathBuf),
    /// A discovered global+project config, materialized into a temp
    /// file by [`compile_with_discovery`] itself.
    Discovered(tempfile::NamedTempFile),
}

impl DiscoveredConfig {
    pub fn path(&self) -> &Path {
        match self {
            DiscoveredConfig::Path(p) => p,
            DiscoveredConfig::Discovered(f) => f.path(),
        }
    }
}

/// [`compile`], after first discovering the config a bare `cof run
/// <doc>` (no `--config`) would layer on its own from `home`/`cwd`
/// (issue #433; `config_discovery::discover_merged_config`) when
/// `config` is `None` -- the global config plus a *trusted* project
/// config found in `cwd`. With an explicit `config`, this is exactly
/// `compile`: discovery only ever stands in for the no-`--config`
/// case, the same as `cof run` itself. `circuitry_config_env` is
/// `CIRCUITRY_CONFIG`'s own value, when set -- `cli/config.py::
/// find_config_path`'s precedence has it *replace* global/project
/// discovery entirely, the same as `config` itself, not layer on top
/// of them (and, like `config`, needs no trust check: a file named by
/// the environment is already trusted as given). Falls back to
/// `compile`'s own existing no-config behaviour whenever discovery
/// finds nothing, or a temp file for its own output can't be made or
/// written -- this must never be the reason a plan compile fails that
/// otherwise wouldn't have.
///
/// Returns the config actually used alongside the compiled `Program`
/// (`None` only for the no-config-at-all case) -- see
/// [`DiscoveredConfig`]'s own doc comment.
pub fn compile_with_discovery(
    path: &Path,
    config: Option<&Path>,
    inputs: &indexmap::IndexMap<String, String>,
    home: &Path,
    cwd: &Path,
    trust_env: Option<&str>,
    circuitry_config_env: Option<&Path>,
) -> Result<(Program, Option<DiscoveredConfig>), RunCheckError> {
    let config = discover_config(config, home, cwd, trust_env, circuitry_config_env);
    let used = config.as_ref().map(DiscoveredConfig::path);
    compile(path, used, inputs).map(|program| (program, config))
}

/// The config that [`compile_with_discovery`] compiles with.
pub fn discover_config(
    config: Option<&Path>,
    home: &Path,
    cwd: &Path,
    trust_env: Option<&str>,
    circuitry_config_env: Option<&Path>,
) -> Option<DiscoveredConfig> {
    if let Some(named) = config.or(circuitry_config_env) {
        return Some(DiscoveredConfig::Path(named.to_path_buf()));
    }
    let discovered = crate::config_discovery::discover_merged_config(home, cwd, trust_env)?;
    let mut file = tempfile::NamedTempFile::new().ok()?;
    std::io::Write::write_all(&mut file, discovered.to_string().as_bytes()).ok()?;
    Some(DiscoveredConfig::Discovered(file))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Chain,
    Tree,
}

/// A leaf's own effect type (DESIGN.md §6.2/§6.3's "show the effect
/// kind from the plan (tool, prompt, use, yield) instead of `effect`"
/// — #433): the plan is the only source that can tell a `use`/`yield`
/// leaf from a generic one before its own state node ever carries a
/// distinguishing field (a tool's `provider`, a prompt's `adapter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafEffectKind {
    Tool,
    Prompt,
    Use,
    Yield,
    Reflector,
}

impl LeafEffectKind {
    pub fn label(self) -> &'static str {
        match self {
            LeafEffectKind::Tool => "tool",
            LeafEffectKind::Prompt => "prompt",
            LeafEffectKind::Use => "use",
            LeafEffectKind::Yield => "yield",
            LeafEffectKind::Reflector => "reflector",
        }
    }
}

/// What kind of plan node matched a concrete path — enough for the
/// status/skip-reason rules (DESIGN.md §2) and the details-pane summary
/// to tell containers from leaves without re-matching the IR.
#[derive(Debug, Clone)]
pub enum PlanEntryKind {
    Leaf(LeafEffectKind),
    Loop {
        max_concurrency: Option<u32>,
        flow: Flow,
        named: bool,
        /// `each.in`'s own literal dotted path (`"input.topics"`) --
        /// issue #678's Starting state needs a named loop's own pass
        /// count before any event at all, resolved against the run's
        /// own input rather than a state node's `progress.total`
        /// (which doesn't exist yet). `None` for a `while` loop.
        each_in_path: Option<String>,
        /// `each.as`'s own name (`"topic"`), alongside `each_in_path`
        /// above -- `None` under the same condition.
        each_as: Option<String>,
    },
    If {
        named: bool,
        /// The compiled condition's own mode and text (issue #635's
        /// Flow screen: a decision row's dim second line) — `None`
        /// only for a plan built with no real `Region::If` behind it
        /// at all (never true for a compiled plan; `PlanTree::empty`
        /// has no `If` entries to begin with).
        condition: Option<ConditionInfo>,
        /// Every real path the `then` branch directly contributes
        /// (`iter_*` placeholder included, same shape as
        /// `branch_alternates`'s own entries) — the Flow screen's own
        /// inference for an unnamed `if` reads these against the rows
        /// actually observed; a *named* if's own taken/untaken branch
        /// instead reads `meta.branch` directly, but still carries
        /// these for its condition's untaken-branch summary line.
        then_paths: Vec<String>,
        /// The `else` branch's own direct paths, empty when the `if`
        /// has no `else` at all.
        else_paths: Vec<String>,
    },
    Dynamic {
        flow: Flow,
    },
    TryFinally,
}

/// [`PlanTree::named_if_step`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct IfStep {
    pub(crate) in_then: bool,
    pub(crate) in_else: bool,
    /// Two `if`s of one name, in the two branches of another, share the
    /// path: either could be the one that has it.
    pub(crate) shared: bool,
}

/// A compiled `if`'s own condition, reduced to what a front end can
/// show (issue #635's Flow screen: a decision row's dim second line,
/// and the selected pane's own condition line) — never the full
/// [`electricity_bytecode::Condition`]/[`electricity_bytecode::TemplateText`]
/// shape, since nothing here needs to re-evaluate or re-render either,
/// only display a short, already-final piece of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionInfo {
    pub mode: ConditionMode,
    /// The CEL expression verbatim, or a model-mode template or a
    /// decision's question on one line, one space between words —
    /// never cut short here; a caller with a column budget cuts it with
    /// `…` at display time.
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionMode {
    Cel,
    Model,
    Decision,
}

/// One unnamed `if`'s own decision, recorded in document order
/// (issue #635's Flow screen) — an unnamed `if` writes no node and
/// fires no event (DESIGN.md §1.3), so it has no path of its own for
/// a caller to look up the way a named one's can be, via
/// `PlanTree::match_path`; `host_path` is the chain/tree scope its
/// own `PlanEntry` was folded into instead (the same path
/// `is_transparent`'s own doc comment already describes as "exactly
/// its enclosing scope's"), which can and often does hold more than
/// one unnamed `if`'s entry at once. The Flow screen enumerates
/// `PlanTree::unnamed_if_decisions` directly, in this same document
/// order, rather than trying to recover each one from `host_path`
/// alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnnamedIfDecision {
    pub host_path: String,
    pub condition: Option<ConditionInfo>,
    pub then_paths: Vec<String>,
    pub else_paths: Vec<String>,
    /// Every real path the same chain has *after* this `if`
    /// (`Region::Block`'s own declaration order) -- empty when this
    /// `if` wasn't reached through `walk_block` at all (a tree
    /// `Parallel` branch, or directly under a named loop's body with
    /// no enclosing chain), since "a later sibling started" has no
    /// meaning there. An `if` with no `else` reads "nothing ran" once
    /// any of these has started, not only once its own host has
    /// finished (issue #635: a later chain member starting already
    /// proves this one's own `then` never will).
    pub later_siblings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PlanEntry {
    pub name: Option<String>,
    pub on_error: OnError,
    pub enabled: bool,
    pub kind: PlanEntryKind,
    /// The flow of the *container* this entry sits directly inside
    /// (`None` for the document root) — DESIGN.md §2.1 rule 1 only
    /// applies to a chain-flow container.
    pub parent_flow: Option<Flow>,
    /// A tool leaf's own `provider`, or a prompt leaf's own adapter
    /// (`None` for every other kind) — issue #613's "agents in
    /// flight" needs the tool case for a row events alone have
    /// confirmed running, before state ever carries a node (and so a
    /// `meta.provider`) for it at all; issue #631's now pane needs
    /// the prompt case for a row known only from `--events` (a
    /// tree-loop pass's prompt), which never gets a state node (and
    /// so a `meta.adapter`) while it runs either.
    pub provider: Option<String>,
    /// A prompt leaf's own `model` (`None` for every other kind, and
    /// for a prompt with none set) — issue #631's now pane, same
    /// reasoning as `provider` above.
    pub model: Option<String>,
    /// A prompt leaf's own template source, verbatim and unrendered
    /// (`None` for every other kind) — the Tape's own preview line
    /// for a queued prompt (issue #678), which has no `meta.
    /// prompt_sent` of its own yet to preview instead.
    pub prompt_template: Option<String>,
    /// A tool leaf's own command and args, when every one of them is
    /// a plain literal (no templating) and so already known before
    /// any run at all -- `None` for every other kind, or a tool
    /// whose own `params` needs a run's state to resolve.
    pub tool_command: Option<String>,
    /// An `http` tool leaf's own method and address, `"POST host/
    /// path"` (issue #864's Waiting row), when its own `url` is a
    /// plain literal (no templating) -- `None` for every other
    /// kind, a non-`http` tool, or an `http` tool whose own `url`
    /// needs a run's state to resolve. `method` falls back to
    /// `"GET"` the same way the row itself does once the node has
    /// one; this is never set at all when `method` is templated
    /// rather than absent or a plain literal.
    pub http_call: Option<String>,
    /// The effect's own `description:` (issue #716) -- only a tool,
    /// prompt, `use` or yield leaf carries one in the compiled
    /// bytecode; `None` for a report (no plan row) and for every
    /// container (`if`/loop/`dynamic`/try-finally), which the schema
    /// gives no `description:` of their own.
    pub description: Option<String>,
    /// A loop's own `label:` template, as the document wrote it.
    pub pass_label: Option<String>,
    /// What a `use` gives its child as `input`: `Some` for a `use`
    /// alone, its child's own defaults last.
    pub use_inputs: Option<Vec<(String, UseInput)>>,
}

/// One entry of a `use`'s `inputs:`.
#[derive(Debug, Clone, PartialEq)]
pub enum UseInput {
    /// `{from: <path>}`, read in the scope around the `use`.
    From(String),
    Value(serde_json::Value),
    /// Rendered from a template by the run: not known from the plan.
    Rendered,
}

/// One pass index resolved while matching a concrete path against a
/// `Pass` placeholder segment (DESIGN.md §2.3): the compiled loop's
/// ordinal, and the pass number taken from `iter_<n>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedPass {
    pub loop_id: u32,
    pub pass_index: u32,
}

pub struct Match<'a> {
    pub entries: &'a [PlanEntry],
    pub passes: Vec<ResolvedPass>,
}

#[derive(Default)]
struct TrieNode {
    exact: HashMap<String, TrieNode>,
    pass: Option<(u32, Box<TrieNode>)>,
    entries: Vec<PlanEntry>,
    /// Set when a report (#605/#610), named or not, resolves to this
    /// exact trie node -- orthogonal to `entries`, since an unnamed
    /// report reuses its enclosing container's own path, which can
    /// (and usually does) already carry a real `PlanEntry` of its
    /// own. `PlanTree::is_report_path` reads this directly; it is
    /// never surfaced through `Match`/`entries`, since nothing about
    /// status inference or skip reasons needs to know it -- only
    /// "should this path's own state node become a tree row" does.
    report: bool,
}

/// A `use` step whose child document osi couldn't compile
/// (issue #943), so the plan holds the step and none of the child's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncompiledUse {
    /// The `use` step's own plan path.
    pub path: String,
    /// The child document, as the step's own `path:` or `ref:` writes it.
    pub child: String,
    /// Why, in the compiler's own words.
    pub reason: String,
}

/// The text that a `use` step of a plan runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsedText {
    /// The step's own plan path.
    pub path: String,
    /// The document, as the step writes it.
    pub document: String,
    /// Its file, wherever the text was read.
    pub file: PathBuf,
    pub text: String,
}

/// A `use` step whose document isn't where a run would find it.
struct MissingUse {
    /// As in [`UsedDocument`].
    steps: Vec<UseStep>,
    /// What the states of the run had for it when the plan was made. Nothing when
    /// no run is known to have found it either.
    ran: RecordedHashes,
}

impl MissingUse {
    /// Whether the run found it after the plan was made.
    fn was_found_since(&self, state: &Value) -> bool {
        self.ran.is_empty() && !text_of_run::recorded_hashes(state, &self.steps).is_empty()
    }
}

/// The document of a `use` step.
struct UsedDocument {
    /// The `use` steps that lead to it, the step itself last.
    steps: Vec<UseStep>,
    child: UseChild,
    /// The hash of the text that osi has read.
    digest: Option<String>,
    /// What the states of the run have had for it. A state has lost it when a
    /// `use` around the step has ended.
    ran: RecordedHashes,
}

impl UsedDocument {
    /// As the step writes it.
    fn name(&self) -> &str {
        document_of(&self.steps)
    }

    fn note_what_ran(&mut self, state: &Value) {
        self.ran
            .extend(text_of_run::recorded_hashes(state, &self.steps));
    }

    /// Whether the run used another text of it, in any pass.
    fn ran_another(&self) -> bool {
        self.is_another_than(&self.ran)
    }

    fn is_another_than(&self, ran: &RecordedHashes) -> bool {
        ran.values().any(|ran| Some(ran) != self.digest.as_ref())
    }
}

/// The document that the last of *steps* names, as it writes it.
fn document_of(steps: &[UseStep]) -> &str {
    steps.last().map_or("", |step| &step.document)
}

/// What [`PlanTree::look_again`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookedAgain {
    Same,
    /// [`PlanTree::change_notice`] says something else now.
    NoticeChanged,
    /// The plan was without the run's text, which is there now.
    TextIsBack,
}

/// The compiled plan, joined against concrete state/event paths
/// (DESIGN.md §5's "Joining plan paths with state and event paths").
/// `PlanTree::empty()` is the no-plan fallback: every path matches
/// nothing, and `osi` builds its tree purely from what it observes.
pub struct PlanTree {
    id: u64,
    root: TrieNode,
    has_plan: bool,
    all_paths: Vec<String>,
    /// Where each path first comes in `all_paths`.
    positions: HashMap<String, usize>,
    /// Every leaf's own display path (a subset of `all_paths`,
    /// `iter_*` placeholder included) — the header's own "effects done
    /// out of planned" (DESIGN.md §6.3) needs exactly these, not a
    /// container's: `all_paths().iter().filter(...)` can't tell a
    /// leaf template under a named loop from a container (`match_path`
    /// doesn't resolve the literal text `"iter_*"` back against a
    /// `Pass` segment at all, since that's not a real pass index), so
    /// this is recorded directly from each op's own kind, at the same
    /// point `all_paths` itself is.
    leaf_paths: Vec<String>,
    /// Every path that corresponds to a real, separate `{value, meta}`
    /// state node once it runs -- every leaf (`leaf_paths`'s own
    /// entries), plus every *named* `if`/loop, every `dynamic`, and
    /// every `TryFinally`-shaped op (a dynamic or the document root
    /// with its own `finally:`), `iter_*` placeholder included. A
    /// *transparent* (unnamed) `if`/loop contributes no path segment
    /// and so no node of its own (DESIGN.md §1.3/§1.4: "it does not
    /// fire for unnamed if or loop containers") and is excluded here
    /// the same way `is_transparent` excludes it from a real chain
    /// sibling -- this is what the header's own "effects done out of
    /// planned" (DESIGN.md §6.3) needs to match `runtime.last_run.
    /// totals.effects_run`, which counts the root and every named
    /// container too, not only leaves.
    countable_paths: Vec<String>,
    /// Every op's display path to the earlier siblings in the same
    /// `Region::Block` call (declaration order) — DESIGN.md §2.1 rule
    /// 1's "every earlier plan sibling is complete", which needs each
    /// chain op's own direct siblings, not its whole subtree.
    earlier_siblings: HashMap<String, Vec<String>>,
    /// [`earlier_siblings`]'s own mirror (issue #863): every op's
    /// display path to the *later* siblings in the same
    /// `Region::Block` call -- the Flow rail's own level needs a not-
    /// yet-started chain sibling's name and kind straight from the
    /// plan, since it has no row of its own yet for anything observed
    /// to project it from.
    later_siblings: HashMap<String, Vec<String>>,
    /// A transparent `if`'s own two branches (#433):
    /// every real path a `then`/`else` branch contributes, mapped to
    /// every real path the *other* side contributes. Only one side
    /// ever actually runs, and the untaken side's own paths stay
    /// absent from state forever — with no node of its own to report
    /// `Skipped(UntakenBranch)` the way a *named* if's own node can,
    /// `sibling_is_complete` uses this instead: once any path on one
    /// side is observed, every path on the other is known, definitely,
    /// to belong to the branch that didn't run, not merely one that
    /// "hasn't been reached yet".
    branch_alternates: HashMap<String, Vec<String>>,
    /// Every unnamed `if`'s own decision, in document order (issue
    /// #635) — empty with no plan at all, same as every other field
    /// here.
    unnamed_if_decisions: Vec<UnnamedIfDecision>,
    /// Every display path an unnamed loop's own body directly
    /// contributes (issue #650's Time screen: only a leaf here, never
    /// a sibling at the same parent path, can expand into one row per
    /// pass) — the same flattening `collect_branch_paths` gives a
    /// named `if`'s branch, applied to every transparent loop's body
    /// found while walking a chain.
    unnamed_loop_body_paths: HashSet<String>,
    /// The document's own top-level `description:` (issue #908),
    /// plain text the run's own pane shows. Not part of the compiled
    /// program, so read off the document file itself; `None` when
    /// the document has none.
    document_description: Option<String>,
    /// Every `use` child left out of the plan because it
    /// doesn't compile, in document order.
    uncompiled_uses: Vec<UncompiledUse>,
    /// Those with their steps in the plan.
    used_documents: Vec<UsedDocument>,
    /// Those left out of the plan because the run used another text of theirs.
    changed_uses: Vec<UsedDocument>,
    missing_uses: Vec<MissingUse>,
    /// Those that are in the plan, and were written since.
    changed_since: Vec<String>,
    /// The hash of the text that this is the plan of; without that text, of the
    /// run.
    document_hash: Option<String>,
    not_the_text: Option<NotTheText>,
    config_runtime: Option<electricity_value::Value>,
}

impl PlanTree {
    pub fn empty() -> Self {
        PlanTree {
            id: crate::model::next_id(),
            root: TrieNode::default(),
            has_plan: false,
            all_paths: Vec::new(),
            positions: HashMap::new(),
            leaf_paths: Vec::new(),
            countable_paths: Vec::new(),
            earlier_siblings: HashMap::new(),
            later_siblings: HashMap::new(),
            branch_alternates: HashMap::new(),
            unnamed_if_decisions: Vec::new(),
            unnamed_loop_body_paths: HashSet::new(),
            document_description: None,
            uncompiled_uses: Vec::new(),
            used_documents: Vec::new(),
            changed_uses: Vec::new(),
            missing_uses: Vec::new(),
            changed_since: Vec::new(),
            document_hash: None,
            not_the_text: None,
            config_runtime: None,
        }
    }

    /// No two trees share one, so what was worked out from a tree can be
    /// kept until another replaces it, without comparing their paths.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn has_plan(&self) -> bool {
        self.has_plan
    }

    /// Every plan path, in a display-stable form (a `Pass` segment
    /// renders as `iter_*`, DESIGN.md §5's path-display ask) — used to
    /// seed rows for plan paths osi hasn't observed yet. A path under a
    /// named loop appears once per compiled body, not once per pass:
    /// per-pass rows come from what's observed.
    pub fn all_paths(&self) -> &[String] {
        &self.all_paths
    }

    /// Where a step comes in the plan's own order; every pass of a loop
    /// has the same place. `None` for a path that isn't in the plan.
    pub fn position(&self, path: &str) -> Option<usize> {
        self.positions.get(&normalize_pass_segments(path)).copied()
    }

    /// Every leaf's own display path (`iter_*` placeholder included) —
    /// the subset of `all_paths` a planned-effects count (DESIGN.md
    /// §6.3's header) needs.
    pub fn leaf_paths(&self) -> &[String] {
        &self.leaf_paths
    }

    /// [`PlanTree::countable_paths`] field doc comment -- every leaf
    /// plus every named container, the set the header's own effects
    /// count needs instead of [`leaf_paths`](Self::leaf_paths) alone.
    pub fn countable_paths(&self) -> &[String] {
        &self.countable_paths
    }

    /// A named loop's own `each.in` pass count, resolved against
    /// `root` (the run's own input/state, since `in_path` is always
    /// relative to it, e.g. `"input.topics"`) -- issue #678's
    /// Starting state needs this before any event at all, when a
    /// state node's own `progress.total` doesn't exist yet. `None`
    /// for a `while` loop, a `path` with no such loop entry, or an
    /// `in_path` that doesn't resolve to a JSON array in `root`.
    pub fn resolve_each_len(&self, path: &str, root: &Value) -> Option<u64> {
        let in_path = self
            .match_path(path)?
            .entries
            .iter()
            .find_map(|e| match &e.kind {
                PlanEntryKind::Loop {
                    each_in_path: Some(p),
                    ..
                } => Some(p.as_str()),
                _ => None,
            })?;
        let pointer = format!("/{}", in_path.replace('.', "/"));
        root.pointer(&pointer)?.as_array().map(|a| a.len() as u64)
    }

    /// A named loop's own flow and `max_concurrency`, or `None` when
    /// `path` doesn't match a loop entry at all -- issue #857's
    /// "wide" is the loop's real concurrency, never its pass count: 1
    /// for a chain loop (there is never a `while` loop in tree flow,
    /// runtime-semantics §5.5), the concurrency cap or the pass count
    /// for a tree loop.
    pub fn loop_flow_and_concurrency(&self, path: &str) -> Option<(Flow, Option<u32>)> {
        self.match_path(path)?
            .entries
            .iter()
            .find_map(|e| match &e.kind {
                PlanEntryKind::Loop {
                    flow,
                    max_concurrency,
                    ..
                } => Some((*flow, *max_concurrency)),
                _ => None,
            })
    }

    /// Whether `path` is a named `each` loop -- `false` for a `while`
    /// loop (issue #857: only an `each` loop knows its passes
    /// up front) and for anything that isn't a loop entry at all.
    pub fn loop_is_each(&self, path: &str) -> bool {
        self.match_path(path).is_some_and(|m| {
            m.entries.iter().any(|e| {
                matches!(
                    &e.kind,
                    PlanEntryKind::Loop {
                        each_in_path: Some(_),
                        ..
                    }
                )
            })
        })
    }

    /// `path`'s earlier siblings in declaration order within its own
    /// enclosing chain (`Region::Block`) — empty for a path that isn't
    /// a direct child of one (the document root's own entry, a tree
    /// branch, or anything with no plan at all).
    pub fn earlier_siblings(&self, path: &str) -> &[String] {
        self.earlier_siblings
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// [`earlier_siblings`](Self::earlier_siblings)'s own mirror:
    /// `path`'s later siblings in declaration order within its own
    /// enclosing chain (`Region::Block`) -- empty for a path that
    /// isn't a direct child of one, same as `earlier_siblings`.
    pub fn later_siblings(&self, path: &str) -> &[String] {
        self.later_siblings
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Every real path belonging to the *other* side of `path`'s own
    /// `if`/`else`, when it's inside one — empty for
    /// anything else, including an `if` with no `else` at all.
    pub fn branch_alternates(&self, path: &str) -> &[String] {
        self.branch_alternates
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Where the named `if` at `path` has its step `name`, or `None` when
    /// it has none.
    pub(crate) fn named_if_step(&self, path: &str, name: &str) -> Option<IfStep> {
        let has = |side: &[String]| {
            side.iter()
                .any(|step| step.rsplit_once('.').is_some_and(|(_, own)| own == name))
        };
        let mut found = IfStep::default();
        let mut ifs = 0;
        for entry in self.match_path(path)?.entries {
            if let PlanEntryKind::If {
                named: true,
                then_paths,
                else_paths,
                ..
            } = &entry.kind
            {
                ifs += 1;
                found.in_then |= has(then_paths);
                found.in_else |= has(else_paths);
            }
        }
        found.shared = ifs > 1;
        (found.in_then || found.in_else).then_some(found)
    }

    /// Every unnamed `if`'s own decision, in document order (issue
    /// #635's Flow screen).
    pub fn unnamed_if_decisions(&self) -> &[UnnamedIfDecision] {
        &self.unnamed_if_decisions
    }

    /// Whether `path` is a leaf an unnamed loop's own body directly
    /// contributes (issue #650's Time screen) — `false` for a sibling
    /// at the same parent path that merely happens to sit next to
    /// one, since this checks the leaf's own path, not its parent's.
    pub fn is_unnamed_loop_body_path(&self, path: &str) -> bool {
        self.unnamed_loop_body_paths
            .contains(&normalize_pass_segments(path))
    }

    pub fn from_program(program: &Program) -> Self {
        Self::from_program_with_config(program, None, None)
    }

    /// `from_program`, compiling any `use` child that is a file or a
    /// library's document with the same
    /// config the top-level document itself was compiled with, so a
    /// child that relies on the same config-defined
    /// `concurrency_groups` its parent does grafts the same way a real
    /// run of it would check out. Its inputs get stand-ins
    /// ([`compile_use_child`]). `working_dir` is the run's, where a
    /// child's `path:` is looked for last; `None` when osi only
    /// watches the run, and so doesn't know it. A `ref:` is looked up in
    /// the libraries that the config, or the document itself, names.
    pub fn from_program_with_config(
        program: &Program,
        config: Option<&Path>,
        working_dir: Option<&Path>,
    ) -> Self {
        let config_runtime = config.and_then(|config| {
            plan_check_options(Some(config), &Default::default()).config_runtime
        });
        let runtime = with_own_library(program, config_runtime);
        Self::from_program_with_loader(
            program,
            working_dir,
            runtime.as_ref(),
            RanBefore::default(),
            &|child: &UseChild| compile_use_child(child, config),
        )
    }

    /// `from_program`, with the `use` child-document loader
    /// swapped out — lets a test exercise the grafting walk itself
    /// (DESIGN.md §5) against a hand-built child `Program`,
    /// independent of whether `electricity-compiler` can compile it.
    /// The loader only ever gets called for a document that is there
    /// and that isn't used by itself: `try_graft_use` checks both
    /// first. `runtime` names the libraries.
    fn from_program_with_loader(
        program: &Program,
        working_dir: Option<&Path>,
        runtime: Option<&electricity_value::Value>,
        before: RanBefore<'_>,
        loader: &ChildLoader<'_>,
    ) -> Self {
        let mut trie = TrieNode::default();
        let mut all_paths = Vec::new();
        let mut leaf_paths = Vec::new();
        let mut countable_paths = Vec::new();
        let base_dir = program
            .document
            .as_ref()
            .map(|d| d.resolved_directory.clone());
        let mut cycle_guard = Vec::new();
        if let Some(doc) = &program.document {
            cycle_guard.push(document_path(Path::new(&doc.path_as_given)));
        }
        let mut earlier_siblings = HashMap::new();
        let mut later_siblings = HashMap::new();
        let mut branch_alternates = HashMap::new();
        let mut unnamed_if_decisions = Vec::new();
        let mut unnamed_loop_body_paths = HashSet::new();
        let mut uncompiled_uses = Vec::new();
        let mut used_documents = Vec::new();
        let mut changed_uses = Vec::new();
        let mut missing_uses = Vec::new();
        let mut use_steps = Vec::new();
        let libraries = Libraries {
            registry: Registry::from_runtime(runtime).ok(),
            runtime,
        };
        // A document of the library cache is somebody else's, as in a run: it
        // finds a file that came with it before one of the user's.
        let given = program.document.as_ref().map(|doc| &doc.path_as_given);
        let came_in = given
            .map(Path::new)
            .filter(|path| library::is_cached(path, runtime))
            .map(|path| library::library_root(path, runtime));
        let mut ctx = WalkCtx {
            working_dir,
            base_dir: base_dir.as_deref(),
            came_in: came_in.as_deref(),
            libraries: &libraries,
            cycle_guard: &mut cycle_guard,
            all_paths: &mut all_paths,
            leaf_paths: &mut leaf_paths,
            countable_paths: &mut countable_paths,
            earlier_siblings: &mut earlier_siblings,
            later_siblings: &mut later_siblings,
            branch_alternates: &mut branch_alternates,
            unnamed_if_decisions: &mut unnamed_if_decisions,
            unnamed_loop_body_paths: &mut unnamed_loop_body_paths,
            uncompiled_uses: &mut uncompiled_uses,
            used_documents: &mut used_documents,
            changed_uses: &mut changed_uses,
            missing_uses: &mut missing_uses,
            use_steps: &mut use_steps,
            before,
            loader,
        };
        walk_op(&program.root, None, None, &mut trie, &mut ctx);
        let mut positions = HashMap::new();
        for (at, path) in all_paths.iter().enumerate() {
            positions.entry(path.clone()).or_insert(at);
        }
        PlanTree {
            id: crate::model::next_id(),
            root: trie,
            has_plan: true,
            positions,
            all_paths,
            leaf_paths,
            countable_paths,
            earlier_siblings,
            later_siblings,
            branch_alternates,
            unnamed_if_decisions,
            unnamed_loop_body_paths,
            document_description: program
                .document
                .as_ref()
                .and_then(|doc| read_document_description(Path::new(&doc.path_as_given))),
            uncompiled_uses,
            used_documents,
            changed_uses,
            missing_uses,
            changed_since: Vec::new(),
            document_hash: None,
            not_the_text: None,
            config_runtime: None,
        }
    }

    /// What osi says of the texts that aren't this run's any more: `release.yml
    /// has changed since this run began`. `None` when all are.
    pub fn change_notice(&self) -> Option<String> {
        let left_out = self.changed_uses.iter().map(|used| used.name().to_string());
        let used: Vec<String> = left_out.chain(self.changed_since.clone()).collect();
        text_of_run::sentence(self.not_the_text.as_ref(), &used)
    }

    /// Whether steps are missing in the plan because the text with them isn't at
    /// hand.
    pub fn lacks_a_text(&self) -> bool {
        self.not_the_text.is_some() && !self.has_plan || !self.changed_uses.is_empty()
    }

    /// Whether this is the plan of the texts that the run of *state* has run so
    /// far. A state of an old engine doesn't say, and neither does one of a step
    /// that hasn't begun.
    pub fn is_of(&self, state: &Value) -> bool {
        let ran = text_of_run::hash_in(state).zip(self.document_hash.as_deref());
        ran.is_none_or(|(ran, own)| ran == own)
            && !self
                .used_documents
                .iter()
                .any(|used| used.is_another_than(&text_of_run::recorded_hashes(state, &used.steps)))
            && !self
                .missing_uses
                .iter()
                .any(|used| used.was_found_since(state))
    }

    /// Keeps what *state* says of the used documents, for when a later one
    /// doesn't any more.
    pub fn note_what_ran(&mut self, state: &Value) {
        let used = self.used_documents.iter_mut();
        for used in used.chain(&mut self.changed_uses) {
            used.note_what_ran(state);
        }
    }

    /// What is known of the document that *steps* lead to.
    fn what_ran(&self, steps: &[UseStep]) -> RecordedHashes {
        let used = self.used_documents.iter().chain(&self.changed_uses);
        let used = used.map(|used| (&used.steps, &used.ran));
        let missing = self
            .missing_uses
            .iter()
            .map(|used| (&used.steps, &used.ran));
        let known = used.chain(missing).find(|(its, _)| *its == steps);
        known.map(|(_, ran)| ran.clone()).unwrap_or_default()
    }

    /// Reads the documents of the run of *state* again. The plan stays as it is:
    /// it is of the texts that ran.
    pub fn look_again(&mut self, document: &DocumentOfRun, state: &Value) -> LookedAgain {
        let _files = file_cache::enter();
        self.note_what_ran(state);
        let before = self.change_notice();
        let runtime = self.config_runtime.as_ref();
        let found = text_of_run::text_of_run(document, Some(state), runtime);
        if self.not_the_text.is_some() && !self.has_plan && found.text.is_some() {
            return LookedAgain::TextIsBack;
        }
        for used in &mut self.changed_uses {
            if used.child.is_there() {
                used.digest = used.child.digest(runtime);
                if !used.ran_another() {
                    return LookedAgain::TextIsBack;
                }
            }
        }
        self.not_the_text = found.not_the_text;
        let changed = self.used_documents.iter().filter(|used| {
            !used.ran.is_empty()
                && used.child.is_there()
                && used.child.digest(runtime) != used.digest
        });
        let mut names: Vec<String> = Vec::new();
        for used in changed {
            if !names.iter().any(|name| name == used.name()) {
                names.push(used.name().to_string());
            }
        }
        self.changed_since = names;
        match self.change_notice() == before {
            true => LookedAgain::Same,
            false => LookedAgain::NoticeChanged,
        }
    }

    /// What the `use` steps run whose steps are in the plan.
    pub fn used_texts(&self) -> Vec<UsedText> {
        let used = self.used_documents.iter().filter_map(|used| {
            Some(UsedText {
                path: used.steps.last()?.path.clone(),
                document: used.name().to_string(),
                file: used.child.file.clone(),
                text: String::from_utf8_lossy(&used.child.bytes()?).into_owned(),
            })
        });
        used.collect()
    }

    /// The hash of the document's own text, as a run has it in its state.
    pub fn document_hash(&self) -> Option<&str> {
        self.document_hash.as_deref()
    }

    /// The hash of each document that a step uses, as a run has it in its state,
    /// the document's file, and the `use` steps that lead to it. Those that come with
    /// electricity aren't there.
    pub fn used_hashes(&self) -> Vec<(&Path, &str, &[UseStep])> {
        let used = self.used_documents.iter();
        let used = used.filter(|used| BundledPath::of(&used.child.file).is_none());
        let used = used
            .filter_map(|used| Some((&*used.child.file, used.digest.as_deref()?, &*used.steps)));
        used.collect()
    }

    /// The documents, as their steps write them, that the run used and whose steps
    /// aren't in the plan: the text that is there is another one, or there is none.
    pub fn left_out(&self) -> impl Iterator<Item = &str> {
        let missing = self.missing_uses.iter();
        let missing = missing.filter(|used| !used.ran.is_empty());
        let missing = missing.map(|used| &used.steps);
        let left_out = self.changed_uses.iter().map(|used| &used.steps);
        left_out.chain(missing).map(|steps| document_of(steps))
    }

    /// Every `use` step whose child document doesn't compile
    /// (issue #943), in document order.
    pub fn uncompiled_uses(&self) -> &[UncompiledUse] {
        &self.uncompiled_uses
    }

    /// The document's own top-level `description:` (issue #908).
    pub fn document_description(&self) -> Option<&str> {
        self.document_description.as_deref()
    }

    /// Matches a concrete dotted path (as seen in state or an event)
    /// against the plan, resolving any `Pass` placeholders it crosses.
    /// Returns every candidate plan op at that path (DESIGN.md §5: a
    /// `then`/`else` reusing a name, or an unnamed `if`, can share one
    /// concrete path).
    pub fn match_path(&self, path: &str) -> Option<Match<'_>> {
        let mut node = &self.root;
        let mut passes = Vec::new();
        for part in path.split('.') {
            if let Some(child) = node.exact.get(part) {
                node = child;
                continue;
            }
            if let Some((loop_id, child)) = &node.pass {
                if let Some(idx) = part
                    .strip_prefix("iter_")
                    .and_then(|s| s.parse::<u32>().ok())
                {
                    passes.push(ResolvedPass {
                        loop_id: *loop_id,
                        pass_index: idx,
                    });
                    node = child;
                    continue;
                }
            }
            return None;
        }
        Some(Match {
            entries: &node.entries,
            passes,
        })
    }

    /// Issue #631's now pane: the model (preferred) or adapter named
    /// by `path`'s own compiled prompt op, when the plan has one —
    /// used only while state has no node of its own to read `meta.
    /// model`/`meta.adapter` from yet (a tree-loop pass's prompt,
    /// confirmed running by `--events` alone). `None` for any other
    /// kind, or a path the plan has nothing to say about.
    pub fn prompt_model_or_provider(&self, path: &str) -> Option<String> {
        let entry = self.match_path(path)?.entries.first()?;
        if !matches!(entry.kind, PlanEntryKind::Leaf(LeafEffectKind::Prompt)) {
            return None;
        }
        entry.model.clone().or_else(|| entry.provider.clone())
    }

    /// A queued prompt's own template source, verbatim and
    /// unrendered (issue #678's Tape preview line for a row ahead,
    /// which has no `meta.prompt_sent` of its own yet). `None` for
    /// any other kind, or a path the plan has nothing to say about.
    pub fn prompt_template(&self, path: &str) -> Option<String> {
        let entry = self.match_path(path)?.entries.first()?;
        if !matches!(entry.kind, PlanEntryKind::Leaf(LeafEffectKind::Prompt)) {
            return None;
        }
        entry.prompt_template.clone()
    }

    /// The effect's own `description:` (issue #716), for any leaf
    /// kind that carries one -- `None` for a container, a report, or
    /// a path the plan has nothing to say about.
    pub fn description(&self, path: &str) -> Option<String> {
        let entry = self.match_path(path)?.entries.first()?;
        entry.description.clone()
    }

    /// Whether `path` is a report's own (#605/#610): resolved the
    /// same way `match_path` resolves a `Pass` placeholder against a
    /// concrete `iter_N` segment, so a report inside a named loop's
    /// body or a grafted `use: path:` child resolves correctly too.
    /// `false` for a path the plan has nothing to say about at all --
    /// the caller's own no-plan fallback (`RunModel::
    /// is_report_event_path`) is what answers then. Also `false` when
    /// some other op shares this exact path (DESIGN.md §5: a
    /// `then`/`else` reusing a name) and pushed a real `PlanEntry` of
    /// its own there -- that op's row must still show.
    pub fn is_report_path(&self, path: &str) -> bool {
        let mut node = &self.root;
        for part in path.split('.') {
            if let Some(child) = node.exact.get(part) {
                node = child;
                continue;
            }
            if let Some((_, child)) = &node.pass {
                if part
                    .strip_prefix("iter_")
                    .is_some_and(|s| s.parse::<u32>().is_ok())
                {
                    node = child;
                    continue;
                }
            }
            return false;
        }
        node.report && node.entries.is_empty()
    }
}

/// The libraries that a run looks a `ref:` up in.
struct Libraries<'a> {
    /// `None` when there is a mistake in how they are configured, which the
    /// engine says.
    registry: Option<Registry<'a>>,
    runtime: Option<&'a electricity_value::Value>,
}

/// Compiles the document of a `use` step.
type ChildLoader<'a> = dyn Fn(&UseChild) -> Result<Program, RunCheckError> + 'a;

/// What is known of the run that the plan is for.
#[derive(Clone, Copy, Default)]
struct RanBefore<'a> {
    /// A state of it.
    state: Option<&'a Value>,
    /// Its plan until now.
    replaced: Option<&'a PlanTree>,
    kept: &'a [KeptText],
}

struct WalkCtx<'a> {
    /// The run's working directory, when osi knows it.
    working_dir: Option<&'a Path>,
    base_dir: Option<&'a Path>,
    /// The folder that the document came in, when it is a library's.
    came_in: Option<&'a Path>,
    libraries: &'a Libraries<'a>,
    cycle_guard: &'a mut Vec<PathBuf>,
    all_paths: &'a mut Vec<String>,
    leaf_paths: &'a mut Vec<String>,
    countable_paths: &'a mut Vec<String>,
    earlier_siblings: &'a mut HashMap<String, Vec<String>>,
    later_siblings: &'a mut HashMap<String, Vec<String>>,
    branch_alternates: &'a mut HashMap<String, Vec<String>>,
    unnamed_if_decisions: &'a mut Vec<UnnamedIfDecision>,
    unnamed_loop_body_paths: &'a mut HashSet<String>,
    uncompiled_uses: &'a mut Vec<UncompiledUse>,
    used_documents: &'a mut Vec<UsedDocument>,
    changed_uses: &'a mut Vec<UsedDocument>,
    missing_uses: &'a mut Vec<MissingUse>,
    /// The `use` steps that the walk is in, from the outside.
    use_steps: &'a mut Vec<UseStep>,
    before: RanBefore<'a>,
    loader: &'a ChildLoader<'a>,
}

/// `path`, with every `iter_<n>` segment replaced by the `iter_*`
/// placeholder `display_path` already uses for a named loop's pass --
/// `unnamed_loop_body_paths` is keyed by display path, but a real row
/// reached inside a named loop's pass carries the loop's concrete
/// `iter_N`, not `iter_*`, so a lookup against that set must normalise
/// first.
pub(crate) fn normalize_pass_segments(path: &str) -> String {
    path.split('.')
        .map(|seg| {
            let digits = seg.strip_prefix("iter_").unwrap_or("");
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                "iter_*"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn display_path(path: &EffectPath) -> String {
    path.0
        .iter()
        .map(|seg| match seg {
            PathSegment::Name(n) => n.clone(),
            PathSegment::Pass(_) => "iter_*".to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn effective_path(op_path: &EffectPath, graft: Option<&Graft>) -> EffectPath {
    match graft {
        None => op_path.clone(),
        Some(graft) => {
            let mut segs = graft.at.0.clone();
            segs.extend(op_path.0.iter().skip(graft.compiled).cloned());
            EffectPath(segs)
        }
    }
}

/// Steps that run below another path than the one they were compiled
/// below: a `use` child's, and a reflector's own.
struct Graft {
    /// The path they run below.
    at: EffectPath,
    /// How many segments the path they were compiled below has.
    compiled: usize,
}

fn node_at<'t>(trie: &'t mut TrieNode, path: &EffectPath) -> &'t mut TrieNode {
    let mut node = trie;
    for seg in &path.0 {
        node = match seg {
            PathSegment::Name(n) => node.exact.entry(n.clone()).or_default(),
            PathSegment::Pass(loop_id) => {
                &mut node
                    .pass
                    .get_or_insert_with(|| (loop_id.0, Box::default()))
                    .1
            }
        };
    }
    node
}

fn insert(trie: &mut TrieNode, path: &EffectPath, entry: PlanEntry) {
    node_at(trie, path).entries.push(entry);
}

/// Marks the trie node at `path` as a report's own (#605/#610) --
/// the same descent `insert` uses, minus pushing any `PlanEntry`:
/// nothing about status inference needs to know a path is a report's
/// own, only `PlanTree::is_report_path` does.
fn mark_report(trie: &mut TrieNode, path: &EffectPath) {
    node_at(trie, path).report = true;
}

fn region_kind(region: &Region, graft: Option<&Graft>) -> PlanEntryKind {
    match region {
        Region::Block { .. } => PlanEntryKind::Dynamic { flow: Flow::Chain },
        Region::Parallel { .. } => PlanEntryKind::Dynamic { flow: Flow::Tree },
        Region::If {
            cond, then_, else_, ..
        } => PlanEntryKind::If {
            named: true,
            condition: Some(condition_info(cond)),
            then_paths: collect_branch_paths(then_, graft),
            else_paths: else_
                .as_deref()
                .map(|e| collect_branch_paths(e, graft))
                .unwrap_or_default(),
        },
        Region::Loop {
            flow,
            max_concurrency,
            spec,
            ..
        } => {
            let (each_in_path, each_as) = match spec {
                electricity_bytecode::LoopSpec::Each {
                    in_path, as_name, ..
                } => (Some(in_path.clone()), Some(as_name.clone())),
                electricity_bytecode::LoopSpec::While(_) => (None, None),
            };
            PlanEntryKind::Loop {
                max_concurrency: *max_concurrency,
                flow: match flow {
                    electricity_bytecode::LoopFlow::Chain => Flow::Chain,
                    electricity_bytecode::LoopFlow::Tree => Flow::Tree,
                },
                named: true,
                each_in_path,
                each_as,
            }
        }
        Region::TryFinally { .. } => PlanEntryKind::TryFinally,
    }
}

/// [`PlanEntryKind::If`]'s own `condition` field, from the compiled
/// `Condition` itself (issue #635) — a model-mode condition's text is
/// its whole template, and a decision's its question, on one line, each
/// run of whitespace (newlines included) one space (issue #945) —
/// cutting it short is a display-width concern, left to the caller.
fn condition_info(cond: &electricity_bytecode::Condition) -> ConditionInfo {
    match cond {
        electricity_bytecode::Condition::Cel { expr, .. } => ConditionInfo {
            mode: ConditionMode::Cel,
            text: expr.clone(),
        },
        electricity_bytecode::Condition::Model { template } => ConditionInfo {
            mode: ConditionMode::Model,
            text: on_one_line(template),
        },
        electricity_bytecode::Condition::Decision(decision) => ConditionInfo {
            mode: ConditionMode::Decision,
            text: on_one_line(&decision.question),
        },
    }
}

fn on_one_line(template: &electricity_bytecode::TemplateText) -> String {
    let words: Vec<&str> = template.source.split_whitespace().collect();
    words.join(" ")
}

/// Every real, first-level display path an `if` branch (or a loop
/// body) directly contributes (issue #635) — the same flattening
/// `walk_block`'s own `then_new`/`else_new` already compute for a
/// *transparent* `if` with an `else`, generalised to any branch
/// reached from any context (a named `if`'s own
/// branches, or one reached directly from a tree `Parallel`, neither
/// of which `walk_block` ever walks): a transparent nested `if`/loop
/// contributes no path of its own, only its own branches' real
/// children, recursively; a report contributes nothing (`is_report`,
/// same reason `walk_block` skips it); anything else contributes
/// exactly its own `effective_path`, never recursing into a named
/// container's own children — the same "first level only" rule
/// `earlier`'s own entries already follow.
fn collect_branch_paths(region: &Region, graft: Option<&Graft>) -> Vec<String> {
    match region {
        Region::Block { ops, .. } => collect_block_paths(ops, graft),
        Region::Parallel { branches, .. } => branches
            .iter()
            .filter(|op| !is_report(op))
            .map(|op| display_path(&effective_path(&op.path, graft)))
            .collect(),
        Region::Loop { body, .. } => collect_branch_paths(body, graft),
        Region::TryFinally { body, .. } => collect_branch_paths(body, graft),
        // An `if` branch or loop body is always compiled as a `Block`
        // or `Parallel` (runtime-semantics §5.1) — never a bare `If`
        // itself; this arm only guards against that assumption ever
        // changing silently.
        Region::If { .. } => Vec::new(),
    }
}

/// `collect_branch_paths`'s own `Region::Block` case, factored out so
/// `walk_block` can reuse it directly on a bare slice of ops (its own
/// chain's *later* members, issue #635's `UnnamedIfDecision::later_
/// siblings`) without having to wrap them back into a `Region` first.
fn collect_block_paths(ops: &[Op], graft: Option<&Graft>) -> Vec<String> {
    let mut out = Vec::new();
    for op in ops {
        if is_report(op) {
            continue;
        }
        if is_transparent(op) {
            match &op.kind {
                NodeKind::Control(Region::If { then_, else_, .. }) => {
                    out.extend(collect_branch_paths(then_, graft));
                    if let Some(else_) = else_ {
                        out.extend(collect_branch_paths(else_, graft));
                    }
                }
                NodeKind::Control(Region::Loop { body, .. }) => {
                    out.extend(collect_branch_paths(body, graft));
                }
                _ => unreachable!("is_transparent only matches an unnamed If/Loop control"),
            }
        } else {
            out.push(display_path(&effective_path(&op.path, graft)));
        }
    }
    out
}

/// An unnamed `if`/loop contributes no path segment of its own
/// (DESIGN.md §1.3: its branch writes straight into the parent), so
/// its own `effective_path` is exactly its enclosing scope's — it is
/// not a real new chain sibling, and its branch isn't a fresh scope
/// either (#433, see `walk_block`).
fn is_transparent(op: &Op) -> bool {
    op.name.is_none()
        && matches!(
            &op.kind,
            NodeKind::Control(Region::If { .. }) | NodeKind::Control(Region::Loop { .. })
        )
}

/// A report leaf, named or not (#605) -- see `record_op_entry`'s own
/// doc comment for why it never becomes a real chain sibling either.
fn is_report(op: &Op) -> bool {
    matches!(&op.kind, NodeKind::Leaf(leaf) if matches!(leaf.as_ref(), LeafKind::Report(_)))
}

/// The shared first half of `walk_op`: computes `op`'s own effective
/// path, its `PlanEntry` (the leaf/use/if/loop/dynamic/try-finally
/// kind, with `named` cleared for an unnamed if/loop), and inserts
/// both into the trie and `all_paths`. Split out from `walk_op` so
/// `walk_block` can record a *transparent* op's own entry without
/// also recursing into its region the normal way (#433: that
/// recursion needs the enclosing chain's own `earlier` list threaded
/// through instead, done separately by `walk_block`/
/// `walk_transparent_branch`).
fn record_op_entry(
    op: &Op,
    graft: Option<&Graft>,
    parent_flow: Option<Flow>,
    trie: &mut TrieNode,
    ctx: &mut WalkCtx,
) -> EffectPath {
    let path = effective_path(&op.path, graft);
    if is_report(op) {
        // A report fires only `Store::fire_report`, never
        // effect_start/effect_complete (#605), so it must not become a
        // plan row or count toward effects_planned/effects_done. A
        // *named* report still writes a state node (#605), which
        // `RunModel::observe`/`render::all_observed_paths` must also
        // keep out of the tree (#610) -- `mark_report` records this
        // path for `PlanTree::is_report_path` to answer that, covering
        // a grafted `use: path:` child and a named loop's `iter_*`
        // placeholder the same way `insert` already does, since it
        // walks the trie exactly the way `insert` does.
        //
        // Only when it's *named*: an unnamed report's own path is
        // always some real enclosing scope's (the document root, a
        // named loop's own pass container, a named `if`'s own
        // branch), and that scope's own node is a real row this must
        // not hide. A named report's path is usually exclusively its
        // own too, but not always -- a `then`/`else` reusing a name
        // (DESIGN.md §5) can give a report and some other op the same
        // path, so `is_report_path` only answers yes when nothing else
        // pushed a real `PlanEntry` there either.
        if op.name.is_some() {
            mark_report(trie, &path);
        }
        return path;
    }
    let mut provider = None;
    let mut model = None;
    let mut prompt_template = None;
    let mut tool_command = None;
    let mut http_call = None;
    let mut description = None;
    let mut use_inputs = None;
    let kind = match &op.kind {
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Use(use_op) => {
                description = use_op.description.clone();
                use_inputs = Some(given_inputs(use_op.inputs.as_ref()));
                PlanEntryKind::Leaf(LeafEffectKind::Use)
            }
            LeafKind::Tool(tool) => {
                provider = Some(tool.provider.clone());
                tool_command = static_tool_command(&tool.provider, &tool.params);
                if tool.provider == "http" {
                    http_call = static_http_call(&tool.params);
                }
                description = tool.description.clone();
                PlanEntryKind::Leaf(LeafEffectKind::Tool)
            }
            LeafKind::Prompt(prompt) => {
                provider = prompt.provider.clone();
                model = prompt.model.clone();
                prompt_template = if let electricity_bytecode::PromptContent::Template(template) =
                    &prompt.content
                {
                    Some(template.source.clone())
                } else {
                    None
                };
                description = prompt.description.clone();
                PlanEntryKind::Leaf(LeafEffectKind::Prompt)
            }
            LeafKind::Yield(yield_op) => {
                description = yield_op.description.clone();
                PlanEntryKind::Leaf(LeafEffectKind::Yield)
            }
            LeafKind::Reflector(_) => PlanEntryKind::Leaf(LeafEffectKind::Reflector),
            LeafKind::Report(_) => unreachable!("reports return above, via is_report"),
        },
        NodeKind::Control(region) => {
            let mut k = region_kind(region, graft);
            if op.name.is_none() {
                if let PlanEntryKind::If { named, .. } | PlanEntryKind::Loop { named, .. } = &mut k
                {
                    *named = false;
                }
                // An unnamed loop's own body paths are recorded here,
                // regardless of which context reached it (a transparent
                // chain member via `walk_block`, or a direct `Parallel`
                // branch via `walk_op`) -- `record_op_entry` is the one
                // place every loop, named or not, funnels its
                // `PlanEntryKind` through.
                if matches!(k, PlanEntryKind::Loop { .. }) {
                    ctx.unnamed_loop_body_paths
                        .extend(collect_branch_paths(region, graft));
                }
            }
            k
        }
    };

    let display = display_path(&path);
    if matches!(kind, PlanEntryKind::Leaf(_)) {
        ctx.leaf_paths.push(display.clone());
    }
    // Every leaf, and every *named* container -- a transparent
    // (unnamed) `if`/loop fires no node and no hook of its own
    // (DESIGN.md §1.3/§1.4), so it's the one non-leaf kind excluded
    // here; `PlanTree::countable_paths`'s own doc comment has the
    // reasoning.
    if !matches!(
        kind,
        PlanEntryKind::If { named: false, .. } | PlanEntryKind::Loop { named: false, .. }
    ) {
        ctx.countable_paths.push(display.clone());
    }
    // Issue #635: an unnamed `if`'s own decision is recorded here, in
    // document order, regardless of which context reached it (a
    // transparent chain member via `walk_block`, or a direct
    // `Parallel` branch via `walk_op`) -- `record_op_entry` is the
    // one place every `if`, named or not, funnels its `PlanEntryKind`
    // through.
    if let PlanEntryKind::If {
        named: false,
        condition,
        then_paths,
        else_paths,
    } = &kind
    {
        ctx.unnamed_if_decisions.push(UnnamedIfDecision {
            host_path: display.clone(),
            condition: condition.clone(),
            then_paths: then_paths.clone(),
            else_paths: else_paths.clone(),
            // Filled in by `walk_block` itself, right after this
            // call, when (and only when) a chain actually reached
            // this `if` -- `record_op_entry` has no `earlier`/`ops`
            // list of its own to compute it from here.
            later_siblings: Vec::new(),
        });
    }
    ctx.all_paths.push(display);
    insert(
        trie,
        &path,
        PlanEntry {
            name: op.name.clone(),
            on_error: op.on_error,
            enabled: op.enabled,
            kind,
            parent_flow,
            provider,
            model,
            prompt_template,
            tool_command,
            http_call,
            description,
            pass_label: match &op.kind {
                NodeKind::Control(Region::Loop { .. }) => {
                    op.label.as_ref().map(|t| t.source.clone())
                }
                _ => None,
            },
            use_inputs,
        },
    );
    path
}

/// [`PlanEntry::use_inputs`] from the compiled `inputs:`.
fn given_inputs(inputs: Option<&electricity_bytecode::ParamNode>) -> Vec<(String, UseInput)> {
    use electricity_bytecode::ParamNode;
    fn literal(node: &ParamNode) -> Option<serde_json::Value> {
        match node {
            ParamNode::Literal(value) => serde_json::to_value(value).ok(),
            ParamNode::Template(t) if !t.source.contains("{{") => Some(t.source.clone().into()),
            ParamNode::List(items) => items.iter().map(literal).collect(),
            ParamNode::Map(map) => map
                .iter()
                .map(|(key, node)| Some((key.as_str()?.to_string(), literal(node)?)))
                .collect::<Option<serde_json::Map<_, _>>>()
                .map(Into::into),
            _ => None,
        }
    }
    let Some(ParamNode::Map(map)) = inputs else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(name, node)| {
            let given = match node {
                ParamNode::From {
                    path,
                    as_json: false,
                    ..
                } => UseInput::From(path.clone()),
                node => literal(node).map_or(UseInput::Rendered, UseInput::Value),
            };
            Some((name.as_str()?.to_string(), given))
        })
        .collect()
}

/// The inputs a child document declares a `default:` for.
fn default_inputs(child: &Program) -> Vec<(String, UseInput)> {
    use electricity_value::Value;
    let field = |value: &Value, name: &str| value.as_dict()?.get(&Value::from(name)).cloned();
    let declared = child.interface.as_ref().and_then(|i| field(i, "inputs"));
    declared
        .as_ref()
        .and_then(Value::as_dict)
        .into_iter()
        .flatten()
        .filter_map(|(name, spec)| {
            let value = serde_json::to_value(field(spec, "default")?).ok()?;
            Some((name.as_str()?.to_string(), UseInput::Value(value)))
        })
        .collect()
}

/// [`PlanEntry::tool_command`]: `command` and `args` read straight
/// off the compiled `params`. With an argument that needs a run's own
/// state (a `{{...}}` template, a `{from: ...}` reference) it is the
/// command alone, which says enough of a step that waits; `None` when
/// the command itself needs it.
fn static_tool_command(provider: &str, params: &electricity_bytecode::ParamNode) -> Option<String> {
    use electricity_bytecode::ParamNode;
    use electricity_value::Value;
    let ParamNode::Map(map) = params else {
        return None;
    };
    // Every string leaf compiles to a `ParamNode::Template`, even one
    // with no `{{...}}` of its own (`compile::params::build_param_
    // node`'s own "every other string leaf ... becomes `ParamNode::
    // Template`") -- its own source is already the real value in
    // that case, never rendered mustache syntax.
    let literal_str = |node: &ParamNode| match node {
        ParamNode::Literal(Value::Str(s)) => Some(s.clone()),
        ParamNode::Literal(number @ (Value::Int(_) | Value::Float(_))) => Some(number.py_str()),
        ParamNode::Template(t) if !t.source.contains("{{") => Some(t.source.clone()),
        _ => None,
    };
    let command = match crate::command_line::command_tool_program(provider) {
        Some(program) => program.to_string(),
        None => map
            .iter()
            .find(|(k, _)| matches!(k, Value::Str(s) if s == "command"))
            .and_then(|(_, v)| literal_str(v))?,
    };
    let args = map
        .iter()
        .find(|(k, _)| matches!(k, Value::Str(s) if s == "args"))
        .and_then(|(_, v)| match v {
            ParamNode::List(items) => items.iter().map(literal_str).collect::<Option<Vec<_>>>(),
            _ => None,
        })
        .unwrap_or_default();
    Some(crate::command_line::join(command, args.into_iter()))
}

/// [`PlanEntry::http_call`]: `url` and `method` read straight off
/// the compiled `params`, when both are plain literals -- `None`
/// the moment `url` is missing or needs a run's own state, or
/// `method` is present but templated (an absent `method` is fine,
/// the same default [`format_http_call`] itself falls back to).
fn static_http_call(params: &electricity_bytecode::ParamNode) -> Option<String> {
    use electricity_bytecode::ParamNode;
    use electricity_value::Value;
    let ParamNode::Map(map) = params else {
        return None;
    };
    let literal_str = |node: &ParamNode| match node {
        ParamNode::Literal(Value::Str(s)) => Some(s.clone()),
        ParamNode::Template(t) if !t.source.contains("{{") => Some(t.source.clone()),
        _ => None,
    };
    let url = map
        .iter()
        .find(|(k, _)| matches!(k, Value::Str(s) if s == "url"))
        .and_then(|(_, v)| literal_str(v))?;
    let method = match map
        .iter()
        .find(|(k, _)| matches!(k, Value::Str(s) if s == "method"))
    {
        Some((_, v)) => Some(literal_str(v)?),
        None => None,
    };
    format_http_call(method.as_deref(), &url)
}

/// *rest* (the text right after `scheme://`) with any userinfo
/// dropped, following the engine's own rule for it
/// (`http_conventions.redact_url`, `require_colon=True`: a password
/// hidden behind a `/`, `?` or `#` must not survive just because it
/// cuts the naive authority boundary short). The authority is *rest*
/// up to its first `/`, `?` or `#`; when it holds an `@`, that is the
/// userinfo boundary -- unless an `@` appears later still (in the
/// path, query or fragment) with a `:` anywhere before it, in which
/// case the whole span up to that later `@` is the userinfo instead
/// (a password itself containing the very separator that cut the
/// authority short). No `:` at all before a later `@` leaves it
/// alone -- it's text, not a credential (`https://host/a@b`).
fn strip_http_userinfo(rest: &str) -> &str {
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if let Some(last_at) = rest.rfind('@') {
        if last_at >= authority_end && rest[..last_at].contains(':') {
            return &rest[last_at + 1..];
        }
    }
    match rest[..authority_end].rfind('@') {
        Some(at) => &rest[at + 1..],
        None => rest,
    }
}

/// The address an `http` tool's own call shows (issue #864):
/// *url*'s own host, the port when one is written, and the path --
/// never its scheme, the user name or password before an `@`
/// ([`strip_http_userinfo`]), its query string or its fragment.
/// `None` for anything that isn't `scheme://...` to begin with
/// (never reached with a real `http`/`https` URL, which the tool
/// itself already requires).
pub(crate) fn parse_http_address(url: &str) -> Option<String> {
    let colon = url.find(':')?;
    let after_scheme = url[colon + 1..].strip_prefix("//")?;
    let rest = strip_http_userinfo(after_scheme);
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host_port = &rest[..authority_end];
    let mut path = &rest[authority_end..];
    if let Some(end) = path.find(['?', '#']) {
        path = &path[..end];
    }
    if host_port.is_empty() {
        return None;
    }
    Some(format!("{host_port}{path}"))
}

/// [`PlanEntry::http_call`] and the Tape's own runtime reading of an
/// `http` tool's call (`screens::tool_http_call`) share this: *method*
/// upper-cased, `"GET"` when absent (the engine's own default), and
/// [`parse_http_address`]'s own reading of *url* -- `None` when *url*
/// doesn't parse as one at all.
pub(crate) fn format_http_call(method: Option<&str>, url: &str) -> Option<String> {
    let method = method
        .map(str::to_uppercase)
        .unwrap_or_else(|| "GET".to_string());
    let address = parse_http_address(url)?;
    Some(format!("{method} {address}"))
}

fn walk_op(
    op: &Op,
    graft: Option<&Graft>,
    parent_flow: Option<Flow>,
    trie: &mut TrieNode,
    ctx: &mut WalkCtx,
) {
    let path = record_op_entry(op, graft, parent_flow, trie, ctx);
    match &op.kind {
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Use(use_op) => {
                try_graft_use(&use_op.source, &path, trie, ctx);
            }
            LeafKind::Reflector(r) => {
                // Compiled at `<reflector>.<step>`, while both engines run
                // and report them at `<reflector>.inner.<step>` (issue #998).
                let inner = Graft {
                    at: path.push_name("inner"),
                    compiled: op.path.0.len(),
                };
                walk_region(&r.inner, Some(&inner), trie, ctx);
            }
            _ => {}
        },
        NodeKind::Control(region) => walk_region(region, graft, trie, ctx),
    }
}

/// Recurses into a region's nested ops. Each `Op`'s own `parent_flow`
/// (DESIGN.md §2.1 rule 1) comes directly from *this* region's own
/// variant — `Block` is always the chain construct and `Parallel`
/// always the tree one, regardless of what (if anything) wraps them;
/// an `If`/`Loop`/`TryFinally` region has no flow of its own, only the
/// `Block`/`Parallel` nested inside it does.
fn walk_region(region: &Region, graft: Option<&Graft>, trie: &mut TrieNode, ctx: &mut WalkCtx) {
    match region {
        Region::Block { ops, .. } => {
            let mut earlier: Vec<String> = Vec::new();
            walk_block(ops, graft, &mut earlier, trie, ctx);
        }
        Region::Parallel { branches, .. } => {
            for op in branches {
                walk_op(op, graft, Some(Flow::Tree), trie, ctx);
            }
        }
        Region::If { then_, else_, .. } => {
            walk_region(then_, graft, trie, ctx);
            if let Some(else_) = else_ {
                walk_region(else_, graft, trie, ctx);
            }
        }
        Region::Loop { body, .. } => {
            walk_region(body, graft, trie, ctx);
        }
        Region::TryFinally { body, finally } => {
            walk_region(body, graft, trie, ctx);
            // `finally`'s own first op waits on every one of `body`'s
            // top-level members, not just the ones in its own (fresh,
            // per-`Region::Block`) `earlier` list -- otherwise the
            // chain-flow heuristic (DESIGN.md §2.1 rule 1) sees an
            // empty earlier-siblings list for it and calls it
            // `LikelyRunning` from the first moment, before the try
            // body has even started.
            let mut earlier = collect_branch_paths(body, graft);
            match finally.as_ref() {
                Region::Block { ops, .. } => walk_block(ops, graft, &mut earlier, trie, ctx),
                other => walk_region(other, graft, trie, ctx),
            }
        }
    }
}

/// Walks one chain `Region::Block`'s own ops in declaration order,
/// threading `earlier` through (#433). A normal op gets an
/// earlier-siblings entry (recorded before recursing into it, so a
/// sibling can share a display path with one of its *own*
/// descendants — e.g. a nested chain reusing a name — without that
/// descendant polluting this list) and extends `earlier` with its own
/// display path for whatever follows it. A *transparent* (unnamed)
/// `if`/loop has no path of its own — its display path is simply this
/// block's own, not a new one — so it contributes no sibling entry
/// for itself; instead its branch's real children are walked with
/// *this same* `earlier` list via `walk_transparent_branch`, and
/// whatever real paths they expose are folded back into `earlier` so
/// a later member of this block still sees them. `earlier` must
/// never reset to empty at the top of a nested `Block` regardless of
/// how it was reached: doing that would start a transparent branch's
/// own children from nothing, and would register the transparent
/// op's own (parent-duplicate) path as if it were a real sibling --
/// both throw off the "every earlier sibling is complete" heuristic
/// (DESIGN.md §2.1 rule 1) for anything near an unnamed `if`/loop.
///
/// An `if`'s own two branches are each walked from
/// their own copy of `earlier` as it stood before the `if`, not
/// threaded one into the other, since only one side ever actually
/// runs; threading `then_`'s own result into `else_`'s walk made an
/// `else` child's earlier siblings include `then` children that never
/// run when `else` is the side taken, and an absent sibling that never
/// runs never resolves to anything but `LikelyRunning` — which
/// blocked both that `else` child and everything after the `if` from
/// ever reaching `LikelyRunning` themselves. Both sides' own new paths
/// still fold into `earlier` afterwards, same as a single-branch `if`,
/// so a later chain sibling still waits on whichever side actually
/// ran; `ctx.branch_alternates` records, for every path either side
/// contributed, every path the other side did, so
/// `RunModel::sibling_is_complete` can tell "the other branch ran
/// instead" from "hasn't run yet" for an absent one.
fn walk_block(
    ops: &[Op],
    graft: Option<&Graft>,
    earlier: &mut Vec<String>,
    trie: &mut TrieNode,
    ctx: &mut WalkCtx,
) {
    for (i, op) in ops.iter().enumerate() {
        if is_transparent(op) {
            record_op_entry(op, graft, Some(Flow::Chain), trie, ctx);
            // Issue #635: an `if`'s own `later_siblings` is set here,
            // against *this* `ops` slice, right after `record_op_
            // entry` pushed its decision and before recursing into
            // either branch -- a nested transparent `if` inside
            // `then_`/`else_` pushes its own decision afterwards, at
            // a higher index, so fixing this one's index now keeps it
            // correct regardless.
            if matches!(&op.kind, NodeKind::Control(Region::If { .. })) {
                if let Some(decision_idx) = ctx.unnamed_if_decisions.len().checked_sub(1) {
                    ctx.unnamed_if_decisions[decision_idx].later_siblings =
                        collect_block_paths(&ops[i + 1..], graft);
                }
            }
            match &op.kind {
                NodeKind::Control(Region::If { then_, else_, .. }) => {
                    let before = earlier.clone();
                    let mut then_earlier = before.clone();
                    walk_transparent_branch(then_, graft, &mut then_earlier, trie, ctx);
                    if let Some(else_) = else_ {
                        let mut else_earlier = before.clone();
                        walk_transparent_branch(else_, graft, &mut else_earlier, trie, ctx);
                        let then_new = then_earlier[before.len()..].to_vec();
                        let else_new = else_earlier[before.len()..].to_vec();
                        for path in &then_new {
                            ctx.branch_alternates
                                .entry(path.clone())
                                .or_default()
                                .extend(else_new.iter().cloned());
                        }
                        for path in &else_new {
                            ctx.branch_alternates
                                .entry(path.clone())
                                .or_default()
                                .extend(then_new.iter().cloned());
                        }
                        *earlier = then_earlier;
                        earlier.extend(else_new);
                    } else {
                        *earlier = then_earlier;
                    }
                }
                NodeKind::Control(Region::Loop { body, .. }) => {
                    // `record_op_entry`, called just above, already
                    // recorded this loop's own body paths.
                    walk_transparent_branch(body, graft, earlier, trie, ctx);
                }
                _ => unreachable!("is_transparent only matches an unnamed If/Loop control"),
            }
        } else if is_report(op) {
            // Not a real chain sibling (#605): an unnamed report's own
            // path is its container's, not a new one, so treating it
            // as one would duplicate an existing path's entry; a named
            // report is real but still contributes no plan row
            // (`record_op_entry`), so there is nothing here for a later
            // sibling to usefully wait on either.
            walk_op(op, graft, Some(Flow::Chain), trie, ctx);
        } else {
            let display = display_path(&effective_path(&op.path, graft));
            ctx.earlier_siblings
                .entry(display.clone())
                .or_insert_with(|| earlier.clone());
            ctx.later_siblings
                .entry(display.clone())
                .or_insert_with(|| collect_block_paths(&ops[i + 1..], graft));
            earlier.push(display);
            walk_op(op, graft, Some(Flow::Chain), trie, ctx);
        }
    }
}

/// A transparent op's own branch, reached from `walk_block` above: a
/// `Block` there is still the *same* chain scope (DESIGN.md §1.3), so
/// its members thread through `earlier` too, via `walk_block` itself
/// — recursing through a further transparent if/loop the same way.
/// Any other region shape (a tree `Parallel`, or a *named* nested
/// if/loop, which owns its own path and so isn't transparent) starts
/// its own, independent scope, exactly as `walk_region` gives it
/// anywhere else; `earlier` has nothing to gain from it; a named
/// loop's own pass bodies, in particular, are each a fresh scope,
/// bounded by that pass's own container node.
fn walk_transparent_branch(
    region: &Region,
    graft: Option<&Graft>,
    earlier: &mut Vec<String>,
    trie: &mut TrieNode,
    ctx: &mut WalkCtx,
) {
    match region {
        Region::Block { ops, .. } => walk_block(ops, graft, earlier, trie, ctx),
        other => walk_region(other, graft, trie, ctx),
    }
}

/// The document of a `use` step.
#[derive(Clone)]
struct UseChild {
    /// Its file, or its path in the library that is part of electricity.
    file: PathBuf,
    /// The folder it came in when it is a library's.
    came_in: Option<PathBuf>,
    /// Whether the library was asked for it, rather than another of its
    /// documents for a file beside it.
    is_entry: bool,
    /// The text that the run's folder has of it. It stands for the file.
    kept: Option<KeptText>,
}

impl UseChild {
    /// The document at *file*, which a step names by its path.
    fn at_path(file: PathBuf, ctx: &WalkCtx) -> Self {
        let runtime = ctx.libraries.runtime;
        let is_entry = ctx.came_in.is_none() && library::is_cached(&file, runtime);
        let came_in = match is_entry {
            true => Some(library::library_root(&file, runtime)),
            false => ctx.came_in.map(Path::to_path_buf),
        };
        UseChild {
            file,
            came_in,
            is_entry,
            kept: None,
        }
    }

    /// The document of a library, which has it at *file*.
    fn of_library(file: PathBuf, ctx: &WalkCtx) -> Self {
        UseChild {
            came_in: Some(library::library_root(&file, ctx.libraries.runtime)),
            file,
            is_entry: true,
            kept: None,
        }
    }

    /// The folder that it came in along with the library's document that names
    /// it by its path.
    fn brought_in(&self) -> Option<&Path> {
        self.came_in.as_deref().filter(|_| !self.is_entry)
    }

    fn bytes(&self) -> Option<Vec<u8>> {
        let file = self.kept.as_ref().map_or(&self.file, |kept| &kept.copy);
        file_cache::read_cached(file).ok()
    }

    fn is_there(&self) -> bool {
        self.bytes().is_some()
    }

    fn load(&self, runtime: Option<&electricity_value::Value>) -> Result<Loaded, RunCheckError> {
        let text = self.kept.as_ref().and_then(|kept| {
            Some(DocumentText {
                bytes: self.bytes()?,
                read_from: kept.copy.clone(),
            })
        });
        let mut loaded = match text {
            Some(text) => prepare_text(&self.file, text)?,
            None => prepare_document(&self.file, &CheckOptions::default())?,
        };
        let came_in = self.brought_in();
        loaded.confinement_root = child_confinement_root(&loaded.document_dir, runtime, came_in);
        loaded.origin = match &self.kept {
            // The files with its prompts can be gone as well.
            Some(_) => DocumentOrigin::Text,
            None => DocumentOrigin::File {
                document_dir: loaded.document_dir.clone(),
                confinement_root: loaded.confinement_root.clone(),
            },
        };
        Ok(loaded)
    }

    /// The hash that a run of it as it is now would write in its state. `None`
    /// for a text that can't be loaded.
    fn digest(&self, runtime: Option<&electricity_value::Value>) -> Option<String> {
        if let Some(kept) = &self.kept {
            return Some(kept.hash.clone());
        }
        self.load(runtime).ok()?.content_digest()
    }
}

/// The `runtime:` block that a run of *program* finds its libraries in: the
/// config's, and the `library:` of the document's own, which it may have when
/// it is the user's.
fn with_own_library(
    program: &Program,
    config_runtime: Option<electricity_value::Value>,
) -> Option<electricity_value::Value> {
    let library = electricity_value::Value::from("library");
    let is_a_librarys = program.document.as_ref().is_some_and(|document| {
        library::is_cached(Path::new(&document.path_as_given), config_runtime.as_ref())
    });
    let own = program
        .runtime_block
        .as_ref()
        .filter(|_| !is_a_librarys)
        .and_then(|runtime| runtime.as_dict()?.get(&library).cloned());
    let Some(own) = own else {
        return config_runtime;
    };
    let own = electricity_value::Value::Dict([(library, own)].into());
    electricity_config::merge_runtime(config_runtime.as_ref(), Some(&own))
}

/// The first of the *kept* texts that ran in every pass, by the hashes in *ran*, or, as
/// long as those say nothing, the first, with which the run began.
fn kept_text<'k>(
    mut kept: impl Iterator<Item = &'k KeptText>,
    ran: &RecordedHashes,
) -> Option<KeptText> {
    let kept = kept.find(|kept| ran.values().all(|ran| *ran == kept.hash))?;
    kept.copy.is_file().then(|| kept.clone())
}

/// The document of the `use` step that *steps* lead to, with the text that the run's
/// folder has of it. That is known by the steps, for its file can be gone; or else by
/// the file, when a document around it is another one than at the start.
fn find_use_child_of_run(
    source: &UseSource,
    steps: &[UseStep],
    ran: &RecordedHashes,
    ctx: &WalkCtx,
) -> Option<UseChild> {
    let kept = ctx.before.kept.iter();
    let of_steps = kept
        .clone()
        .filter(|kept| kept.used_by.iter().any(|its| its == steps));
    if let Some(kept) = kept_text(of_steps, ran) {
        let file = kept.file.clone();
        let child = match source {
            UseSource::Path(_) => UseChild::at_path(file, ctx),
            _ => UseChild::of_library(file, ctx),
        };
        return Some(UseChild {
            kept: Some(kept),
            ..child
        });
    }
    let child = find_use_child(source, ctx)?;
    Some(UseChild {
        kept: kept_text(kept.filter(|kept| kept.file == child.file), ran),
        ..child
    })
}

/// The document that a `use` step names, found in the engine's own
/// order (cof's `core/use.py::UseRuntime._find_orchestration`,
/// electricity's `exec/use_.rs::find_orchestration`): a `path:` on the disk, a
/// `ref:` in the libraries, an `orchestration:` in one and then the other.
/// `None` for an `inline:` child, and for one that isn't found.
fn find_use_child(source: &UseSource, ctx: &WalkCtx) -> Option<UseChild> {
    let (folder, came_in, working_dir) = (ctx.base_dir, ctx.came_in, ctx.working_dir);
    let (file, reference) = match source {
        UseSource::Path(path) => (find_file_of_run(path, folder, came_in, working_dir), None),
        UseSource::Ref(reference) => (None, Some(reference)),
        UseSource::Orchestration(either) => (
            find_orchestration_file_of_run(either, folder, came_in, working_dir),
            Some(either),
        ),
        UseSource::Inline(_) | UseSource::InlineDocument(_) => return None,
    };
    if let Some(file) = file {
        return Some(UseChild::at_path(file, ctx));
    }
    let entry = ctx
        .libraries
        .registry
        .as_ref()?
        .resolve(reference?)
        .ok()??;
    Some(UseChild::of_library(entry.path, ctx))
}

/// Compiles the document that a `use` step names and grafts its root's
/// children under `use_path` (DESIGN.md §5), stripping the child's own
/// `prime` the same way the run's own state does. Any failure (missing
/// file, compile error, cycle) leaves the `use` a plain leaf: its
/// children are then discovered from observations alone, same as a
/// `use: inline` child. A compile error is kept in
/// [`PlanTree::uncompiled_uses`] for osi to say, and one whose text isn't the
/// one that the run used in `changed_uses` (issue #1225); a document osi doesn't
/// find is in `missing_uses`, of which osi says nothing, since the run may find it
/// from a working directory osi doesn't know.
fn try_graft_use(
    source: &UseSource,
    use_path: &EffectPath,
    trie: &mut TrieNode,
    ctx: &mut WalkCtx,
) {
    let name = match source {
        UseSource::Path(name) | UseSource::Ref(name) | UseSource::Orchestration(name) => {
            name.clone()
        }
        UseSource::Inline(_) | UseSource::InlineDocument(_) => return,
    };
    let path = display_path(use_path);
    let mut steps = ctx.use_steps.clone();
    steps.push(UseStep {
        path: path.clone(),
        document: name.clone(),
    });
    let replaced = ctx.before.replaced;
    let mut ran = replaced.map_or_else(Default::default, |plan| plan.what_ran(&steps));
    if let Some(state) = ctx.before.state {
        ran.extend(text_of_run::recorded_hashes(state, &steps));
    }
    let Some(child) = find_use_child_of_run(source, &steps, &ran, ctx) else {
        ctx.missing_uses.push(MissingUse { steps, ran });
        return;
    };
    let real = document_path(&child.file);
    if ctx.cycle_guard.contains(&real) {
        return;
    }
    let mut used = UsedDocument {
        ran,
        steps,
        digest: None,
        child: child.clone(),
    };
    if !used.ran.is_empty() && child.is_there() {
        used.digest = child.digest(ctx.libraries.runtime);
        if used.ran_another() {
            ctx.changed_uses.push(used);
            return;
        }
    }
    let child_program = match (ctx.loader)(&child) {
        Ok(child_program) => child_program,
        Err(err) => {
            ctx.uncompiled_uses.push(UncompiledUse {
                path,
                child: name,
                reason: err.to_string(),
            });
            return;
        }
    };
    let kept = child.kept.as_ref().map(|kept| kept.hash.clone());
    let compiled = || kept.or_else(|| child_program.document.as_ref()?.digest.clone());
    used.digest = used.digest.or_else(compiled);
    ctx.used_documents.push(used);

    let node = node_at(trie, use_path);
    if let Some(given) = node.entries.last_mut().and_then(|e| e.use_inputs.as_mut()) {
        let defaults = default_inputs(&child_program);
        given.extend(defaults);
    }

    ctx.cycle_guard.push(real);
    ctx.use_steps.push(UseStep {
        path,
        document: name,
    });
    let child_base_dir = child_program
        .document
        .as_ref()
        .map(|d| d.resolved_directory.clone());
    {
        let mut child_ctx = WalkCtx {
            working_dir: ctx.working_dir,
            base_dir: child_base_dir.as_deref(),
            came_in: child.came_in.as_deref(),
            libraries: ctx.libraries,
            cycle_guard: ctx.cycle_guard,
            all_paths: ctx.all_paths,
            leaf_paths: ctx.leaf_paths,
            countable_paths: ctx.countable_paths,
            earlier_siblings: ctx.earlier_siblings,
            later_siblings: ctx.later_siblings,
            branch_alternates: ctx.branch_alternates,
            unnamed_if_decisions: ctx.unnamed_if_decisions,
            unnamed_loop_body_paths: ctx.unnamed_loop_body_paths,
            uncompiled_uses: ctx.uncompiled_uses,
            used_documents: ctx.used_documents,
            changed_uses: ctx.changed_uses,
            missing_uses: ctx.missing_uses,
            use_steps: ctx.use_steps,
            before: ctx.before,
            loader: ctx.loader,
        };
        if let NodeKind::Control(region) = &child_program.root.kind {
            let child = Graft {
                at: use_path.clone(),
                compiled: 1, // the child's own `prime`
            };
            walk_region(region, Some(&child), trie, &mut child_ctx);
        }
    }
    ctx.use_steps.pop();
    ctx.cycle_guard.pop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_bytecode::{LeafKind, LoopId, LoopSpec, NodeKind, OnError, Op, Region};

    #[test]
    fn a_started_runs_inputs_are_its_own_over_the_states_over_the_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let document = file("do.yml", "effects: []\n");
        let profile = file("p.yml", "inputs: {a: profile, b: profile, c: [1]}\n");
        let saved = file("saved.json", r#"{"input": {"b": "state"}, "_run_id": "x"}"#);
        let bare = file(
            "bare.json",
            r#"{"b": "state", "_run_id": "x", "prime": {}}"#,
        );
        for state in [&saved, &bare] {
            let set = ["a=own".to_string()];
            let inputs = started_run_inputs(&document, Some(&profile), Some(state), &set).unwrap();
            let mut inputs: Vec<_> = inputs
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            inputs.sort_unstable();
            assert_eq!(inputs, [("a", "own"), ("b", "state"), ("c", "[1]")]);
        }
    }

    fn tool_op(path: EffectPath, name: &str) -> Op {
        Op {
            path,
            name: Some(name.to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Tool(electricity_bytecode::ToolOp {
                provider: "shell".to_string(),
                params: electricity_bytecode::ParamNode::Literal(electricity_value::Value::None),
                params_json: None,
                prompt: None,
                model: None,
                timeout_ms: None,
                retries: Default::default(),
                expect: None,
                description: None,
                group: None,
                prompt_file: None,
                limited: false,
                secret_headers: indexmap::IndexMap::new(),
                confine_to: None,
            }))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    /// Issue #908: the document's own top-level `description:`, read
    /// off the document file; `None` with no `description:`, and for
    /// a plan with no document at all.
    #[test]
    fn document_description_reads_the_documents_own_top_level_description() {
        let dir = tempfile::tempdir().unwrap();
        let with = dir.path().join("with.yml");
        std::fs::write(
            &with,
            "name: tidy\ndescription: Tidies the inbox.\neffects:\n  - {type: report, message: hi}\n",
        )
        .unwrap();
        let program = compile(&with, None, &indexmap::IndexMap::new()).unwrap();
        assert_eq!(
            PlanTree::from_program(&program).document_description(),
            Some("Tidies the inbox.")
        );

        let without = dir.path().join("without.yml");
        std::fs::write(&without, "effects:\n  - {type: report, message: hi}\n").unwrap();
        let program = compile(&without, None, &indexmap::IndexMap::new()).unwrap();
        assert_eq!(
            PlanTree::from_program(&program).document_description(),
            None
        );
        assert_eq!(PlanTree::empty().document_description(), None);
    }

    /// An unnamed report reuses its container's own path -- `path`
    /// here is that container's, exactly as the real compiler emits it
    /// (#605).
    fn report_op(path: EffectPath) -> Op {
        Op {
            path,
            name: None,
            kind: NodeKind::Leaf(Box::new(LeafKind::Report(electricity_bytecode::ReportOp {
                message: electricity_bytecode::TemplateText::new(
                    "status",
                    true,
                    electricity_bytecode::Escape::None,
                ),
                data: None,
                level: electricity_bytecode::ReportLevel::Info,
                description: None,
            }))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    /// A report fires only `Store::fire_report`, never effect_start/
    /// effect_complete, so it must contribute no plan row and no
    /// `leaf_paths`/`all_paths` entry -- at the top level or inside a
    /// loop body, same as a document with no reports at all.
    #[test]
    fn reports_at_the_top_level_and_in_a_loop_body_contribute_no_plan_row() {
        fn program(with_reports: bool) -> Program {
            let root_path = EffectPath::root();
            let step1_path = root_path.push_name("step1");
            let loop_path = root_path.push_name("items");
            let pass_path = loop_path.push_pass(LoopId(0));
            let nap_path = pass_path.push_name("nap");

            let mut top_ops = Vec::new();
            if with_reports {
                top_ops.push(report_op(root_path.clone()));
            }
            top_ops.push(tool_op(step1_path, "step1"));

            let mut body_ops = Vec::new();
            if with_reports {
                body_ops.push(report_op(pass_path));
            }
            body_ops.push(tool_op(nap_path, "nap"));

            top_ops.push(Op {
                path: loop_path.clone(),
                name: Some("items".to_string()),
                kind: NodeKind::Control(Region::Loop {
                    name: Some("items".to_string()),
                    spec: LoopSpec::Each {
                        in_path: "prime.xs".to_string(),
                        as_name: "x".to_string(),
                        truncate: false,
                    },
                    body: Box::new(Region::Block {
                        ops: body_ops,
                        overlay: true,
                    }),
                    flow: electricity_bytecode::LoopFlow::Chain,
                    max_concurrency: None,
                    max_iterations: None,
                    min_iterations: 0,
                    collect: None,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            });

            let root = Op {
                path: root_path,
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: top_ops,
                    overlay: false,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            };
            Program {
                root,
                prompts: Default::default(),
                effect_names: Default::default(),
                document: None,
                runtime_block: None,
                interface: None,
                adapter: None,
                model: None,
            }
        }

        let without_reports = PlanTree::from_program(&program(false));
        let with_reports = PlanTree::from_program(&program(true));
        assert_eq!(with_reports.leaf_paths(), without_reports.leaf_paths());
        assert_eq!(with_reports.all_paths(), without_reports.all_paths());
        assert_eq!(with_reports.leaf_paths().len(), 2);
    }

    /// A *named* report's own path -- the only kind that ever writes a
    /// state node (#605) -- is a report path (#610); an unnamed one's
    /// own path is its container's and must never be, or a real
    /// container's row would wrongly disappear too (plan.rs's own
    /// `record_op_entry` doc comment).
    #[test]
    fn is_report_path_distinguishes_a_named_report_from_an_unnamed_one() {
        let root_path = EffectPath::root();
        let named_path = root_path.clone().push_name("status");

        fn report_op(path: EffectPath, name: Option<&str>) -> Op {
            Op {
                path,
                name: name.map(str::to_string),
                kind: NodeKind::Leaf(Box::new(LeafKind::Report(electricity_bytecode::ReportOp {
                    message: electricity_bytecode::TemplateText::new(
                        "m",
                        true,
                        electricity_bytecode::Escape::None,
                    ),
                    data: None,
                    level: electricity_bytecode::ReportLevel::Info,
                    description: None,
                }))),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }
        }

        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![
                    report_op(root_path.clone(), None),
                    report_op(named_path, Some("status")),
                ],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        assert!(
            !plan.is_report_path("prime"),
            "an unnamed report's own path is its container's -- never report-only"
        );
        assert!(plan.is_report_path("prime.status"));
    }

    /// A `then`/`else` reusing a name (DESIGN.md §5) can give a report
    /// and some other op the same concrete path; that other op's row
    /// must still show, so sharing the path must cost the report its
    /// own exclusive claim on it (#610).
    #[test]
    fn is_report_path_is_false_when_another_op_shares_the_reports_own_path() {
        let root_path = EffectPath::root();
        let named_path = root_path.clone().push_name("status");

        fn report_op(path: EffectPath, name: &str) -> Op {
            Op {
                path,
                name: Some(name.to_string()),
                kind: NodeKind::Leaf(Box::new(LeafKind::Report(electricity_bytecode::ReportOp {
                    message: electricity_bytecode::TemplateText::new(
                        "m",
                        true,
                        electricity_bytecode::Escape::None,
                    ),
                    data: None,
                    level: electricity_bytecode::ReportLevel::Info,
                    description: None,
                }))),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }
        }

        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![
                    report_op(named_path.clone(), "status"),
                    tool_op(named_path, "status"),
                ],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        assert!(
            !plan.is_report_path("prime.status"),
            "a tool sharing the report's own path keeps its row; the path isn't exclusively the report's"
        );
    }

    /// A named report inside a *named* loop's own pass resolves
    /// through the same `Pass` placeholder `match_path` itself does
    /// (#610's "loop placeholders (iter_*)").
    #[test]
    fn is_report_path_resolves_a_named_report_inside_a_named_loops_pass() {
        let root_path = EffectPath::root();
        let loop_path = root_path.clone().push_name("items");
        let pass_path = loop_path.clone().push_pass(LoopId(0));
        let nap_path = pass_path.clone().push_name("nap");
        let report_path = pass_path.push_name("status");

        let body_ops = vec![
            tool_op(nap_path, "nap"),
            Op {
                path: report_path,
                name: Some("status".to_string()),
                kind: NodeKind::Leaf(Box::new(LeafKind::Report(electricity_bytecode::ReportOp {
                    message: electricity_bytecode::TemplateText::new(
                        "m",
                        true,
                        electricity_bytecode::Escape::None,
                    ),
                    data: None,
                    level: electricity_bytecode::ReportLevel::Info,
                    description: None,
                }))),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            },
        ];
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: loop_path,
                    name: Some("items".to_string()),
                    kind: NodeKind::Control(Region::Loop {
                        name: Some("items".to_string()),
                        spec: LoopSpec::Each {
                            in_path: "prime.xs".to_string(),
                            as_name: "x".to_string(),
                            truncate: false,
                        },
                        body: Box::new(Region::Block {
                            ops: body_ops,
                            overlay: true,
                        }),
                        flow: electricity_bytecode::LoopFlow::Chain,
                        max_concurrency: None,
                        max_iterations: None,
                        min_iterations: 0,
                        collect: None,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        assert!(plan.is_report_path("prime.items.iter_0.status"));
        assert!(plan.is_report_path("prime.items.iter_7.status"));
        assert!(!plan.is_report_path("prime.items.iter_0.nap"));
    }

    /// A named report inside a grafted `use: path:` child resolves
    /// too (#610) -- the same graft walk that lets `match_path`
    /// find the child's own real leaves under `prime.first.*` also
    /// marks a report under there as report-only.
    #[test]
    fn is_report_path_resolves_a_named_report_inside_a_grafted_use_child() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.yml"), "effects: []\n").unwrap();
        std::fs::write(dir.path().join("child.yml"), "effects: []\n").unwrap();

        let root_path = EffectPath::root();
        let use_path = root_path.clone().push_name("first");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: use_path,
                    name: Some("first".to_string()),
                    kind: NodeKind::Leaf(Box::new(LeafKind::Use(electricity_bytecode::UseOp {
                        parent_trusted: false,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        source: UseSource::Path("child.yml".to_string()),
                        inputs: None,
                        outputs: None,
                        validate: true,
                        retries: Default::default(),
                        expect: None,
                        description: None,
                        allow_tools: std::collections::BTreeSet::new(),
                        force_generated: false,
                        generating_effect_path_override: None,
                        model: None,
                        provider: None,
                    }))),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: Some(document_info(dir.path())),
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };

        let child_root_path = EffectPath::root();
        let child_report_path = child_root_path.clone().push_name("status");
        let child_program = Program {
            root: Op {
                path: child_root_path,
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![Op {
                        path: child_report_path,
                        name: Some("status".to_string()),
                        kind: NodeKind::Leaf(Box::new(LeafKind::Report(
                            electricity_bytecode::ReportOp {
                                message: electricity_bytecode::TemplateText::new(
                                    "m",
                                    true,
                                    electricity_bytecode::Escape::None,
                                ),
                                data: None,
                                level: electricity_bytecode::ReportLevel::Info,
                                description: None,
                            },
                        ))),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    }],
                    overlay: false,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: Some(document_info(dir.path())),
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let loader = move |_: &UseChild| Ok(child_program.clone());

        let plan =
            PlanTree::from_program_with_loader(&program, None, None, RanBefore::default(), &loader);
        assert!(plan.is_report_path("prime.first.status"));
    }

    #[test]
    fn matches_a_simple_chain_path() {
        let root_path = EffectPath::root();
        let child_path = root_path.push_name("step1");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![tool_op(child_path, "step1")],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let m = plan.match_path("prime.step1").expect("should match");
        assert_eq!(m.entries.len(), 1);
        assert_eq!(m.entries[0].name.as_deref(), Some("step1"));
        // A tool leaf's own `provider` survives into its `PlanEntry`,
        // not just its `LeafEffectKind`.
        assert_eq!(m.entries[0].provider.as_deref(), Some("shell"));
        assert!(plan.match_path("prime.nonexistent").is_none());
    }

    #[test]
    fn matches_a_pass_placeholder_under_a_named_loop() {
        let root_path = EffectPath::root();
        let loop_path = root_path.push_name("each_chain");
        let pass_path = loop_path.push_pass(LoopId(0));
        let body_path = pass_path.push_name("nap");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: loop_path,
                    name: Some("each_chain".to_string()),
                    kind: NodeKind::Control(Region::Loop {
                        name: Some("each_chain".to_string()),
                        spec: LoopSpec::Each {
                            in_path: "prime.items".to_string(),
                            as_name: "item".to_string(),
                            truncate: false,
                        },
                        body: Box::new(Region::Block {
                            ops: vec![tool_op(body_path, "nap")],
                            overlay: true,
                        }),
                        flow: electricity_bytecode::LoopFlow::Chain,
                        max_concurrency: None,
                        max_iterations: None,
                        min_iterations: 0,
                        collect: None,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let m = plan
            .match_path("prime.each_chain.iter_2.nap")
            .expect("should match a pass");
        assert_eq!(
            m.passes,
            vec![ResolvedPass {
                loop_id: 0,
                pass_index: 2
            }]
        );
        assert_eq!(m.entries[0].name.as_deref(), Some("nap"));
    }

    #[test]
    fn then_and_else_reusing_a_name_merge_into_one_row() {
        let root_path = EffectPath::root();
        let if_path = root_path.push_name("gate");
        let chosen_then = if_path.push_name("chosen");
        let chosen_else = if_path.push_name("chosen");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: if_path,
                    name: Some("gate".to_string()),
                    kind: NodeKind::Control(Region::If {
                        cond: electricity_bytecode::Condition::Cel {
                            expr: "true".to_string(),
                            strict: false,
                        },
                        then_: Box::new(Region::Block {
                            ops: vec![tool_op(chosen_then, "chosen")],
                            overlay: true,
                        }),
                        else_: Some(Box::new(Region::Block {
                            ops: vec![tool_op(chosen_else, "chosen")],
                            overlay: true,
                        })),
                        threshold: 0.5,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let m = plan.match_path("prime.gate.chosen").expect("should match");
        assert_eq!(m.entries.len(), 2);
    }

    #[test]
    fn empty_plan_matches_nothing() {
        let plan = PlanTree::empty();
        assert!(plan.match_path("prime.anything").is_none());
        assert!(!plan.has_plan());
    }

    #[test]
    fn compile_a_missing_file_is_an_error() {
        let err = compile(
            Path::new("/nonexistent-osi-path/does-not-exist.yml"),
            None,
            &indexmap::IndexMap::new(),
        );
        assert!(err.is_err());
    }

    #[test]
    fn compiles_a_real_document_into_a_plan_end_to_end() {
        // The no-plan fallback is covered everywhere
        // else in this file via hand-built `Program`s, which never
        // exercises `compile`'s own real path through `electricity-
        // compiler::check_for_run` — that path only compiles a real
        // document once #415/#417 land. Now that they
        // have, a real document should compile into a real plan.
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: first\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"one\"]\n  - name: gate\n    type: if\n    if:\n      mode: cel\n      expr: \"true\"\n    then:\n      - name: chosen\n        type: tool\n        provider: shell\n        params:\n          command: echo\n          args: [\"then\"]\n    else:\n      - name: chosen\n        type: tool\n        provider: shell\n        params:\n          command: echo\n          args: [\"else\"]\n",
        )
        .unwrap();

        let program = compile(&doc, None, &indexmap::IndexMap::new())
            .expect("a real document should compile now lanes B/C have landed");
        let plan = PlanTree::from_program(&program);
        assert!(plan.has_plan());
        assert!(plan.match_path("prime.first").is_some());
        let gate = plan
            .match_path("prime.gate.chosen")
            .expect("then/else merge");
        assert_eq!(gate.entries.len(), 2);
    }

    #[test]
    fn a_document_with_a_required_input_only_compiles_with_the_matching_dash_e() {
        // A document with a required `interface.inputs` entry
        // fails check_for_run with no plan at all until the matching
        // `-e` is given -- the exact osi-side plumbing `compile` needs
        // (`electricity::check_options`/`parse_inputs`), not just
        // electricity-compiler's own already-tested behavior.
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(
            &doc,
            "interface:\n  inputs:\n    name:\n      type: string\n      required: true\neffects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
        )
        .unwrap();

        let no_inputs = compile(&doc, None, &indexmap::IndexMap::new());
        assert!(no_inputs.is_err(), "{no_inputs:?}");

        let inputs = parse_inputs(&["name=World".to_string()]).unwrap();
        let program = compile(&doc, None, &inputs).expect("the input was provided");
        let plan = PlanTree::from_program_with_config(&program, None, None);
        assert!(plan.has_plan());
        assert!(plan.match_path("prime.hello").is_some());
    }

    #[test]
    fn a_watched_runs_own_inputs_compile_a_document_with_a_required_input() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(
            &doc,
            "interface:\n  inputs:\n    name:\n      type: string\n      required: true\n    count:\n      type: integer\n      required: true\neffects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
        )
        .unwrap();
        let state = serde_json::json!({"input": {"name": "World", "count": 3}});

        let inputs = watched_run_inputs(&state, &[]).unwrap();
        assert_eq!(inputs.get("name").map(String::as_str), Some("World"));
        assert_eq!(inputs.get("count").map(String::as_str), Some("3"));
        let program = compile(&doc, None, &inputs).expect("the run's own inputs");
        assert!(PlanTree::from_program(&program).has_plan());

        let no_input = watched_run_inputs(&serde_json::json!({}), &[]).unwrap();
        assert!(compile(&doc, None, &no_input).is_err());
    }

    #[test]
    fn a_dash_e_entry_is_laid_over_the_watched_runs_own_input() {
        let state = serde_json::json!({"input": {"name": "World", "flag": true}});
        let inputs = watched_run_inputs(&state, &["name=Moon".to_string()]).unwrap();
        assert_eq!(inputs.get("name").map(String::as_str), Some("Moon"));
        assert_eq!(inputs.get("flag").map(String::as_str), Some("true"));
        assert!(watched_run_inputs(&state, &["no-equals-sign".to_string()]).is_err());
    }

    #[test]
    fn compile_merges_a_configs_own_runtime_block() {
        // With a config argument, `compile` must go through
        // `electricity::check_options`, which merges the config file's
        // own `runtime:` block under the document's -- not just
        // skip_preflight/trust_document built by hand, which never
        // reads a config file at all.
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
        )
        .unwrap();
        let config = dir.path().join("config.json");
        std::fs::write(&config, r#"{"runtime": {"max_concurrency": 3}}"#).unwrap();

        let program = compile(&doc, Some(&config), &indexmap::IndexMap::new())
            .expect("a config with a runtime block should still compile");
        let plan = PlanTree::from_program(&program);
        assert!(plan.has_plan());
    }

    #[test]
    fn compile_with_discovery_picks_up_a_global_configs_runtime_block_with_no_dash_dash_config() {
        // Issue #433: a bare `cof run <doc>` with no `--config` still
        // resolves the global config on its own -- `compile` alone
        // never does, since it has no `home`/`cwd` of its own to
        // discover anything from; `compile_with_discovery` is the one
        // that does.
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".config/circuitry")).unwrap();
        std::fs::write(
            home.path().join(".config/circuitry/config.json"),
            r#"{"runtime": {"max_concurrency": 3}}"#,
        )
        .unwrap();
        let doc = cwd.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
        )
        .unwrap();

        let (program, discovered) = compile_with_discovery(
            &doc,
            None,
            &indexmap::IndexMap::new(),
            home.path(),
            cwd.path(),
            None,
            None,
        )
        .expect("the discovered global config's own runtime block should still compile");
        let plan = PlanTree::from_program(&program);
        assert!(plan.has_plan());
        assert!(
            matches!(discovered, Some(DiscoveredConfig::Discovered(_))),
            "a global config discovered from home should be reported back"
        );
    }

    #[test]
    fn compile_with_discovery_actually_uses_the_discovered_config_not_just_compiles_without_it() {
        // Every other `compile_with_discovery`
        // test's document compiles fine with no config at all, so none
        // of them would catch `compile_with_discovery` silently
        // ignoring `home`/`cwd`/the trust value. A `group:` whose
        // `concurrency_groups` exist only in the discovered global
        // config is the one case `compile(None)` must fail and
        // `compile_with_discovery` must not.
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".config/circuitry")).unwrap();
        std::fs::write(
            home.path().join(".config/circuitry/config.json"),
            r#"{"runtime": {"concurrency_groups": {"gpu": 1}}}"#,
        )
        .unwrap();
        let doc = cwd.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: hello\n    type: tool\n    provider: json\n    group: gpu\n    params:\n      mode: stringify\n      input: {}\n",
        )
        .unwrap();

        compile(&doc, None, &indexmap::IndexMap::new())
            .expect_err("an undefined group should fail to compile with no config at all");

        let (_program, discovered) = compile_with_discovery(
            &doc,
            None,
            &indexmap::IndexMap::new(),
            home.path(),
            cwd.path(),
            None,
            None,
        )
        .expect("the discovered global config's own concurrency_groups should make this compile");
        assert!(matches!(discovered, Some(DiscoveredConfig::Discovered(_))));
    }

    #[test]
    fn from_program_with_config_passes_the_discovered_config_on_to_a_use_path_child() {
        // A `use: path:` child used to
        // compile against the root document's own, original
        // `--config` argument (`None`, in the no-config case) even
        // after `compile_with_discovery` found a config for the root
        // itself -- so a child relying on the very same discovered
        // `concurrency_groups` lost it again, right after the root
        // just got it.
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".config/circuitry")).unwrap();
        std::fs::write(
            home.path().join(".config/circuitry/config.json"),
            r#"{"runtime": {"concurrency_groups": {"gpu": 1}}}"#,
        )
        .unwrap();
        let child = cwd.path().join("child.yml");
        std::fs::write(
            &child,
            "effects:\n  - name: inner\n    type: tool\n    provider: json\n    group: gpu\n    params:\n      mode: stringify\n      input: {}\n",
        )
        .unwrap();
        let doc = cwd.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: child\n    type: use\n    path: child.yml\n",
        )
        .unwrap();

        let (program, discovered) = compile_with_discovery(
            &doc,
            None,
            &indexmap::IndexMap::new(),
            home.path(),
            cwd.path(),
            None,
            None,
        )
        .expect("the root document has no group of its own and should compile either way");
        let effective_config = discovered.as_ref().map(DiscoveredConfig::path);

        let plan_without_discovery = PlanTree::from_program_with_config(&program, None, None);
        assert!(
            !plan_without_discovery
                .all_paths()
                .iter()
                .any(|p| p.ends_with("inner")),
            "without the discovered config the child can't compile, so its leaf must be absent: {:?}",
            plan_without_discovery.all_paths()
        );

        let plan_with_discovery =
            PlanTree::from_program_with_config(&program, effective_config, None);
        assert!(
            plan_with_discovery
                .all_paths()
                .iter()
                .any(|p| p.ends_with("inner")),
            "the child should compile using the same discovered config the root did: {:?}",
            plan_with_discovery.all_paths()
        );
    }

    #[test]
    fn compile_with_discovery_falls_back_to_the_plain_no_config_path_when_nothing_is_discovered() {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let doc = cwd.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
        )
        .unwrap();

        let (program, discovered) = compile_with_discovery(
            &doc,
            None,
            &indexmap::IndexMap::new(),
            home.path(),
            cwd.path(),
            None,
            None,
        )
        .expect("should compile exactly as compile(..., None, ...) already does");
        let plan = PlanTree::from_program(&program);
        assert!(plan.has_plan());
        assert!(
            discovered.is_none(),
            "nothing was discovered to report back"
        );
    }

    #[test]
    fn compile_with_discovery_prefers_circuitry_config_env_over_global_and_project_discovery() {
        // `cli/config.py::find_config_path`'s own precedence:
        // CIRCUITRY_CONFIG replaces global/project discovery
        // entirely, the same as an explicit --config, rather than
        // layering on top of them.
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".config/circuitry")).unwrap();
        std::fs::write(
            home.path().join(".config/circuitry/config.json"),
            r#"{"runtime": {"max_concurrency": 99}}"#,
        )
        .unwrap();
        let doc = cwd.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
        )
        .unwrap();
        let env_config = cwd.path().join("from-env.json");
        std::fs::write(&env_config, r#"{"runtime": {"max_concurrency": 3}}"#).unwrap();

        let (program, discovered) = compile_with_discovery(
            &doc,
            None,
            &indexmap::IndexMap::new(),
            home.path(),
            cwd.path(),
            None,
            Some(&env_config),
        )
        .expect("CIRCUITRY_CONFIG's own file should still compile");
        let plan = PlanTree::from_program(&program);
        assert!(plan.has_plan());
        assert_eq!(
            discovered.map(|d| d.path().to_path_buf()),
            Some(env_config),
            "CIRCUITRY_CONFIG's own path should be reported back, not the discovered global one"
        );
    }

    #[test]
    fn compile_with_discovery_leaves_an_explicit_config_untouched_by_discovery() {
        // A positional/--config argument already wins over discovery
        // in cof's own precedence (`find_config_path`'s order) --
        // this must behave exactly like `compile` with that same
        // config, even with a global config sitting right there too.
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".config/circuitry")).unwrap();
        std::fs::write(
            home.path().join(".config/circuitry/config.json"),
            r#"{"runtime": {"max_concurrency": 99}}"#,
        )
        .unwrap();
        let doc = cwd.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
        )
        .unwrap();
        let explicit_config = cwd.path().join("config.json");
        std::fs::write(&explicit_config, r#"{"runtime": {"max_concurrency": 3}}"#).unwrap();

        let (program, discovered) = compile_with_discovery(
            &doc,
            Some(&explicit_config),
            &indexmap::IndexMap::new(),
            home.path(),
            cwd.path(),
            None,
            None,
        )
        .expect("an explicit config should still compile, discovery or not");
        let plan = PlanTree::from_program(&program);
        assert!(plan.has_plan());
        assert_eq!(
            discovered.map(|d| d.path().to_path_buf()),
            Some(explicit_config),
            "the explicit config's own path should be reported back untouched"
        );
    }

    fn document_info(dir: &Path) -> electricity_bytecode::DocumentInfo {
        electricity_bytecode::DocumentInfo {
            path_as_given: dir.join("main.yml").to_string_lossy().into_owned(),
            resolved_directory: dir.to_path_buf(),
            confinement_root: dir.to_path_buf(),
            digest: Some(String::new()),
        }
    }

    /// Issue #998: the compiler has a reflector's steps at
    /// `<reflector>.<step>`, both engines run them at
    /// `<reflector>.inner.<step>`.
    #[test]
    fn a_reflectors_steps_are_planned_where_they_run() {
        const REFLECTOR: &str = "\
type: reflector
name: plan
effects:
  - {type: prompt, name: think, template: x}
  - {type: prompt, name: propose_steps, template: x}
";
        let at = |by: usize| REFLECTOR.replace('\n', &format!("\n{}", " ".repeat(by)));
        let main = format!(
            "\
effects:
  - {}
  - type: loop
    name: again
    each: {{in: input.items, as: item}}
    body:
      - {}
  - {{type: use, name: child, path: child.yml}}
  - type: reflector
    name: outer
    effects:
      - {}
      - {{type: prompt, name: propose_steps, template: x}}
",
            at(4).trim_end(),
            at(8).trim_end(),
            at(8).trim_end(),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.yml");
        std::fs::write(&path, main).unwrap();
        std::fs::write(
            dir.path().join("child.yml"),
            format!("effects:\n  - {}\n", at(4).trim_end()),
        )
        .unwrap();
        let program = compile(&path, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        let plan = PlanTree::from_program(&program);
        for (compiled, run) in [
            ("prime.plan", "prime.plan.inner"),
            ("prime.again.iter_1.plan", "prime.again.iter_1.plan.inner"),
            ("prime.child.plan", "prime.child.plan.inner"),
            ("prime.outer.plan", "prime.outer.inner.plan.inner"),
        ] {
            for step in ["think", "propose_steps"] {
                let found = plan.match_path(&format!("{run}.{step}"));
                let found = found.unwrap_or_else(|| panic!("{run}.{step} is not in the plan"));
                assert_eq!(found.entries[0].name.as_deref(), Some(step));
                let compiled = format!("{compiled}.{step}");
                assert!(plan.match_path(&compiled).is_none(), "{compiled}");
            }
        }
    }

    #[test]
    fn grafts_a_use_child_under_its_own_path_stripping_the_childs_prime() {
        // `try_graft_use` needs a real, canonicalizable file (its
        // own missing-file/cycle checks run before the loader is ever
        // called), but not a *compilable* one — the loader is injected
        // so this exercises osi's own grafting walk, independent of
        // whether `electricity-compiler` can compile it.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.yml"), "effects: []\n").unwrap();
        std::fs::write(dir.path().join("child.yml"), "effects: []\n").unwrap();

        let root_path = EffectPath::root();
        let use_path = root_path.clone().push_name("first");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: use_path,
                    name: Some("first".to_string()),
                    kind: NodeKind::Leaf(Box::new(LeafKind::Use(electricity_bytecode::UseOp {
                        parent_trusted: false,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        source: UseSource::Path("child.yml".to_string()),
                        inputs: None,
                        outputs: None,
                        validate: true,
                        retries: Default::default(),
                        expect: None,
                        description: None,
                        allow_tools: std::collections::BTreeSet::new(),
                        force_generated: false,
                        generating_effect_path_override: None,
                        model: None,
                        provider: None,
                    }))),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: Some(document_info(dir.path())),
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };

        // The child's own hand-built IR: a "prime" root (stripped, per
        // DESIGN.md §5) with one tool child, `c_nap`.
        let child_root_path = EffectPath::root();
        let child_tool_path = child_root_path.clone().push_name("c_nap");
        let child_program = Program {
            root: Op {
                path: child_root_path,
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![tool_op(child_tool_path, "c_nap")],
                    overlay: false,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: Some(document_info(dir.path())),
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let loader = move |_: &UseChild| Ok(child_program.clone());

        let plan =
            PlanTree::from_program_with_loader(&program, None, None, RanBefore::default(), &loader);
        let m = plan
            .match_path("prime.first.c_nap")
            .expect("the use child's own root should be stripped, grafting c_nap directly under prime.first");
        assert_eq!(m.entries[0].name.as_deref(), Some("c_nap"));
        assert!(plan.match_path("prime.first.prime.c_nap").is_none());
    }

    /// Writes each `(name, text)` document and compiles the first one's
    /// plan, the way a run of it would.
    fn plan_of_documents(documents: &[(&str, &str)]) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in documents {
            let file = dir.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let program = compile(
            &dir.path().join(documents[0].0),
            None,
            &indexmap::IndexMap::new(),
        )
        .expect("the root document compiles");
        PlanTree::from_program(&program)
    }

    const USES_A_PART: &str =
        "effects:\n  - name: build\n    type: use\n    path: parts/build.yml\n";
    const TWO_TOOLS: &str = "\
effects:
  - name: compile
    type: tool
    provider: shell
    params: {command: echo}
  - name: test
    type: tool
    provider: shell
    params: {command: echo}
";

    fn part_declaring(name: &str, spec: &str) -> String {
        format!("interface:\n  inputs:\n    {name}: {spec}\n{TWO_TOOLS}")
    }

    #[test]
    fn a_use_childs_steps_are_planned_whatever_input_it_declares() {
        for (name, spec) in [
            ("target", "{type: string, required: true}"),
            ("target", "{type: array, required: true}"),
            ("target", "{type: object, required: true}"),
            ("target", "{type: number, required: true}"),
            ("target", "{type: integer, required: true}"),
            ("target", "{type: boolean, required: true}"),
            ("target", "{required: true}"),
            ("target", "{type: array}"),
            ("target", "{type: object, required: false}"),
            ("input", "{type: string, required: true}"),
            ("_token", "{type: string, required: true}"),
        ] {
            let part = part_declaring(name, spec);
            let plan = plan_of_documents(&[("main.yml", USES_A_PART), ("parts/build.yml", &part)]);
            assert_eq!(
                plan.leaf_paths(),
                ["prime.build", "prime.build.compile", "prime.build.test"],
                "{name}: {spec}"
            );
            assert_eq!(plan.uncompiled_uses(), []);
        }
    }

    /// The engine refuses such a child for the same reason.
    #[test]
    fn a_use_childs_non_boolean_required_is_the_reason_it_doesnt_compile() {
        let part = part_declaring("target", "{type: integer, required: 1}");
        let plan = plan_of_documents(&[("main.yml", USES_A_PART), ("parts/build.yml", &part)]);
        let uses = plan.uncompiled_uses();
        assert_eq!(uses.len(), 1, "{uses:?}");
        assert!(
            uses[0].reason.contains("1 is not of type 'boolean'"),
            "{uses:?}"
        );
    }

    #[test]
    fn a_use_inside_a_use_plans_the_steps_of_both_children() {
        let outer = "\
interface:
  inputs:
    targets: {type: array, required: true}
effects:
  - name: inner
    type: use
    path: inner.yml
    inputs: {options: {}}
  - name: ship
    type: tool
    provider: shell
    params: {command: echo}
";
        let inner = part_declaring("options", "{type: object, required: true}");
        let plan = plan_of_documents(&[
            ("main.yml", USES_A_PART),
            ("parts/build.yml", outer),
            ("parts/inner.yml", &inner),
        ]);
        assert_eq!(
            plan.leaf_paths(),
            [
                "prime.build",
                "prime.build.inner",
                "prime.build.inner.compile",
                "prime.build.inner.test",
                "prime.build.ship",
            ]
        );
        assert_eq!(plan.uncompiled_uses(), []);
    }

    #[test]
    fn a_use_child_that_doesnt_compile_is_left_out_with_the_reason() {
        let root = "\
effects:
  - name: broken
    type: use
    path: broken.yml
  - name: outer
    type: use
    path: outer.yml
";
        let broken = "effects:\n  - name: greet\n    type: tool\n";
        let outer = "effects:\n  - name: inner\n    type: use\n    path: broken.yml\n";
        let plan = plan_of_documents(&[
            ("main.yml", root),
            ("broken.yml", broken),
            ("outer.yml", outer),
        ]);
        assert_eq!(
            plan.leaf_paths(),
            ["prime.broken", "prime.outer", "prime.outer.inner"]
        );
        let uses = plan.uncompiled_uses();
        assert_eq!(uses.len(), 2, "{uses:?}");
        assert_eq!(uses[0].path, "prime.broken");
        assert!(
            uses[0].child == "broken.yml" && uses[0].reason.contains("provider"),
            "{uses:?}"
        );
        assert_eq!(uses[1].path, "prime.outer.inner");
    }

    const ONE_YIELD: &str = "effects: [{type: yield, name: NAME, template: x}]\n";

    /// Writes *files* in *dir*, and the config of a run whose libraries are the
    /// folder `shelf` and what was fetched into `cache/hub`.
    fn a_project_with_libraries(dir: &Path, files: &[(&str, &str)]) -> PathBuf {
        let shelf = dir.join("shelf").display().to_string();
        let cache = dir.join("cache").display().to_string();
        let config = serde_json::json!({"runtime": {"library": {"sources": [
            {"type": "folder", "name": "shelf", "path": shelf},
            {"type": "github", "name": "hub", "repo": "owner/hub", "cache_dir": cache},
            {"type": "curation"},
        ]}}});
        let config = config.to_string();
        let index = ("cache/hub/index.json", r#"{"sha": "abc"}"#);
        for (name, text) in files.iter().chain([&index, &("settings.json", &config)]) {
            let file = dir.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        dir.join("settings.json")
    }

    fn plan_with_libraries(document: &str, files: &[(&str, &str)]) -> PlanTree {
        let files = [files, &[("docs/main.yml", document)]].concat();
        plan_of("docs/main.yml", &files)
    }

    /// The plan of *main*, one of *files*.
    fn plan_of(main: &str, files: &[(&str, &str)]) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let config = a_project_with_libraries(dir.path(), files);
        let main = dir.path().join(main);
        let program = compile(&main, Some(&config), &indexmap::IndexMap::new()).unwrap();
        PlanTree::from_program_with_config(&program, Some(&config), Some(dir.path()))
    }

    #[test]
    fn the_steps_of_a_librarys_document_are_planned_as_a_files_are() {
        let yields = |name: &str| ONE_YIELD.replace("NAME", name);
        let work = "\
prompts: {voice: {file: ../voice.md}}
effects:
  - {type: use, name: beside, path: ../part.yml}
  - {type: use, name: other, ref: greet}
";
        let part = "\
prompts: {voice: {file: voice.md}}
effects: [{type: yield, name: in_the_part, template: '{{> voice}}'}]
";
        let plan = plan_with_libraries(
            "\
effects:
  - {type: use, name: bundled, ref: utilities/critique}
  - {type: use, name: old_field, orchestration: utilities/refine}
  - {type: use, name: folder, ref: 'shelf:greet'}
  - {type: use, name: fetched, ref: 'hub:team/work'}
  - {type: use, name: nowhere, ref: nowhere}
",
            &[
                ("shelf/greet.yml", &yields("in_the_shelf")),
                ("cache/hub/abc/team/work.yml", work),
                ("cache/hub/abc/part.yml", part),
                ("cache/hub/abc/voice.md", "a voice"),
            ],
        );
        assert_eq!(plan.uncompiled_uses(), []);
        assert_eq!(
            plan.leaf_paths(),
            [
                "prime.bundled",
                "prime.bundled.critique",
                "prime.old_field",
                "prime.old_field.refine",
                "prime.folder",
                "prime.folder.in_the_shelf",
                "prime.fetched",
                "prime.fetched.beside",
                "prime.fetched.beside.in_the_part",
                "prime.fetched.other",
                "prime.fetched.other.in_the_shelf",
                "prime.nowhere",
            ]
        );
    }

    /// Whatever the run's working directory has under the same name.
    #[test]
    fn a_librarys_document_uses_the_file_that_came_with_it() {
        let yields = |name: &str| ONE_YIELD.replace("NAME", name);
        let plan = plan_with_libraries(
            "effects: [{type: use, name: u, ref: 'shelf:outer'}]\n",
            &[
                (
                    "shelf/outer.yml",
                    "effects: [{type: use, name: p, path: part.yml}]\n",
                ),
                ("shelf/part.yml", &yields("its_own")),
                ("part.yml", &yields("the_users")),
            ],
        );
        assert_eq!(
            plan.leaf_paths(),
            ["prime.u", "prime.u.p", "prime.u.p.its_own"]
        );
    }

    /// So does one that is run by its own path in the library cache.
    #[test]
    fn a_cached_document_that_is_run_itself_uses_the_file_that_came_with_it() {
        let yields = |name: &str| ONE_YIELD.replace("NAME", name);
        let uses_a_part = "effects: [{type: use, name: p, path: part.yml}]\n";
        let files = [
            ("cache/hub/abc/main.yml", uses_a_part),
            ("cache/hub/abc/part.yml", &yields("its_own")),
            ("docs/main.yml", uses_a_part),
            ("part.yml", &yields("the_users")),
        ];
        let plan = plan_of("cache/hub/abc/main.yml", &files);
        assert_eq!(plan.leaf_paths(), ["prime.p", "prime.p.its_own"]);
        let plan = plan_of("docs/main.yml", &files);
        assert_eq!(plan.leaf_paths(), ["prime.p", "prime.p.the_users"]);
    }

    #[test]
    fn the_users_own_document_can_name_libraries_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join("mine");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(mine.join("a.yml"), ONE_YIELD.replace("NAME", "in_a")).unwrap();
        let main = dir.path().join("main.yml");
        let sources = serde_json::json!([{"type": "folder", "name": "mine", "path": mine}]);
        std::fs::write(
            &main,
            format!(
                "runtime: {{library: {{sources: {sources}}}}}\n\
                 effects: [{{type: use, name: u, ref: 'mine:a'}}]\n"
            ),
        )
        .unwrap();
        let program = compile(&main, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program_with_config(&program, None, None);
        assert_eq!(plan.leaf_paths(), ["prime.u", "prime.u.in_a"]);
    }

    #[test]
    fn a_use_child_is_found_where_the_run_finds_it() {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("docs");
        let one_tool = |name: &str| {
            format!(
                "effects:\n  - name: {name}\n    type: tool\n    provider: shell\n    params: {{command: echo}}\n"
            )
        };
        std::fs::create_dir_all(docs.join("parts")).unwrap();
        std::fs::create_dir_all(dir.path().join("parts")).unwrap();
        std::fs::write(docs.join("main.yml"), USES_A_PART).unwrap();
        let program = compile(&docs.join("main.yml"), None, &indexmap::IndexMap::new()).unwrap();
        let leaves = |working_dir: Option<&Path>| {
            let plan = PlanTree::from_program_with_config(&program, None, working_dir);
            assert_eq!(plan.uncompiled_uses(), []);
            plan.leaf_paths().to_vec()
        };

        // Nowhere: left out, and nothing said.
        assert_eq!(leaves(Some(dir.path())), ["prime.build"]);

        // Only relative to the run's working directory.
        std::fs::write(dir.path().join("parts/build.yml"), one_tool("near_run")).unwrap();
        assert_eq!(
            leaves(Some(dir.path())),
            ["prime.build", "prime.build.near_run"]
        );
        assert_eq!(leaves(None), ["prime.build"]);

        // In both places: the document's own comes first.
        std::fs::write(docs.join("parts/build.yml"), one_tool("near_document")).unwrap();
        for working_dir in [Some(dir.path()), None] {
            assert_eq!(
                leaves(working_dir),
                ["prime.build", "prime.build.near_document"]
            );
        }
    }

    #[test]
    fn an_unnamed_if_writes_no_node_of_its_own_but_its_branch_matches() {
        let root_path = EffectPath::root();
        // An unnamed if/loop contributes no path segment at all
        // (`path.rs`: "transparent, writing into the enclosing
        // scope") — its own `path` is exactly its parent's.
        let if_path = root_path.clone();
        let branch_child = if_path.clone().push_name("flat_branch");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: if_path,
                    name: None,
                    kind: NodeKind::Control(Region::If {
                        cond: electricity_bytecode::Condition::Cel {
                            expr: "true".to_string(),
                            strict: false,
                        },
                        then_: Box::new(Region::Block {
                            ops: vec![tool_op(branch_child, "flat_branch")],
                            overlay: true,
                        }),
                        else_: None,
                        threshold: 0.5,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let m = plan
            .match_path("prime.flat_branch")
            .expect("an unnamed if's branch writes into the parent, DESIGN.md §1.3");
        assert!(matches!(
            m.entries[0].kind,
            PlanEntryKind::Leaf(LeafEffectKind::Tool)
        ));
    }

    #[test]
    fn an_unnamed_loops_body_matches_the_parents_own_path() {
        let root_path = EffectPath::root();
        let loop_path = root_path.clone();
        let body_path = loop_path.clone().push_name("u_nap");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: loop_path,
                    name: None,
                    kind: NodeKind::Control(Region::Loop {
                        name: None,
                        spec: LoopSpec::Each {
                            in_path: "prime.items".to_string(),
                            as_name: "item".to_string(),
                            truncate: false,
                        },
                        body: Box::new(Region::Block {
                            ops: vec![tool_op(body_path, "u_nap")],
                            overlay: true,
                        }),
                        flow: electricity_bytecode::LoopFlow::Chain,
                        max_concurrency: None,
                        max_iterations: None,
                        min_iterations: 0,
                        collect: None,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let m = plan
            .match_path("prime.u_nap")
            .expect("an unnamed loop writes no pass index at all, DESIGN.md §1.3");
        assert_eq!(m.entries[0].name.as_deref(), Some("u_nap"));
    }

    /// #433: an unnamed `if` between two real chain siblings used to
    /// register its own (parent-duplicate) path as if it were a real
    /// earlier sibling, and its branch's own child used to start from
    /// an empty earlier-siblings list — as though it were the very
    /// first thing in the whole chain, not something reached only
    /// after `a` already ran. Both are wrong: DESIGN.md §1.3 says the
    /// branch writes straight into the parent, so `flat_branch` is, in
    /// every way that matters to the "every earlier sibling is
    /// complete" heuristic (§2.1 rule 1), simply `a`'s next chain
    /// sibling, and `b` (after the if) is `flat_branch`'s.
    #[test]
    fn an_unnamed_ifs_branch_inherits_the_chains_earlier_siblings() {
        let root_path = EffectPath::root();
        let a_path = root_path.clone().push_name("a");
        let if_path = root_path.clone();
        let branch_child = if_path.clone().push_name("flat_branch");
        let b_path = root_path.clone().push_name("b");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![
                    tool_op(a_path, "a"),
                    Op {
                        path: if_path,
                        name: None,
                        kind: NodeKind::Control(Region::If {
                            cond: electricity_bytecode::Condition::Cel {
                                expr: "true".to_string(),
                                strict: false,
                            },
                            then_: Box::new(Region::Block {
                                ops: vec![tool_op(branch_child, "flat_branch")],
                                overlay: true,
                            }),
                            else_: None,
                            threshold: 0.5,
                        }),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    },
                    tool_op(b_path, "b"),
                ],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        assert_eq!(plan.earlier_siblings("prime.a"), &[] as &[String]);
        assert_eq!(
            plan.earlier_siblings("prime.flat_branch"),
            &["prime.a".to_string()]
        );
        assert_eq!(
            plan.earlier_siblings("prime.b"),
            &["prime.a".to_string(), "prime.flat_branch".to_string()]
        );
    }

    /// An unnamed `if` *with* an `else` must not
    /// thread one branch's own new paths into the other's walk —
    /// each branch's earlier siblings are exactly what came before the
    /// `if` itself, never the other side's children, and each side's
    /// paths are recorded as the other's `branch_alternates`.
    #[test]
    fn an_unnamed_if_elses_two_branches_do_not_pollute_each_others_earlier_siblings() {
        let root_path = EffectPath::root();
        let a_path = root_path.clone().push_name("a");
        let if_path = root_path.clone();
        let then_child = if_path.clone().push_name("then_branch");
        let else_child = if_path.clone().push_name("else_branch");
        let b_path = root_path.clone().push_name("b");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![
                    tool_op(a_path, "a"),
                    Op {
                        path: if_path,
                        name: None,
                        kind: NodeKind::Control(Region::If {
                            cond: electricity_bytecode::Condition::Cel {
                                expr: "true".to_string(),
                                strict: false,
                            },
                            then_: Box::new(Region::Block {
                                ops: vec![tool_op(then_child, "then_branch")],
                                overlay: true,
                            }),
                            else_: Some(Box::new(Region::Block {
                                ops: vec![tool_op(else_child, "else_branch")],
                                overlay: true,
                            })),
                            threshold: 0.5,
                        }),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    },
                    tool_op(b_path, "b"),
                ],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);

        // Neither branch's own earlier siblings include the other's
        // children — both start from exactly what came before the `if`.
        assert_eq!(
            plan.earlier_siblings("prime.then_branch"),
            &["prime.a".to_string()]
        );
        assert_eq!(
            plan.earlier_siblings("prime.else_branch"),
            &["prime.a".to_string()]
        );
        // A sibling after the `if` waits on both sides, in declaration
        // order — whichever one actually ran.
        assert_eq!(
            plan.earlier_siblings("prime.b"),
            &[
                "prime.a".to_string(),
                "prime.then_branch".to_string(),
                "prime.else_branch".to_string()
            ]
        );
        // Each side names the other as its alternate.
        assert_eq!(
            plan.branch_alternates("prime.then_branch"),
            &["prime.else_branch".to_string()]
        );
        assert_eq!(
            plan.branch_alternates("prime.else_branch"),
            &["prime.then_branch".to_string()]
        );
        assert_eq!(plan.branch_alternates("prime.a"), &[] as &[String]);
    }

    /// Same bug as above (#433), for an unnamed loop: its body's own
    /// child inherits the outer chain's earlier siblings instead of
    /// starting empty, and the sibling that follows the loop sees the
    /// loop body's real child, not the loop's own duplicate path.
    #[test]
    fn an_unnamed_loops_body_inherits_the_chains_earlier_siblings() {
        let root_path = EffectPath::root();
        let a_path = root_path.clone().push_name("a");
        let loop_path = root_path.clone();
        let body_path = loop_path.clone().push_name("u_nap");
        let b_path = root_path.clone().push_name("b");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![
                    tool_op(a_path, "a"),
                    Op {
                        path: loop_path,
                        name: None,
                        kind: NodeKind::Control(Region::Loop {
                            name: None,
                            spec: LoopSpec::Each {
                                in_path: "prime.items".to_string(),
                                as_name: "item".to_string(),
                                truncate: false,
                            },
                            body: Box::new(Region::Block {
                                ops: vec![tool_op(body_path, "u_nap")],
                                overlay: true,
                            }),
                            flow: electricity_bytecode::LoopFlow::Chain,
                            max_concurrency: None,
                            max_iterations: None,
                            min_iterations: 0,
                            collect: None,
                        }),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    },
                    tool_op(b_path, "b"),
                ],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        assert_eq!(plan.earlier_siblings("prime.a"), &[] as &[String]);
        assert_eq!(
            plan.earlier_siblings("prime.u_nap"),
            &["prime.a".to_string()]
        );
        assert_eq!(
            plan.earlier_siblings("prime.b"),
            &["prime.a".to_string(), "prime.u_nap".to_string()]
        );
    }

    #[test]
    fn a_finally_block_shares_its_containers_own_flow() {
        let root_path = EffectPath::root();
        let cleanup_path = root_path.clone().push_name("cleanup");
        let body_path = root_path.clone().push_name("body_step");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::TryFinally {
                body: Box::new(Region::Block {
                    ops: vec![tool_op(body_path, "body_step")],
                    overlay: false,
                }),
                finally: Box::new(Region::Block {
                    ops: vec![tool_op(cleanup_path, "cleanup")],
                    overlay: false,
                }),
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let body = plan.match_path("prime.body_step").expect("body matches");
        let cleanup = plan
            .match_path("prime.cleanup")
            .expect("finally matches, as a sibling under the same container");
        assert_eq!(body.entries[0].parent_flow, Some(Flow::Chain));
        assert_eq!(
            cleanup.entries[0].parent_flow,
            Some(Flow::Chain),
            "finally shares its container's own chain scope"
        );
    }

    #[test]
    fn a_tree_dynamics_branches_have_tree_parent_flow() {
        let root_path = EffectPath::root();
        let fan_path = root_path.clone().push_name("fan");
        let branch_a = fan_path.clone().push_name("a");
        let branch_b = fan_path.clone().push_name("b");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: fan_path,
                    name: Some("fan".to_string()),
                    kind: NodeKind::Control(Region::Parallel {
                        branches: vec![tool_op(branch_a, "a"), tool_op(branch_b, "b")],
                        max_concurrency: None,
                        stop_on_error: false,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let a = plan.match_path("prime.fan.a").expect("branch a matches");
        assert_eq!(a.entries[0].parent_flow, Some(Flow::Tree));
    }

    fn if_region(
        cond: electricity_bytecode::Condition,
        then_: Region,
        else_: Option<Region>,
    ) -> Region {
        Region::If {
            cond,
            then_: Box::new(then_),
            else_: else_.map(Box::new),
            threshold: 0.5,
        }
    }

    fn cel(expr: &str) -> electricity_bytecode::Condition {
        electricity_bytecode::Condition::Cel {
            expr: expr.to_string(),
            strict: false,
        }
    }

    fn block(ops: Vec<Op>) -> Region {
        Region::Block { ops, overlay: true }
    }

    fn program_with_root(root: Op) -> Program {
        Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        }
    }

    /// Issue #635: a named `if`'s own `PlanEntry` carries its
    /// condition text and both branches' own direct paths, so the
    /// Flow screen can show the dim condition line and the untaken
    /// branch's summary without a second pass over the plan.
    #[test]
    fn a_named_ifs_plan_entry_carries_its_condition_and_branch_paths() {
        let root_path = EffectPath::root();
        let if_path = root_path.clone().push_name("gate");
        let chosen_then = if_path.clone().push_name("chosen_then");
        let chosen_else = if_path.clone().push_name("chosen_else");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: if_path,
                name: Some("gate".to_string()),
                kind: NodeKind::Control(if_region(
                    cel("x > 1"),
                    block(vec![tool_op(chosen_then, "chosen_then")]),
                    Some(block(vec![tool_op(chosen_else, "chosen_else")])),
                )),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        let m = plan.match_path("prime.gate").expect("the if's own node");
        let entry = m
            .entries
            .iter()
            .find(|e| matches!(e.kind, PlanEntryKind::If { .. }))
            .expect("an If entry");
        match &entry.kind {
            PlanEntryKind::If {
                named,
                condition,
                then_paths,
                else_paths,
            } => {
                assert!(named);
                assert_eq!(
                    condition,
                    &Some(ConditionInfo {
                        mode: ConditionMode::Cel,
                        text: "x > 1".to_string()
                    })
                );
                assert_eq!(then_paths, &["prime.gate.chosen_then".to_string()]);
                assert_eq!(else_paths, &["prime.gate.chosen_else".to_string()]);
            }
            other => panic!("expected an If entry, got {other:?}"),
        }
    }

    /// Issue #635: an unnamed `if` writes no node of its own, so its
    /// decision is recorded in `PlanTree::unnamed_if_decisions`
    /// instead, in document order, with both branches' own paths.
    #[test]
    fn an_unnamed_if_with_else_is_recorded_in_unnamed_if_decisions() {
        let root_path = EffectPath::root();
        let then_child = root_path.clone().push_name("then_branch");
        let else_child = root_path.clone().push_name("else_branch");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: root_path,
                name: None,
                kind: NodeKind::Control(if_region(
                    cel("true"),
                    block(vec![tool_op(then_child, "then_branch")]),
                    Some(block(vec![tool_op(else_child, "else_branch")])),
                )),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        let decisions = plan.unnamed_if_decisions();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].host_path, "prime");
        assert_eq!(
            decisions[0].then_paths,
            vec!["prime.then_branch".to_string()]
        );
        assert_eq!(
            decisions[0].else_paths,
            vec!["prime.else_branch".to_string()]
        );
        assert_eq!(
            decisions[0].condition,
            Some(ConditionInfo {
                mode: ConditionMode::Cel,
                text: "true".to_string()
            })
        );
    }

    /// An unnamed `if` with no `else` at all still gets a decision
    /// entry, with an empty `else_paths` -- never one entry missing
    /// outright, which would leave the Flow screen with nothing to
    /// anchor its `◆ if` row on.
    #[test]
    fn an_unnamed_if_with_no_else_records_an_empty_else_paths() {
        let root_path = EffectPath::root();
        let then_child = root_path.clone().push_name("then_branch");
        let root = Op {
            path: root_path.clone(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: root_path,
                name: None,
                kind: NodeKind::Control(if_region(
                    cel("true"),
                    block(vec![tool_op(then_child, "then_branch")]),
                    None,
                )),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        let decisions = plan.unnamed_if_decisions();
        assert_eq!(decisions.len(), 1);
        assert!(decisions[0].else_paths.is_empty());
    }

    /// An unnamed `if` directly under a tree `dynamic`'s own
    /// `Parallel` branches is reached through `walk_op`, never
    /// `walk_block`'s own transparent-if handling (issue #635) --
    /// `record_op_entry` is the one place both contexts funnel their
    /// `PlanEntryKind::If` through, so this still gets a decision
    /// entry.
    #[test]
    fn an_unnamed_if_directly_under_a_tree_dynamic_is_recorded() {
        let root_path = EffectPath::root();
        let fan_path = root_path.clone().push_name("fan");
        let a_path = fan_path.clone().push_name("a");
        let then_child = fan_path.clone().push_name("then_branch");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: fan_path.clone(),
                name: Some("fan".to_string()),
                kind: NodeKind::Control(Region::Parallel {
                    branches: vec![
                        tool_op(a_path, "a"),
                        Op {
                            path: fan_path,
                            name: None,
                            kind: NodeKind::Control(if_region(
                                cel("true"),
                                block(vec![tool_op(then_child, "then_branch")]),
                                None,
                            )),
                            on_error: OnError::Fail,
                            labels: None,
                            enabled: true,
                            resume_mode: electricity_bytecode::ResumeMode::Continue,
                            label: None,
                        },
                    ],
                    max_concurrency: None,
                    stop_on_error: false,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        let decisions = plan.unnamed_if_decisions();
        assert_eq!(decisions.len(), 1, "{decisions:?}");
        assert_eq!(decisions[0].host_path, "prime.fan");
        assert_eq!(
            decisions[0].then_paths,
            vec!["prime.fan.then_branch".to_string()]
        );
    }

    /// An unnamed loop directly under a tree `dynamic`'s own
    /// `Parallel` branches is reached through `walk_op`, never
    /// `walk_block`'s own transparent-loop handling (issue #650) --
    /// `record_op_entry` is the one place both contexts funnel their
    /// loop `PlanEntryKind` through, so its body paths are still
    /// recorded.
    #[test]
    fn an_unnamed_loop_directly_under_a_tree_dynamic_is_recorded() {
        let root_path = EffectPath::root();
        let fan_path = root_path.clone().push_name("fan");
        let a_path = fan_path.clone().push_name("a");
        let u_nap_path = fan_path.clone().push_name("u_nap");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: fan_path.clone(),
                name: Some("fan".to_string()),
                kind: NodeKind::Control(Region::Parallel {
                    branches: vec![
                        tool_op(a_path, "a"),
                        Op {
                            path: fan_path,
                            name: None,
                            kind: NodeKind::Control(Region::Loop {
                                name: None,
                                spec: LoopSpec::Each {
                                    in_path: "prime.items".to_string(),
                                    as_name: "item".to_string(),
                                    truncate: false,
                                },
                                body: Box::new(block(vec![tool_op(u_nap_path, "u_nap")])),
                                flow: electricity_bytecode::LoopFlow::Chain,
                                max_concurrency: None,
                                max_iterations: None,
                                min_iterations: 0,
                                collect: None,
                            }),
                            on_error: OnError::Fail,
                            labels: None,
                            enabled: true,
                            resume_mode: electricity_bytecode::ResumeMode::Continue,
                            label: None,
                        },
                    ],
                    max_concurrency: None,
                    stop_on_error: false,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        assert!(plan.is_unnamed_loop_body_path("prime.fan.u_nap"));
        assert!(!plan.is_unnamed_loop_body_path("prime.fan.a"));
    }

    /// An unnamed `if` directly inside a *named* loop's own pass body
    /// keeps the `iter_*` placeholder in its branches' own paths --
    /// resolving it against a real pass is the Flow model's own job
    /// (`PlanTree::match_path` already resolves `iter_*` for any
    /// other path), not this index's.
    #[test]
    fn an_unnamed_if_inside_a_named_loops_pass_keeps_the_iter_placeholder() {
        let root_path = EffectPath::root();
        let loop_path = root_path.clone().push_name("fan");
        let pass_path = loop_path.clone().push_pass(LoopId(0));
        let nap_path = pass_path.clone().push_name("nap");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: loop_path,
                name: Some("fan".to_string()),
                kind: NodeKind::Control(Region::Loop {
                    name: Some("fan".to_string()),
                    spec: LoopSpec::Each {
                        in_path: "prime.items".to_string(),
                        as_name: "item".to_string(),
                        truncate: false,
                    },
                    body: Box::new(block(vec![Op {
                        path: pass_path.clone(),
                        name: None,
                        kind: NodeKind::Control(if_region(
                            cel("true"),
                            block(vec![tool_op(nap_path, "nap")]),
                            None,
                        )),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    }])),
                    flow: electricity_bytecode::LoopFlow::Chain,
                    max_concurrency: None,
                    max_iterations: None,
                    min_iterations: 0,
                    collect: None,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        let decisions = plan.unnamed_if_decisions();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].host_path, "prime.fan.iter_*");
        assert_eq!(
            decisions[0].then_paths,
            vec!["prime.fan.iter_*.nap".to_string()]
        );
    }

    /// Only `iter_<digits>` is a pass segment: a step that is really
    /// named `iter_`, or `iter_x`, keeps its own name.
    #[test]
    fn normalize_pass_segments_needs_a_pass_number() {
        assert_eq!(
            normalize_pass_segments("prime.loop.iter_3.x"),
            "prime.loop.iter_*.x"
        );
        assert_eq!(normalize_pass_segments("prime.iter_.x"), "prime.iter_.x");
        assert_eq!(normalize_pass_segments("prime.iter_x"), "prime.iter_x");
    }

    /// An unnamed loop directly inside a *named* loop's own pass body
    /// is recorded with the `iter_*` placeholder, same as an unnamed
    /// `if` in the same spot -- a real row's own path carries the
    /// pass's concrete `iter_N` instead, so `is_unnamed_loop_body_path`
    /// must normalise it back before the lookup.
    #[test]
    fn an_unnamed_loop_inside_a_named_loops_pass_is_recognised_by_its_concrete_pass() {
        let root_path = EffectPath::root();
        let loop_path = root_path.clone().push_name("fan");
        let pass_path = loop_path.clone().push_pass(LoopId(0));
        let nap_path = pass_path.clone().push_name("nap");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: loop_path,
                name: Some("fan".to_string()),
                kind: NodeKind::Control(Region::Loop {
                    name: Some("fan".to_string()),
                    spec: LoopSpec::Each {
                        in_path: "prime.items".to_string(),
                        as_name: "item".to_string(),
                        truncate: false,
                    },
                    body: Box::new(block(vec![Op {
                        path: pass_path.clone(),
                        name: None,
                        kind: NodeKind::Control(Region::Loop {
                            name: None,
                            spec: LoopSpec::Each {
                                in_path: "prime.fan.sub".to_string(),
                                as_name: "s".to_string(),
                                truncate: false,
                            },
                            body: Box::new(block(vec![tool_op(nap_path, "nap")])),
                            flow: electricity_bytecode::LoopFlow::Chain,
                            max_concurrency: None,
                            max_iterations: None,
                            min_iterations: 0,
                            collect: None,
                        }),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    }])),
                    flow: electricity_bytecode::LoopFlow::Chain,
                    max_concurrency: None,
                    max_iterations: None,
                    min_iterations: 0,
                    collect: None,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        assert!(plan.is_unnamed_loop_body_path("prime.fan.iter_0.nap"));
        assert!(plan.is_unnamed_loop_body_path("prime.fan.iter_7.nap"));
        assert!(!plan.is_unnamed_loop_body_path("prime.fan.iter_0.other"));
    }

    /// Issue #945: a model-mode condition's own display text is its
    /// whole template on one line, one space between words.
    #[test]
    fn model_mode_condition_text_is_the_template_on_one_line() {
        let root_path = EffectPath::root();
        let if_path = root_path.clone().push_name("gate");
        let chosen = if_path.clone().push_name("chosen");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(block(vec![Op {
                path: if_path,
                name: Some("gate".to_string()),
                kind: NodeKind::Control(if_region(
                    electricity_bytecode::Condition::Model {
                        template: electricity_bytecode::TemplateText::new(
                            "is this  blocked?\n\n  second line\n",
                            false,
                            electricity_bytecode::Escape::None,
                        ),
                    },
                    block(vec![tool_op(chosen, "chosen")]),
                    None,
                )),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }])),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let plan = PlanTree::from_program(&program_with_root(root));
        let m = plan.match_path("prime.gate").expect("the if's own node");
        let entry = m
            .entries
            .iter()
            .find(|e| matches!(e.kind, PlanEntryKind::If { .. }))
            .expect("an If entry");
        match &entry.kind {
            PlanEntryKind::If { condition, .. } => {
                assert_eq!(
                    condition,
                    &Some(ConditionInfo {
                        mode: ConditionMode::Model,
                        text: "is this blocked? second line".to_string()
                    })
                );
            }
            other => panic!("expected an If entry, got {other:?}"),
        }
    }

    /// Issue #1000: a decision condition's own display text is its
    /// question, on one line as a model-mode template is.
    #[test]
    fn decision_condition_text_is_the_question_on_one_line() {
        let condition = electricity_bytecode::Condition::Decision(Box::new(
            electricity_bytecode::DecisionDef {
                model: "jev-latest".to_string(),
                question: electricity_bytecode::TemplateText::new(
                    "is this  blocked?\n\n  second line\n",
                    false,
                    electricity_bytecode::Escape::None,
                ),
                state: electricity_bytecode::ParamNode::Literal(electricity_value::Value::from(
                    "x",
                )),
                criteria: None,
                threshold: 0.7,
            },
        ));
        assert_eq!(
            condition_info(&condition),
            ConditionInfo {
                mode: ConditionMode::Decision,
                text: "is this blocked? second line".to_string()
            }
        );
    }

    /// Issue #864: the address drops the scheme, the
    /// userinfo before an `@` (a user name, or a user name and a
    /// password), the query string and the fragment -- only the
    /// host, the port when one is written, and the path survive.
    #[test]
    fn parse_http_address_drops_scheme_userinfo_query_and_fragment() {
        assert_eq!(
            parse_http_address(
                "https://alice:s3cret@api.example.com:8443/v1/decide?topic=roof#top"
            ),
            Some("api.example.com:8443/v1/decide".to_string())
        );
    }

    /// A password containing a `/` must not survive past it: the
    /// naive authority boundary (the first `/`, `?` or `#`) lands
    /// inside the userinfo itself, but the later `@` is still found.
    #[test]
    fn parse_http_address_drops_a_password_holding_a_slash() {
        assert_eq!(
            parse_http_address("https://bob:pa/ss@host/x"),
            Some("host/x".to_string())
        );
    }

    /// The same, for a password holding a `?`.
    #[test]
    fn parse_http_address_drops_a_password_holding_a_question_mark() {
        assert_eq!(
            parse_http_address("https://bob:pa?ss@host/x"),
            Some("host/x".to_string())
        );
    }

    /// The same, for a password holding a `#`.
    #[test]
    fn parse_http_address_drops_a_password_holding_a_hash() {
        assert_eq!(
            parse_http_address("https://bob:pa#ss@host/x"),
            Some("host/x".to_string())
        );
    }

    /// A user name with no password (no `:` at all) is still
    /// userinfo and is still dropped.
    #[test]
    fn parse_http_address_drops_a_user_name_with_no_password() {
        assert_eq!(
            parse_http_address("https://bob@host/x"),
            Some("host/x".to_string())
        );
    }

    /// An `@` with no userinfo at all -- no `:` before it anywhere,
    /// and the authority itself holds none -- is just text in the
    /// path, not a credential, and survives untouched.
    #[test]
    fn parse_http_address_keeps_an_at_sign_with_no_userinfo() {
        assert_eq!(
            parse_http_address("https://host/a@b"),
            Some("host/a@b".to_string())
        );
    }

    /// An IPv6 host keeps its brackets, the same way the URL itself
    /// writes them -- `host:port` would be ambiguous without them.
    #[test]
    fn parse_http_address_keeps_an_ipv6_hosts_own_brackets() {
        assert_eq!(
            parse_http_address("http://[::1]:8080/health"),
            Some("[::1]:8080/health".to_string())
        );
    }

    /// A URL with no path at all shows the host (and port) alone,
    /// never a synthesized trailing `/` the URL itself never wrote.
    #[test]
    fn parse_http_address_with_no_path_shows_the_host_alone() {
        assert_eq!(
            parse_http_address("http://api.example.com:9000"),
            Some("api.example.com:9000".to_string())
        );
    }

    /// `format_http_call`'s own method default, "as the engine
    /// does": `GET` when `method` is absent, upper-cased when given
    /// in any case.
    #[test]
    fn format_http_call_defaults_to_get_and_upper_cases_the_method() {
        assert_eq!(
            format_http_call(None, "http://host/items"),
            Some("GET host/items".to_string())
        );
        assert_eq!(
            format_http_call(Some("post"), "http://host/items"),
            Some("POST host/items".to_string())
        );
    }

    #[test]
    fn a_command_tool_shows_its_command_before_it_runs() {
        let doc = "effects:\n  - {name: log, type: tool, provider: git, params: {args: [log, -n, 5]}}\n  - {name: one, type: tool, provider: git, params: {args: [show, '{{input.commit}}']}}\n  - {name: some, type: tool, provider: git, params: {args: {from: input.args}}}\n  - {name: each, type: tool, provider: shell, params: {command: ls, args: ['{{input.folder}}']}}\n  - {name: status, type: tool, provider: git}\n  - {name: list, type: tool, provider: shell, params: {command: ls, args: [-la]}}\n  - {name: sign, type: tool, provider: gpg, params: {mode: sign, input: hi}}\n";
        let plan = plan_of_documents(&[("d.yml", doc)]);
        let command = |path: &str| {
            let found = plan.match_path(path).expect("a planned step");
            found.entries[0].tool_command.clone()
        };
        assert_eq!(command("prime.log").as_deref(), Some("git log -n 5"));
        assert_eq!(command("prime.list").as_deref(), Some("ls -la"));
        assert_eq!(command("prime.sign"), None);
        // An argument that only the run knows leaves the program alone.
        assert_eq!(command("prime.one").as_deref(), Some("git"));
        assert_eq!(command("prime.some").as_deref(), Some("git"));
        assert_eq!(command("prime.each").as_deref(), Some("ls"));
    }

    /// [`PlanEntry::http_call`]: a templated plan `url` is never set
    /// at all, matching [`PlanEntry::tool_command`]'s own rule for a
    /// templated shell command -- the Tape's own Waiting row for it
    /// reads `tool \u{b7} http` alone, the call never following.
    #[test]
    fn plan_entry_http_call_is_none_for_a_templated_url() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "osi-plan-test-http-call-{}-{call}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            "effects:\n  - name: decide\n    type: tool\n    provider: http\n    params:\n      url: \"{{ steps.pick.value }}\"\n",
        )
        .unwrap();
        let program = compile(&path, None, &indexmap::IndexMap::new()).expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        let plan = PlanTree::from_program(&program);
        let entry = plan
            .match_path("prime.decide")
            .and_then(|m| m.entries.first().cloned())
            .expect("the http tool's own plan entry");
        assert_eq!(entry.http_call, None);
    }

    /// [`PlanEntry::http_call`]: a plain-literal `url` and no
    /// `method` at all resolves before any run, `GET` filled in.
    #[test]
    fn plan_entry_http_call_is_some_for_a_literal_url_with_no_method() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "osi-plan-test-http-call-literal-{}-{call}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            "effects:\n  - name: decide\n    type: tool\n    provider: http\n    params:\n      url: \"http://api.example.com/v1/decide\"\n",
        )
        .unwrap();
        let program = compile(&path, None, &indexmap::IndexMap::new()).expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        let plan = PlanTree::from_program(&program);
        let entry = plan
            .match_path("prime.decide")
            .and_then(|m| m.entries.first().cloned())
            .expect("the http tool's own plan entry");
        assert_eq!(
            entry.http_call,
            Some("GET api.example.com/v1/decide".to_string())
        );
    }
}
