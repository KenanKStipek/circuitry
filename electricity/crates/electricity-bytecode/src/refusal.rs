//! A refusal walker over a compiled [`Program`] -- the first effect
//! path the VM cannot yet run, so the CLI can refuse it up front,
//! before any state is written, with the preview marker (issue #431's
//! "Refused before the run starts" list) instead of discovering
//! mid-run that nothing implements a `prompt`/`loop`/`use`/`reflector`
//! effect, a model-mode condition or `expect`, or a `tool` effect
//! naming an unsupported `provider:`. Every M1 effect type is now
//! supported (issue #539): [`Supported::current`] sets every flag
//! here `true`, so this walker's own tool-provider allow-list
//! ([`Supported::allows_provider`]) is the only check that can still
//! fire against an ordinary, hand-written document -- a `tool` effect
//! naming a provider outside the 13 native ones this build builds.
//! A document's own top-level `adapter:` is no longer refused by this
//! walker at all: real preflight (#448, #495/#497) checks it the way
//! `cof run` does instead (runtime-semantics.md §8.2);
//! `RefusalReason::DocumentAdapter` only fires under [`Supported::m0`]
//! now, kept for that golden test alone. `yield` and a document's own
//! `prompts:` map are both supported as of #448/#487; an unexpanded
//! `{{> name}}` partial reference is no longer a case this walker
//! ever checks for at all (`RefusalReason::PartialReference` is gone:
//! the run-time half of #406 removes the check from the walker
//! entirely rather than ever gating it behind a flag).
//!
//! **Capability-driven (issue #449, item 9).** [`Supported`] is one
//! flag per capability, plus the tool-provider allow-list, so each new
//! M1 effect type flips exactly one field of its own in one line (and,
//! for an effect type that can itself nest other effects --
//! `reflector`'s own `effects:`, an `if`'s own branches -- the walker
//! still recurses into it once that flag is `true`, so an unsupported
//! effect *inside* an otherwise-supported container is still found).
//! The walker's own body does not otherwise need to change again as
//! M1 effect types land: [`Supported::m0`] is the exact value M0 ran
//! with (every flag `false`), pinned by this module's own golden
//! tests below so no later change can silently widen what the walker
//! accepts without a reviewed, intentional flip. The one exception is
//! the tool-provider check itself (issue #511): it also consults
//! [`crate::plugin_names::PLUGIN_NAMES`] directly, not only
//! *supported*, to tell a cof plugin this build has no builder for yet
//! (still refused, with the preview marker) from a provider that is
//! not a cof plugin at all (never refused here -- it reaches the same
//! "Unknown plugin" failure `cof run` gives it, at the same point).
//! [`Supported::preflight`] is
//! one such flag, added by #451: a document naming a top-level
//! `adapter:` is refused while it's `false`, the same as every other
//! capability here, even though it stands in for a safety check this
//! walker runs instead of real preflight rather than a VM capability --
//! flipped only once real preflight (#448) lands for real.
//!
//! Walks the whole compiled tree in document order and stops at the
//! first node [`RefusalReason`] names -- not a list of every offending
//! node, matching the CLI's own "the first" framing (one refusal message
//! per run, same as every other check-failure surface in this
//! workspace).

use crate::op::{LeafKind, NodeKind, Op};
use crate::param::ParamNode;
use crate::path::EffectPath;
use crate::program::Program;
use crate::region::{Condition, ExpectCondition, LoopSpec, Region};
use electricity_value::Value;

/// The process-backed native providers (#448) -- they share one
/// capability flag ([`Supported::tools_process`]) rather than a flag
/// each, the way `supported_providers()` in `electricity` (lib)'s own
/// `src/lib.rs` used to be one shared slice that adding any of them
/// would otherwise have had to edit.
const TOOLS_PROCESS_PROVIDERS: &[&str] = &["shell", "awk", "imagemagick", "ffmpeg"];
/// The Python-stdlib-backed native providers (#448) -- pure Rust/
/// stdlib, no subprocess.
const TOOLS_STDLIB_PROVIDERS: &[&str] = &["fs", "env_vars", "hash", "uuid", "clock"];
/// The native `regex` provider (#448).
const TOOL_REGEX_PROVIDERS: &[&str] = &["regex"];
/// The native `http` provider (#448).
const TOOL_HTTP_PROVIDERS: &[&str] = &["http"];
/// The native `validate_yaml` provider (#448) -- #448's decision 3:
/// made a native tool (not refused behind the M2 plugin bridge like
/// every other plugin) because decomposition's own bundled planner
/// calls it. Its own flag, not folded into any of the four sets above
/// (PR #454): its effect type isn't process-, stdlib-, regex- or
/// HTTP-backed, so it would otherwise force a field onto this
/// already-final struct rather than reuse the flag already named for
/// it.
const TOOL_VALIDATE_YAML_PROVIDERS: &[&str] = &["validate_yaml"];
/// Issue #723's own native provider -- a `cel` tool effect, built
/// straight off the condition-evaluation CEL already wired for `if`/
/// `while`, so it gets its own flag the same way `validate_yaml`'s
/// own does (#448) rather than joining one of the four process/
/// stdlib/regex/http sets above.
const TOOL_CEL_PROVIDERS: &[&str] = &["cel"];
/// The `gh` provider (#722): a pass-through to the `gh` binary, built
/// on the same subprocess machinery as [`TOOLS_PROCESS_PROVIDERS`] but
/// with its own flag, since it was added after that set (#719).
const TOOL_GH_PROVIDERS: &[&str] = &["gh"];
/// The `systemone` provider (#724): `POST <base_url>/v1/systemone`,
/// built on the shared HTTP client ([`TOOL_HTTP_PROVIDERS`]'s own
/// stack) but with its own flag, since it was added after that set.
const TOOL_SYSTEMONE_PROVIDERS: &[&str] = &["systemone"];
/// The `service` provider (#721): starts, stops and reports on a
/// process the tool itself owns, built on its own record/lock rather
/// than any other provider's machinery.
const TOOL_SERVICE_PROVIDERS: &[&str] = &["service"];
/// The `agent` provider (#720): a headless `pi`/Claude Code session,
/// built on [`crate::plugin_names`]'s own shared `agent_cli` half (#520)
/// but with its own flag, since it was added after every set above.
const TOOL_AGENT_PROVIDERS: &[&str] = &["agent"];

/// Why [`first_unsupported`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefusalReason {
    /// A `prompt` effect (M1-G).
    Prompt,
    /// A `loop` effect, `each` or `while` (M1-H).
    Loop,
    /// A `use` effect (M1-I).
    Use,
    /// A `reflector` effect (M1-L1).
    Reflector,
    /// A `yield` effect (M1-P, the run-time half of #406).
    Yield,
    /// An `if`/`while` condition in `mode: model` -- the compiler's own
    /// default when a condition has no `mode:` at all (M1-G2).
    ModelCondition,
    /// A `tool`/`use` `expect:` in `mode: model` (M1-G2) -- a `prompt`
    /// effect has no `expect:` of its own at all.
    ModelExpect,
    /// The document declares a top-level `prompts:` map (M1-P).
    DeclaredPrompts,
    /// A `tool` effect's own `provider:` (normalized the same way
    /// `plugins/factory.py::build_plugin` does, `.strip().lower()`)
    /// isn't one this build can dispatch, but *is* a name Circuitry
    /// itself recognizes ([`crate::plugin_names::PLUGIN_NAMES`]) -- a
    /// cof plugin electricity doesn't run yet, like `web_fetch` or
    /// `mcp`. Never produced for a name that isn't a cof plugin at
    /// all: that case isn't refused by this walker (issue #511), so it
    /// reaches the same "Unknown plugin" failure `cof run` gives it,
    /// at the same point (preflight at the top level, ordinary
    /// dispatch inside a `use` child or a generated plan). The
    /// normalized name is carried here (not the raw, as-written text)
    /// so a caller that reports it in the refusal message shows the
    /// same spelling the lookup itself judged.
    UnsupportedToolProvider(String),
    /// The document's own top-level `adapter:` is a non-blank string,
    /// and [`Supported::preflight`] is `false` -- `cli/allowlist.py::
    /// walk_orchestration_refs`'s own `include_document_adapter` branch
    /// folds it into the set `preflight()` checks liveness for, and
    /// `cof run` runs preflight whenever a config is given
    /// (`cli/runtime_shim.py`, `req.config is not None`); M0-H ports
    /// none of that yet, so a document naming one is refused here
    /// instead of silently running without the check Python would have
    /// failed it on, until #448's run-wiring work ports preflight and
    /// flips [`Supported::preflight`] for the effect types that no
    /// longer need this stand-in. The adapter name is carried
    /// already `.strip()`'d, the same text `walk_orchestration_refs`
    /// itself adds to that set ([`electricity_value::pycompat::py_strip`]
    /// -- Python's exact `str.strip()` whitespace set, not
    /// `electricity-compiler::pipeline::is_python_strip_whitespace`'s
    /// own ASCII-only approximation; issue #449 added the shared,
    /// non-approximating version this now reuses instead of keeping
    /// its own copy).
    DocumentAdapter(String),
    /// This run's own effective config enables complexity
    /// *decomposition* (`electricity_config::DecompositionSettings::
    /// enabled`), and [`Supported::decomposition`] is `false` -- issue
    /// #516's own narrowing of what used to be this variant's job:
    /// #516 wires scoring and routing into `prompt` directly, so a
    /// config that only turns those two on now runs instead of
    /// refusing; only decomposition (#522's own job) still refuses up
    /// front with the preview marker. Not a [`Supported`] flag `first_unsupported` can
    /// read off *program* alone -- complexity settings come from the
    /// config/document `runtime:` merge, not the document's own
    /// compiled tree -- so the caller passes whether this run's own
    /// effective settings have decomposition on as [`first_unsupported`]'s
    /// own *decomposition_enabled* argument.
    DecompositionEnabled,
    /// A `prompt` effect's own attempt chain (its run default, or an
    /// explicit `provider:`/fallback token), discovered at dispatch
    /// time rather than by this static walker, named a Circuitry-known
    /// adapter (`electricity_vm::adapter_names::ADAPTER_NAMES`) this
    /// build has no builder for at all (issue #498). Never
    /// produced by [`first_unsupported`] itself -- `electricity_vm::
    /// exec::prompt::execute_prompt` constructs this directly, since
    /// deciding "unbuildable" needs the run's own
    /// `electricity_vm::adapter::AdapterRegistry`, which this crate has
    /// no dependency on. Carries the adapter name exactly as written
    /// (a `provider:` token's own spelling, never lower-cased).
    UnsupportedAdapter(String),
    /// A `tool` effect's `params` name a secret, `{secret: <name>}`
    /// (issue #598): `cof run` resolves it from `runtime.secrets` when the
    /// effect dispatches and keeps the value out of every record; this
    /// build resolves none.
    SecretReference,
    /// An `http` effect's `params` name `save_to` (issue #602): `cof run`
    /// writes the response body to that file as bytes; this build does not.
    HttpSaveTo,
}

/// The first effect path (and why) [`first_unsupported`] found the
/// VM cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub path: EffectPath,
    pub reason: RefusalReason,
}

/// One flag per capability [`first_unsupported`] can refuse, plus the
/// tool-provider allow-list (issue #449). Each field is named for the
/// effect type or provider set it gates; the walker's own body reads
/// every field exactly once and never needs another branch added to
/// it.
#[derive(Debug, Clone, Copy)]
pub struct Supported<'a> {
    /// Whether a `prompt` effect is supported.
    pub prompt: bool,
    /// Whether a `loop` effect is supported.
    pub loop_: bool,
    /// Whether a `use` effect is supported.
    pub use_: bool,
    /// Whether a `yield` effect is supported.
    pub yield_: bool,
    /// Whether a `reflector` effect is supported.
    pub reflector: bool,
    /// Whether a model-mode `if`/`while` condition is supported.
    pub model_condition: bool,
    /// Whether a model-mode `expect` is supported.
    pub model_expect: bool,
    /// Whether the document-level `prompts:` map `{{> name}}` expands
    /// is supported.
    pub declared_prompts: bool,
    /// Whether real preflight (#448, #495) has replaced this. Until
    /// then, a document naming a top-level `adapter:` is refused
    /// regardless of every other flag here, standing in for the
    /// preflight check M0-H never ran (#451).
    pub preflight: bool,
    /// Whether the process-backed providers (`shell`, `awk`,
    /// `imagemagick`, `ffmpeg` -- [`TOOLS_PROCESS_PROVIDERS`]) are
    /// supported (#448).
    pub tools_process: bool,
    /// Whether the Python-stdlib-backed providers (`fs`,
    /// `env_vars`, `hash`, `uuid`, `clock` -- [`TOOLS_STDLIB_PROVIDERS`])
    /// are supported (#448).
    pub tools_stdlib: bool,
    /// Whether `regex` ([`TOOL_REGEX_PROVIDERS`]) is supported (#448).
    pub tool_regex: bool,
    /// Whether `http` ([`TOOL_HTTP_PROVIDERS`]) is supported (#448).
    pub tool_http: bool,
    /// Whether `validate_yaml` ([`TOOL_VALIDATE_YAML_PROVIDERS`]) is
    /// supported (#448).
    pub tool_validate_yaml: bool,
    /// Issue #723: `cel` ([`TOOL_CEL_PROVIDERS`]).
    pub tool_cel: bool,
    /// Issue #722: `gh` ([`TOOL_GH_PROVIDERS`]).
    pub tool_gh: bool,
    /// Issue #724: `systemone` ([`TOOL_SYSTEMONE_PROVIDERS`]).
    pub tool_systemone: bool,
    /// Issue #721: `service` ([`TOOL_SERVICE_PROVIDERS`]).
    pub tool_service: bool,
    /// Issue #720: `agent` ([`TOOL_AGENT_PROVIDERS`]).
    pub tool_agent: bool,
    /// Whether scoring and routing are wired into `prompt` (#448,
    /// #516) -- read nowhere by the walker itself (nothing in a
    /// compiled [`Program`] says "this effect is scored"; that's
    /// driven by the run's own effective `runtime.complexity`,
    /// resolved outside this crate), kept purely as a record of when
    /// scoring/routing turned on. [`Supported::decomposition`] is the
    /// flag the walker actually reads, via [`RefusalReason::
    /// DecompositionEnabled`].
    pub complexity: bool,
    /// Whether this run's own effective config may enable complexity
    /// *decomposition* (#448) (`RefusalReason::DecompositionEnabled`)
    /// -- the narrowed successor to what [`Supported::complexity`]
    /// used to gate (issue #516 §4(b)).
    pub decomposition: bool,
    /// Issue #725: `runtime.secrets.<name>` and `{secret: <name>}`,
    /// resolved at dispatch, in an `http` effect's `params.headers` or a
    /// subprocess tool's host `runtime.plugins.<name>.env`. A reference
    /// anywhere else is a compile error regardless of this flag (the
    /// compiler's own placement check, not something this walker ever
    /// gates), so this flag only ever lowers [`RefusalReason::
    /// SecretReference`] for a well-placed one.
    pub secrets: bool,
    /// Issue #726: an `http` effect's `params.save_to` writes a 2xx body
    /// to a file as raw bytes.
    pub http_save_to: bool,
    /// Extra provider names accepted on top of `json` (always on) and
    /// the four capability flags above -- only ever non-empty for the
    /// `test-tools` cargo feature's own `sleep`/`fail`, which don't
    /// belong to any native provider set above (this field used to be
    /// the *entire* allow-list, `electricity` (lib)'s own
    /// `supported_providers()`, one shared slice that every provider
    /// set added here would otherwise have had to edit).
    pub providers: &'a [&'a str],
}

impl<'a> Supported<'a> {
    /// The exact capability set the M0-H VM ran with: every M1 effect
    /// type refused, every native-tool capability flag `false`, and
    /// *providers* naming only the extra provider names the caller's
    /// own [`electricity_tools::ToolRegistry`]/`build_plugin`
    /// combination actually dispatches on top of `json` (always on --
    /// just `"sleep"`/`"fail"` under the `test-tools` cargo feature,
    /// for M0) -- this module's own golden tests below pin that this
    /// walker refuses *exactly* what M0 refused, for this value.
    pub fn m0(providers: &'a [&'a str]) -> Self {
        Supported {
            prompt: false,
            loop_: false,
            use_: false,
            yield_: false,
            reflector: false,
            model_condition: false,
            model_expect: false,
            declared_prompts: false,
            preflight: false,
            tools_process: false,
            tools_stdlib: false,
            tool_regex: false,
            tool_http: false,
            tool_validate_yaml: false,
            tool_cel: false,
            tool_gh: false,
            tool_systemone: false,
            tool_service: false,
            tool_agent: false,
            complexity: false,
            decomposition: false,
            secrets: false,
            http_save_to: false,
            providers,
        }
    }

    /// This build's own actual capability set -- the one value
    /// `electricity` (lib)'s own run wiring passes to
    /// [`first_unsupported`] (PR #454: without
    /// a named function for "what this build can really run today",
    /// every new M1 effect type would otherwise flip its own flag in
    /// the same bare `Supported::m0(...)` call expression at that one
    /// call site, each PR's own diff colliding with every other one's).
    /// Each M1 effect type flips exactly one field here, in its own
    /// PR, never [`Supported::m0`] (pinned by this module's own golden
    /// tests to the exact M0 value forever) -- one field per line,
    /// with a comment of its own between each pair of flags naming the
    /// issue that flipped it, so two changes landing around the same
    /// time, each flipping a different flag, touch neither the same
    /// line nor an adjacent one -- a git merge of both one-line diffs
    /// can never conflict. *providers* is still only ever the
    /// `test-tools` feature's own extras; `tools_process`/
    /// `tools_stdlib`/`tool_regex`/`tool_http` replace what used to be
    /// `electricity` (lib)'s own `supported_providers()` -- one shared
    /// slice that every native provider set would otherwise have had
    /// to edit, each on the very same line. Identical to [`Supported::
    /// m0`]'s own value until the first M1 effect type landed.
    pub fn current(providers: &'a [&'a str]) -> Self {
        Supported {
            // issue #448, #498
            prompt: true,
            // issue #448
            loop_: true,
            // issue #448, #469
            use_: true,
            // issue #448, #487
            yield_: true,
            // issue #448, #506
            reflector: true,
            // issue #448, #513
            model_condition: true,
            // issue #448, #513
            model_expect: true,
            // issue #448, #487
            declared_prompts: true,
            // issue #448, #495
            preflight: true,
            // issue #448
            tools_process: true,
            // issue #460
            tools_stdlib: true,
            // issue #448, #479
            tool_regex: true,
            // issue #448, #485
            tool_http: true,
            // issue #448, #521
            tool_validate_yaml: true,
            // issue #723
            tool_cel: true,
            // issue #722
            tool_gh: true,
            // issue #724
            tool_systemone: true,
            // issue #721
            tool_service: true,
            // issue #720
            tool_agent: true,
            // issue #448, #516
            complexity: true,
            // issue #448, #522
            decomposition: true,
            // issue #725
            secrets: true,
            // issue #726
            http_save_to: true,
            // issue #682: the size trigger for decomposition
            providers,
        }
    }

    /// Whether a `tool` effect's own normalized `provider:` is one
    /// this build can actually dispatch: `json` (always), one of
    /// *providers* (the `test-tools` feature's own extras), or a name
    /// in one of the five native-tool sets whose own capability flag
    /// is set.
    fn allows_provider(&self, name: &str) -> bool {
        name == "json"
            || self.providers.contains(&name)
            || (self.tools_process && TOOLS_PROCESS_PROVIDERS.contains(&name))
            || (self.tools_stdlib && TOOLS_STDLIB_PROVIDERS.contains(&name))
            || (self.tool_regex && TOOL_REGEX_PROVIDERS.contains(&name))
            || (self.tool_http && TOOL_HTTP_PROVIDERS.contains(&name))
            || (self.tool_validate_yaml && TOOL_VALIDATE_YAML_PROVIDERS.contains(&name))
            || (self.tool_cel && TOOL_CEL_PROVIDERS.contains(&name))
            || (self.tool_gh && TOOL_GH_PROVIDERS.contains(&name))
            || (self.tool_systemone && TOOL_SYSTEMONE_PROVIDERS.contains(&name))
            || (self.tool_service && TOOL_SERVICE_PROVIDERS.contains(&name))
            || (self.tool_agent && TOOL_AGENT_PROVIDERS.contains(&name))
    }
}

/// Walks *program* in document order, returning the first [`Refusal`],
/// or `None` once every effect path is one the VM can actually run
/// under *supported*. *decomposition_enabled* is this run's own
/// effective config's `DecompositionSettings::enabled` (issue #516
/// §4(b)'s own narrowing of what used to be `ComplexitySettings::
/// enabled()`) -- not a
/// property of *program* itself, so the caller resolves it first and
/// passes it in, the same way it already resolves everything else
/// `RunContext` carries before this walker ever runs.
pub fn first_unsupported(
    program: &Program,
    decomposition_enabled: bool,
    supported: &Supported<'_>,
) -> Option<Refusal> {
    if decomposition_enabled && !supported.decomposition {
        return Some(Refusal {
            path: EffectPath::root(),
            reason: RefusalReason::DecompositionEnabled,
        });
    }
    if !supported.declared_prompts && !program.prompts.is_empty() {
        return Some(Refusal {
            path: EffectPath::root(),
            reason: RefusalReason::DeclaredPrompts,
        });
    }
    if !supported.preflight {
        if let Some(adapter) = &program.adapter {
            let stripped = electricity_value::pycompat::py_strip(adapter);
            if !stripped.is_empty() {
                return Some(Refusal {
                    path: EffectPath::root(),
                    reason: RefusalReason::DocumentAdapter(stripped.to_string()),
                });
            }
        }
    }
    walk_op(&program.root, supported)
}

/// A disabled subtree (`op.enabled == false`, only ever set by a
/// profile's own per-effect `enabled: false` -- `electricity_compiler::
/// overrides::apply_effect_overrides`, issue #518) never
/// executes, so it can't need a capability this build doesn't have:
/// never refused, regardless of what it contains.
fn walk_op(op: &Op, supported: &Supported<'_>) -> Option<Refusal> {
    if !op.enabled {
        return None;
    }
    match &op.kind {
        NodeKind::Leaf(leaf) => walk_leaf(&op.path, leaf, supported),
        NodeKind::Control(region) => walk_region(&op.path, region, supported),
    }
}

fn refusal(path: &EffectPath, reason: RefusalReason) -> Option<Refusal> {
    Some(Refusal {
        path: path.clone(),
        reason,
    })
}

fn walk_leaf(path: &EffectPath, leaf: &LeafKind, supported: &Supported<'_>) -> Option<Refusal> {
    match leaf {
        LeafKind::Prompt(_prompt_op) => {
            if !supported.prompt {
                return refusal(path, RefusalReason::Prompt);
            }
            None
        }
        LeafKind::Use(use_op) => {
            if !supported.use_ {
                return refusal(path, RefusalReason::Use);
            }
            // Same `expect: {mode: model, ...}` check as `LeafKind::
            // Tool` below: this walker never read `UseOp::expect` at
            // all, so a `use` effect with a model-mode `expect:` was
            // wrongly accepted the moment `use_` turned on, before
            // `model_expect` had its own flag flipped.
            if !supported.model_expect
                && matches!(&use_op.expect, Some(ExpectCondition::Model { .. }))
            {
                return refusal(path, RefusalReason::ModelExpect);
            }
            None
        }
        LeafKind::Reflector(reflector) => {
            if supported.reflector {
                walk_region(path, &reflector.inner, supported)
            } else {
                refusal(path, RefusalReason::Reflector)
            }
        }
        LeafKind::Yield(_) => {
            if supported.yield_ {
                None
            } else {
                refusal(path, RefusalReason::Yield)
            }
        }
        // A report never calls a model and has no capability of its own
        // to gate (#605) -- always supported, no flag needed.
        LeafKind::Report(_) => None,
        LeafKind::Tool(tool) => {
            if !supported.model_expect
                && matches!(&tool.expect, Some(ExpectCondition::Model { .. }))
            {
                return refusal(path, RefusalReason::ModelExpect);
            }
            // `plugins/factory.py::build_plugin`'s own normalization,
            // applied here too so a provider written ` JSON ` is
            // accepted the same way `cof run` would accept it, and so
            // the refusal carries the same name a caller's own registry
            // lookup would miss on.
            let normalized_provider =
                electricity_value::pycompat::py_strip(&tool.provider).to_lowercase();
            // Issue #511: a provider this build can't dispatch is only
            // ever refused here when it names a plugin Circuitry itself
            // knows (`crate::plugin_names::PLUGIN_NAMES`) -- a cof
            // plugin electricity doesn't run yet, like `web_fetch` or
            // `mcp`. A name that isn't a cof plugin at all isn't
            // refused by this walker: it falls through to the same
            // check `cof run` fails it on, at the same point
            // (`electricity_tools::build_plugin`'s own "Unknown plugin"
            // error, reached through preflight at the top level or
            // ordinary dispatch inside a `use` child/generated plan),
            // never the preview marker.
            if !supported.allows_provider(&normalized_provider)
                && crate::plugin_names::PLUGIN_NAMES.contains(&normalized_provider.as_str())
            {
                return refusal(
                    path,
                    RefusalReason::UnsupportedToolProvider(normalized_provider),
                );
            }
            if !supported.secrets && names_a_secret(&tool.params, normalized_provider == "http") {
                return refusal(path, RefusalReason::SecretReference);
            }
            if !supported.http_save_to
                && normalized_provider == "http"
                && names_save_to(&tool.params)
            {
                return refusal(path, RefusalReason::HttpSaveTo);
            }
            None
        }
    }
}

/// Whether an `http` effect's *params* have a `save_to` key (issue #602),
/// whatever its value.
fn names_save_to(params: &ParamNode) -> bool {
    let key = Value::Str("save_to".to_string());
    match params {
        ParamNode::Map(map) => map.contains_key(&key),
        ParamNode::Literal(Value::Dict(dict)) => dict.contains_key(&key),
        _ => false,
    }
}

/// Whether *params* name a secret (issue #598), placed where it is
/// allowed or not, by `cof check`'s own rule (`secrets.is_secret_ref`): a
/// mapping whose keys are `secret` plus, optionally, `prefix`, with a
/// string `secret`, the same rule as a `{from:}` leaf's. Any other mapping
/// (a `json` body with a `secret` property, say) is literal data. Only a
/// value of an `http` effect's `params.headers` counts with any `secret`
/// key, as `cof check` reads it there.
fn names_a_secret(params: &ParamNode, is_http: bool) -> bool {
    fn is_key(key: &Value, name: &str) -> bool {
        matches!(key, Value::Str(text) if text == name)
    }
    fn keys_are_a_reference<'a>(mut keys: impl Iterator<Item = &'a Value>) -> bool {
        keys.all(|key| is_key(key, "secret") || is_key(key, "prefix"))
    }
    fn value_names_a_secret(value: &Value) -> bool {
        match value {
            Value::Dict(dict) => {
                let secret = Value::Str("secret".to_string());
                (keys_are_a_reference(dict.keys())
                    && matches!(dict.get(&secret), Some(Value::Str(_))))
                    || dict.values().any(value_names_a_secret)
            }
            Value::List(items) => items.iter().any(value_names_a_secret),
            _ => false,
        }
    }
    fn node_names_a_secret(node: &ParamNode) -> bool {
        match node {
            ParamNode::Map(map) => {
                let secret = Value::Str("secret".to_string());
                (keys_are_a_reference(map.keys())
                    && matches!(
                        map.get(&secret),
                        Some(ParamNode::Literal(Value::Str(_)) | ParamNode::Template(_))
                    ))
                    || map.values().any(node_names_a_secret)
            }
            ParamNode::List(items) => items.iter().any(node_names_a_secret),
            ParamNode::Literal(value) => value_names_a_secret(value),
            ParamNode::From { .. } | ParamNode::Template(_) => false,
        }
    }
    fn value_has_secret_key(value: &Value) -> bool {
        matches!(value, Value::Dict(dict) if dict.contains_key(&Value::Str("secret".to_string())))
    }
    let headers = match params {
        ParamNode::Map(map) if is_http => map.get(&Value::Str("headers".to_string())),
        _ => None,
    };
    let header_has_secret_key = match headers {
        Some(ParamNode::Map(headers)) => headers.values().any(|value| match value {
            ParamNode::Map(map) => map.contains_key(&Value::Str("secret".to_string())),
            ParamNode::Literal(value) => value_has_secret_key(value),
            _ => false,
        }),
        Some(ParamNode::Literal(Value::Dict(headers))) => {
            headers.values().any(value_has_secret_key)
        }
        _ => false,
    };
    header_has_secret_key || node_names_a_secret(params)
}

/// An `if`'s or `while`'s own condition. A `mode: decision` one is
/// refused exactly when the tool it asks through is (issue #1000).
fn refused_condition(
    path: &EffectPath,
    cond: &Condition,
    supported: &Supported<'_>,
) -> Option<Refusal> {
    if !supported.model_condition && matches!(cond, Condition::Model { .. }) {
        return refusal(path, RefusalReason::ModelCondition);
    }
    let tool = cond.tool()?;
    if supported.allows_provider(tool) {
        return None;
    }
    refusal(
        path,
        RefusalReason::UnsupportedToolProvider(tool.to_string()),
    )
}

fn walk_region(path: &EffectPath, region: &Region, supported: &Supported<'_>) -> Option<Refusal> {
    match region {
        Region::Block { ops, .. } => ops.iter().find_map(|op| walk_op(op, supported)),
        Region::Parallel { branches, .. } => branches.iter().find_map(|op| walk_op(op, supported)),
        Region::TryFinally { body, finally } => {
            walk_region(path, body, supported).or_else(|| walk_region(path, finally, supported))
        }
        Region::If {
            cond, then_, else_, ..
        } => {
            if let Some(refused) = refused_condition(path, cond, supported) {
                return Some(refused);
            }
            walk_region(path, then_, supported).or_else(|| {
                else_
                    .as_ref()
                    .and_then(|region| walk_region(path, region, supported))
            })
        }
        Region::Loop { spec, body, .. } => {
            if !supported.loop_ {
                // A `loop` is refused outright regardless of its own
                // body or `while:` condition's mode, not a narrower
                // per-field gap this walker's `{{>`/model-mode checks
                // would otherwise also catch inside it.
                return refusal(path, RefusalReason::Loop);
            }
            // Once `loop_` is on, a `while:` condition in `mode: model`
            // needs the same `model_condition` check `Region::If`'s
            // own `cond` gets above -- this walker never read
            // `LoopSpec::While`'s own `Condition` at all, so it was
            // wrongly accepted the moment `loop_` turned on, before
            // `model_condition` had its own flag flipped.
            if let LoopSpec::While(cond) = spec {
                if let Some(refused) = refused_condition(path, cond, supported) {
                    return Some(refused);
                }
            }
            walk_region(path, body, supported)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{PromptContent, PromptOp, PromptType, ResumeMode, RetryPolicy, ToolOp};
    use crate::op::OnError;
    use crate::template::{Escape, TemplateText};
    use indexmap::IndexMap;
    use std::collections::BTreeSet;

    /// M0's own allow-list -- every golden test below runs against
    /// this, pinning that [`first_unsupported`] refuses *exactly* what
    /// the M0-H VM refused.
    fn m0() -> Supported<'static> {
        Supported::m0(&["json"])
    }

    #[test]
    fn supported_current_preflight_is_true() {
        // Issue #495's own acceptance criterion: asserted directly,
        // not merely via the field-for-field comparison below.
        assert!(Supported::current(&["json"]).preflight);
    }

    #[test]
    fn current_matches_m0_until_the_first_m1_lane_lands() {
        // `Supported::current` is the single
        // place every M1 effect type flips its own flag, never
        // `Supported::m0` (pinned forever to the exact M0 value by the
        // golden tests below) -- now that process tools (#459), stdlib
        // tools (#460) and loop support (#448, #461) have landed,
        // `current` and `m0` diverge on
        // `tools_process`/`tools_stdlib`/`loop_`; every other field
        // must still agree field for field. `current.loop_` asserts
        // `true` directly instead of comparing against `m0.loop_`,
        // which stays pinned to `false` forever.
        let current = Supported::current(&["json"]);
        let m0 = Supported::m0(&["json"]);
        // #448, #498: `prompt` is `true` now -- asserted directly
        // rather than against `m0.prompt` (always `false`), the one
        // field that change flips.
        assert!(current.prompt);
        assert!(!m0.prompt);
        assert!(current.loop_);
        assert!(!m0.loop_);
        // #448, #469: `use_` is `true` now -- asserted directly rather
        // than against `m0.use_` (always `false`), the one field that
        // change flips.
        assert!(current.use_);
        // #448, #487: `yield_`/`declared_prompts` are `true` now --
        // asserted directly rather than against `m0.yield_`/
        // `m0.declared_prompts` (always `false`), the two fields that
        // change flips. No other field changes.
        assert!(current.yield_);
        assert!(!m0.yield_);
        // #448, #506: `reflector` is `true` now -- asserted directly
        // rather than against `m0.reflector` (always `false`), the
        // one field that change flips.
        assert!(current.reflector);
        // #448, #513: `model_condition`/`model_expect` are `true` now
        // -- asserted directly rather than against
        // `m0.model_condition`/`m0.model_expect` (always `false`), the
        // two fields that change flips.
        assert!(current.model_condition);
        assert!(!m0.model_condition);
        assert!(current.model_expect);
        assert!(!m0.model_expect);
        assert!(current.declared_prompts);
        assert!(!m0.declared_prompts);
        // #448, #495: `preflight` is `true` now -- asserted directly
        // rather than against `m0.preflight` (always `false`), the one
        // field that change flips.
        assert!(current.preflight);
        assert!(!m0.preflight);
        assert!(current.tools_process);
        assert!(current.tools_stdlib);
        // #448, #479: `tool_regex` is `true` now -- asserted directly
        // rather than against `m0.tool_regex` (always `false`), the
        // one field that change flipped.
        assert!(current.tool_regex);
        // #448, #485: `tool_http` is `true` now -- asserted directly
        // rather than against `m0.tool_http` (always `false`), the one
        // field that change flips.
        assert!(current.tool_http);
        // #448, #521 -- `m0.tool_validate_yaml` is always `false`, so
        // this asserts directly rather than against it, the same
        // convention as `tool_http` above.
        assert!(current.tool_validate_yaml);
        // issue #722: `tool_gh` is `true` now -- asserted directly
        // rather than against `m0.tool_gh` (always `false`), the one
        // field this change flips.
        assert!(current.tool_gh);
        assert!(!m0.tool_gh);
        // issue #721: `tool_service` is `true` now -- asserted directly
        // rather than against `m0.tool_service` (always `false`), the
        // one field this change flips.
        assert!(current.tool_service);
        assert!(!m0.tool_service);
        // #448, #516: `complexity` is `true` now -- asserted directly
        // rather than against `m0.complexity` (always `false`), the
        // one field that change flips.
        assert!(current.complexity);
        assert!(!m0.complexity);
        // #448, #522: `decomposition` is `true` now -- asserted
        // directly rather than against `m0.decomposition` (always
        // `false`), the one field that change flips.
        assert!(current.decomposition);
        assert!(!m0.decomposition);
    }

    fn tool_op(params: ParamNode) -> ToolOp {
        ToolOp {
            provider: "json".to_string(),
            params,
            params_json: None,
            prompt: None,
            model: None,
            timeout_ms: None,
            retries: RetryPolicy::default(),
            expect: None,
            description: None,
            group: None,
            secret_headers: IndexMap::new(),
            prompt_file: None,
            limited: false,
            confine_to: None,
        }
    }

    fn leaf_op(path: EffectPath, kind: LeafKind) -> Op {
        Op {
            path,
            name: Some("n".to_string()),
            kind: NodeKind::Leaf(Box::new(kind)),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        }
    }

    fn root_block(ops: Vec<Op>) -> Op {
        Op {
            path: EffectPath::root(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops,
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        }
    }

    /// A `dynamic` (chain-flow, like [`root_block`], but *not* the
    /// document root) nested as a sibling in some other region's own
    /// `ops`/`body` -- a non-overlay `Block` named *name*, same as the
    /// root but reachable only by [`walk_region`] actually recursing
    /// into a child `Op`'s own `Control` region.
    fn nested_dynamic(name: &str, path: EffectPath, ops: Vec<Op>) -> Op {
        Op {
            path,
            name: Some(name.to_string()),
            kind: NodeKind::Control(Region::Block {
                ops,
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        }
    }

    /// An unsupported `use` leaf at *path* -- the shortest effect
    /// [`first_unsupported`] refuses, used throughout this module's own
    /// tests as a plain "something the walker must still find here"
    /// marker.
    fn use_leaf(path: EffectPath) -> Op {
        leaf_op(
            path,
            LeafKind::Use(crate::effects::UseOp {
                resume_mode: crate::ResumeMode::Continue,
                parent_trusted: false,
                source: crate::effects::UseSource::Path("child.yml".to_string()),
                inputs: None,
                outputs: None,
                validate: true,
                retries: RetryPolicy::default(),
                expect: None,
                description: None,
                allow_tools: std::collections::BTreeSet::new(),
                force_generated: false,
                generating_effect_path_override: None,
            }),
        )
    }

    fn program_with_root(root: Op) -> Program {
        Program {
            root,
            prompts: IndexMap::new(),
            effect_names: BTreeSet::new(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        }
    }

    #[test]
    fn a_plain_tool_chain_is_fully_supported() {
        let tool_path = EffectPath::root().push_name("fetch");
        let tool = leaf_op(
            tool_path,
            LeafKind::Tool(tool_op(ParamNode::Map(IndexMap::new()))),
        );
        let program = program_with_root(root_block(vec![tool]));
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    fn tool_op_with_provider(provider: &str, params: ParamNode) -> ToolOp {
        ToolOp {
            provider: provider.to_string(),
            ..tool_op(params)
        }
    }

    #[test]
    fn a_shell_provider_is_refused() {
        let tool_path = EffectPath::root().push_name("run");
        let tool = leaf_op(
            tool_path.clone(),
            LeafKind::Tool(tool_op_with_provider(
                "shell",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("shell".to_string())
        );
        assert_eq!(refusal.path, tool_path);
    }

    #[test]
    fn a_shell_provider_is_accepted_once_tools_process_is_set() {
        // `shell`/`awk`/`imagemagick`/`ffmpeg` share the
        // `tools_process` flag, not an individual entry in `providers`.
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider(
                "shell",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tools_process: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn awk_imagemagick_and_ffmpeg_are_all_accepted_once_tools_process_is_set() {
        let supported = Supported {
            tools_process: true,
            ..m0()
        };
        for provider in ["awk", "imagemagick", "ffmpeg"] {
            let tool = leaf_op(
                EffectPath::root().push_name("run"),
                LeafKind::Tool(tool_op_with_provider(
                    provider,
                    ParamNode::Map(IndexMap::new()),
                )),
            );
            let program = program_with_root(root_block(vec![tool]));
            assert!(
                first_unsupported(&program, false, &supported).is_none(),
                "{provider} should be accepted once tools_process is set"
            );
        }
    }

    #[test]
    fn tools_process_providers_are_still_refused_while_the_flag_is_off() {
        for provider in ["shell", "awk", "imagemagick", "ffmpeg"] {
            let tool = leaf_op(
                EffectPath::root().push_name("run"),
                LeafKind::Tool(tool_op_with_provider(
                    provider,
                    ParamNode::Map(IndexMap::new()),
                )),
            );
            let program = program_with_root(root_block(vec![tool]));
            let refusal = first_unsupported(&program, false, &m0()).unwrap();
            assert_eq!(
                refusal.reason,
                RefusalReason::UnsupportedToolProvider(provider.to_string())
            );
        }
    }

    #[test]
    fn a_gh_provider_is_refused_while_tool_gh_is_off() {
        let tool_path = EffectPath::root().push_name("run");
        let tool = leaf_op(
            tool_path.clone(),
            LeafKind::Tool(tool_op_with_provider("gh", ParamNode::Map(IndexMap::new()))),
        );
        let program = program_with_root(root_block(vec![tool]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("gh".to_string())
        );
        assert_eq!(refusal.path, tool_path);
    }

    #[test]
    fn a_gh_provider_is_accepted_once_tool_gh_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider("gh", ParamNode::Map(IndexMap::new()))),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tool_gh: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn a_provider_that_is_not_a_cof_plugin_at_all_is_never_refused_by_the_walker() {
        // Issue #511: `nonexistent_tool` is in nobody's registry --
        // `cof run` fails this at preflight/dispatch with "Unknown
        // plugin", never with the preview marker, so the walker must
        // not refuse it either; the caller falls through to that same
        // real check.
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider(
                "nonexistent_tool",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    #[test]
    fn a_cof_plugin_this_build_cannot_dispatch_is_still_refused_with_the_preview_marker() {
        // `web_fetch` and `mcp` are both in Circuitry's own registry
        // (`crate::plugin_names::PLUGIN_NAMES`) but this build has no
        // builder for either -- unlike `nonexistent_tool` above, these keep the
        // preview refusal (issue #511's own "keep the preview refusal"
        // half).
        for provider in ["web_fetch", "mcp"] {
            let tool = leaf_op(
                EffectPath::root().push_name("run"),
                LeafKind::Tool(tool_op_with_provider(
                    provider,
                    ParamNode::Map(IndexMap::new()),
                )),
            );
            let program = program_with_root(root_block(vec![tool]));
            let refusal = first_unsupported(&program, false, &m0()).unwrap();
            assert_eq!(
                refusal.reason,
                RefusalReason::UnsupportedToolProvider(provider.to_string())
            );
        }
    }

    #[test]
    fn systemone_is_a_known_cof_plugin_and_is_refused_with_the_preview_marker_while_off() {
        // `systemone` (issue #724) is in `PLUGIN_NAMES` (so it is not
        // mistaken for an unknown name) and still refused under the exact
        // M0 capability set.
        assert!(crate::plugin_names::PLUGIN_NAMES.contains(&"systemone"));
        let tool = leaf_op(
            EffectPath::root().push_name("decide"),
            LeafKind::Tool(tool_op_with_provider(
                "systemone",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("systemone".to_string())
        );
        let text = crate::refusal_text::format_refusal(&refusal);
        assert!(text.contains(crate::refusal_text::PREVIEW_MARKER));
        assert!(text.contains("systemone"));
    }

    #[test]
    fn a_systemone_provider_is_accepted_once_tool_systemone_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("decide"),
            LeafKind::Tool(tool_op_with_provider(
                "systemone",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tool_systemone: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn service_is_a_known_cof_plugin_and_is_refused_with_the_preview_marker_while_off() {
        // `service` (issue #721) is in `PLUGIN_NAMES` (so it is not
        // mistaken for an unknown name) and still refused under the exact
        // M0 capability set.
        assert!(crate::plugin_names::PLUGIN_NAMES.contains(&"service"));
        let tool = leaf_op(
            EffectPath::root().push_name("start_web"),
            LeafKind::Tool(tool_op_with_provider(
                "service",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("service".to_string())
        );
        let text = crate::refusal_text::format_refusal(&refusal);
        assert!(text.contains(crate::refusal_text::PREVIEW_MARKER));
        assert!(text.contains("service"));
    }

    #[test]
    fn a_service_provider_is_accepted_once_tool_service_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("start_web"),
            LeafKind::Tool(tool_op_with_provider(
                "service",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tool_service: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn an_http_effect_with_save_to_is_refused_with_the_preview_marker() {
        // Issue #602: `cof run` writes the body to a file; this build does not.
        let with_http = Supported::m0(&["json", "http"]);
        let mut params = IndexMap::new();
        params.insert(
            Value::Str("url".to_string()),
            ParamNode::Literal(Value::Str("https://example.com/a.png".to_string())),
        );
        params.insert(
            Value::Str("save_to".to_string()),
            ParamNode::From {
                path: "input.name".to_string(),
                default: None,
                as_json: false,
            },
        );
        let tool = leaf_op(
            EffectPath::root().push_name("download"),
            LeafKind::Tool(tool_op_with_provider("http", ParamNode::Map(params))),
        );
        let refusal = first_unsupported(
            &program_with_root(root_block(vec![tool])),
            false,
            &with_http,
        )
        .unwrap();
        assert_eq!(refusal.reason, RefusalReason::HttpSaveTo);
        let text = crate::refusal_text::format_refusal(&refusal);
        assert!(text.contains(crate::refusal_text::PREVIEW_MARKER));
        assert!(text.contains("prime.download is an http effect with save_to"));

        let mut literal = electricity_value::Dict::new();
        literal.insert(
            Value::Str("save_to".to_string()),
            Value::Str("a.png".to_string()),
        );
        let tool = leaf_op(
            EffectPath::root().push_name("download"),
            LeafKind::Tool(tool_op_with_provider(
                "http",
                ParamNode::Literal(Value::Dict(literal.clone())),
            )),
        );
        assert_eq!(
            first_unsupported(
                &program_with_root(root_block(vec![tool])),
                false,
                &with_http
            )
            .map(|r| r.reason),
            Some(RefusalReason::HttpSaveTo)
        );
        // Another tool's `save_to` is its own business.
        let tool = leaf_op(
            EffectPath::root().push_name("other"),
            LeafKind::Tool(tool_op_with_provider(
                "json",
                ParamNode::Literal(Value::Dict(literal)),
            )),
        );
        assert_eq!(
            first_unsupported(
                &program_with_root(root_block(vec![tool])),
                false,
                &with_http
            ),
            None
        );
    }

    #[test]
    fn an_http_effect_with_save_to_is_accepted_once_http_save_to_is_set() {
        // Issue #726: once this build writes the body to a file, the
        // same document the first test above refused runs unrefused.
        let mut with_save_to = Supported::m0(&["json", "http"]);
        with_save_to.http_save_to = true;
        let mut params = IndexMap::new();
        params.insert(
            Value::Str("url".to_string()),
            ParamNode::Literal(Value::Str("https://example.com/a.png".to_string())),
        );
        params.insert(
            Value::Str("save_to".to_string()),
            ParamNode::From {
                path: "input.name".to_string(),
                default: None,
                as_json: false,
            },
        );
        let tool = leaf_op(
            EffectPath::root().push_name("download"),
            LeafKind::Tool(tool_op_with_provider("http", ParamNode::Map(params))),
        );
        assert_eq!(
            first_unsupported(
                &program_with_root(root_block(vec![tool])),
                false,
                &with_save_to
            ),
            None
        );
    }

    #[test]
    fn a_tool_whose_params_name_a_secret_is_refused_with_the_preview_marker() {
        // Issue #598: `{secret: <name>}` in an `http` header, or anywhere
        // else in a tool's params (`cof check` rejects that placement).
        let secret = |inner: ParamNode| {
            let mut headers = IndexMap::new();
            headers.insert(Value::Str("Authorization".to_string()), inner);
            let mut params = IndexMap::new();
            params.insert(Value::Str("headers".to_string()), ParamNode::Map(headers));
            ParamNode::Map(params)
        };
        let mut reference = IndexMap::new();
        reference.insert(
            Value::Str("secret".to_string()),
            ParamNode::Literal(Value::Str("api".to_string())),
        );
        let mut literal = electricity_value::Dict::new();
        literal.insert(
            Value::Str("secret".to_string()),
            Value::Str("api".to_string()),
        );
        let with_http = Supported::m0(&["json", "http"]);
        for params in [
            secret(ParamNode::Map(reference)),
            secret(ParamNode::List(vec![ParamNode::Literal(Value::Dict(
                literal,
            ))])),
        ] {
            let tool = leaf_op(
                EffectPath::root().push_name("call"),
                LeafKind::Tool(tool_op_with_provider("http", params)),
            );
            let program = program_with_root(root_block(vec![tool]));
            let refusal = first_unsupported(&program, false, &with_http).unwrap();
            assert_eq!(refusal.reason, RefusalReason::SecretReference);
            let text = crate::refusal_text::format_refusal(&refusal);
            assert!(text.contains(crate::refusal_text::PREVIEW_MARKER));
            assert!(text.contains("prime.call is a tool effect whose params name a secret"));
        }
        let plain = leaf_op(
            EffectPath::root().push_name("call"),
            LeafKind::Tool(tool_op_with_provider(
                "http",
                secret(ParamNode::Literal(Value::Str("Bearer x".to_string()))),
            )),
        );
        assert_eq!(
            first_unsupported(
                &program_with_root(root_block(vec![plain])),
                false,
                &with_http
            ),
            None
        );
    }

    #[test]
    fn a_well_placed_secret_header_is_accepted_once_secrets_is_set() {
        // Issue #725: a `{secret: ...}` in an `http` header runs once
        // this build resolves it -- the compiler's own placement check
        // (not this walker) is what still refuses a misplaced one.
        let mut headers = IndexMap::new();
        headers.insert(
            Value::Str("Authorization".to_string()),
            ParamNode::Map({
                let mut reference = IndexMap::new();
                reference.insert(
                    Value::Str("secret".to_string()),
                    ParamNode::Literal(Value::Str("api".to_string())),
                );
                reference
            }),
        );
        let mut params = IndexMap::new();
        params.insert(Value::Str("headers".to_string()), ParamNode::Map(headers));
        let mut with_secrets = Supported::m0(&["json", "http"]);
        with_secrets.secrets = true;
        let tool = leaf_op(
            EffectPath::root().push_name("call"),
            LeafKind::Tool(tool_op_with_provider("http", ParamNode::Map(params))),
        );
        assert_eq!(
            first_unsupported(
                &program_with_root(root_block(vec![tool])),
                false,
                &with_secrets
            ),
            None
        );
    }

    #[test]
    fn a_mapping_with_a_secret_key_and_other_keys_is_data_outside_http_headers() {
        // Issue #598: like a `{from:}` leaf, only `secret` plus an
        // optional `prefix` is a reference, except as an `http` header's
        // value, where any `secret` key is one.
        let str_value = |text: &str| Value::Str(text.to_string());
        let mut body = IndexMap::new();
        body.insert(str_value("secret"), ParamNode::Literal(str_value("k")));
        body.insert(str_value("response"), ParamNode::Literal(str_value("r")));
        let mut schema_property = electricity_value::Dict::new();
        schema_property.insert(str_value("type"), str_value("string"));
        let mut properties = electricity_value::Dict::new();
        properties.insert(str_value("secret"), Value::Dict(schema_property));
        let mut params = IndexMap::new();
        params.insert(str_value("json"), ParamNode::Map(body.clone()));
        params.insert(
            str_value("schema"),
            ParamNode::Literal(Value::Dict(properties)),
        );
        let with_http = Supported::m0(&["json", "http"]);
        let run = |params: ParamNode| {
            let tool = leaf_op(
                EffectPath::root().push_name("call"),
                LeafKind::Tool(tool_op_with_provider("http", params)),
            );
            first_unsupported(
                &program_with_root(root_block(vec![tool])),
                false,
                &with_http,
            )
            .map(|refusal| refusal.reason)
        };
        assert_eq!(run(ParamNode::Map(params)), None);

        let mut headers = IndexMap::new();
        headers.insert(str_value("Authorization"), ParamNode::Map(body));
        let mut params = IndexMap::new();
        params.insert(str_value("headers"), ParamNode::Map(headers));
        assert_eq!(
            run(ParamNode::Map(params)),
            Some(RefusalReason::SecretReference)
        );
    }

    #[test]
    fn cel_is_accepted_once_tool_cel_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("value"),
            LeafKind::Tool(tool_op_with_provider(
                "cel",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tool_cel: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn cel_is_refused_until_its_own_flag_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("value"),
            LeafKind::Tool(tool_op_with_provider(
                "cel",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("cel".to_string())
        );
    }

    #[test]
    fn a_document_with_both_an_unknown_name_and_a_known_unbuilt_plugin_still_refuses() {
        // Issue #511's own requirement: a document holding both keeps
        // the preview refusal -- here the unknown name comes *first* in
        // document order, so the walker must keep walking past it
        // (never refusing) until it reaches the known-but-unbuilt one
        // later in the same document.
        let unknown = leaf_op(
            EffectPath::root().push_name("first"),
            LeafKind::Tool(tool_op_with_provider(
                "nonexistent_tool",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let known_unbuilt = leaf_op(
            EffectPath::root().push_name("second"),
            LeafKind::Tool(tool_op_with_provider(
                "mcp",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![unknown, known_unbuilt]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("mcp".to_string())
        );
    }

    #[test]
    fn fs_env_vars_hash_uuid_and_clock_are_all_accepted_once_tools_stdlib_is_set() {
        let supported = Supported {
            tools_stdlib: true,
            ..m0()
        };
        for provider in ["fs", "env_vars", "hash", "uuid", "clock"] {
            let tool = leaf_op(
                EffectPath::root().push_name("run"),
                LeafKind::Tool(tool_op_with_provider(
                    provider,
                    ParamNode::Map(IndexMap::new()),
                )),
            );
            let program = program_with_root(root_block(vec![tool]));
            assert!(
                first_unsupported(&program, false, &supported).is_none(),
                "{provider} should be accepted once tools_stdlib is set"
            );
        }
    }

    #[test]
    fn tools_stdlib_providers_are_refused_while_tools_process_is_set_instead() {
        // The four capability flags are independent -- setting the
        // wrong one must not accidentally accept a provider that
        // belongs to a different flag's own set.
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider("fs", ParamNode::Map(IndexMap::new()))),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tools_process: true,
            ..m0()
        };
        let refusal = first_unsupported(&program, false, &supported).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("fs".to_string())
        );
    }

    #[test]
    fn regex_is_accepted_once_tool_regex_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider(
                "regex",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tool_regex: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn http_is_accepted_once_tool_http_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider(
                "http",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tool_http: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn validate_yaml_is_accepted_once_tool_validate_yaml_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider(
                "validate_yaml",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            tool_validate_yaml: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn validate_yaml_is_refused_until_its_own_flag_is_set() {
        let tool = leaf_op(
            EffectPath::root().push_name("run"),
            LeafKind::Tool(tool_op_with_provider(
                "validate_yaml",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::UnsupportedToolProvider("validate_yaml".to_string())
        );
    }

    #[test]
    fn a_provider_written_with_whitespace_and_mixed_case_is_still_accepted() {
        let tool_path = EffectPath::root().push_name("fetch");
        let tool = leaf_op(
            tool_path,
            LeafKind::Tool(tool_op_with_provider(
                " JSON ",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    #[test]
    fn an_extra_allowed_provider_is_accepted_only_when_listed() {
        // `ripgrep` (not `sleep`): a real cof plugin this build has no
        // builder for, so it's still refused with the preview marker while absent
        // from *providers* -- unlike `sleep`, which issue #511's own
        // fix no longer refuses at all once it isn't the test-tools
        // feature's own extra name (it is not a cof plugin, so the
        // walker leaves it for the real "Unknown plugin" dispatch
        // failure regardless of *providers*).
        let tool_path = EffectPath::root().push_name("search");
        let tool = leaf_op(
            tool_path.clone(),
            LeafKind::Tool(tool_op_with_provider(
                "ripgrep",
                ParamNode::Map(IndexMap::new()),
            )),
        );
        let program = program_with_root(root_block(vec![tool]));
        assert_eq!(
            first_unsupported(&program, false, &m0()).unwrap().path,
            tool_path
        );
        assert!(first_unsupported(&program, false, &Supported::m0(&["json", "ripgrep"])).is_none());
    }

    #[test]
    fn the_test_tools_features_own_extra_providers_are_never_refused_regardless_of_the_allow_list()
    {
        // `sleep`/`fail` (the `test-tools` cargo feature's own synthetic
        // tools) are not cof plugins at all -- issue #511's fix means
        // the walker never refuses either, with or without them listed
        // in *providers*, the same as any other name that isn't in
        // `crate::plugin_names::PLUGIN_NAMES`.
        for provider in ["sleep", "fail"] {
            let tool = leaf_op(
                EffectPath::root().push_name("t"),
                LeafKind::Tool(tool_op_with_provider(
                    provider,
                    ParamNode::Map(IndexMap::new()),
                )),
            );
            let program = program_with_root(root_block(vec![tool]));
            assert!(first_unsupported(&program, false, &m0()).is_none());
        }
    }

    #[test]
    fn declared_prompts_refuses_at_the_document_level() {
        let mut program = program_with_root(root_block(vec![]));
        program
            .prompts
            .insert("greeting".to_string(), "hi".to_string());
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::DeclaredPrompts);
    }

    #[test]
    fn declared_prompts_is_accepted_once_its_own_flag_is_set() {
        let mut program = program_with_root(root_block(vec![]));
        program
            .prompts
            .insert("greeting".to_string(), "hi".to_string());
        let supported = Supported {
            declared_prompts: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn scoring_only_config_runs_under_current_without_decomposition() {
        // Issue #516 §4(b): a config that turns on only `scoring`/
        // `routing` must run -- only decomposition narrows to a
        // refusal from here on. This test passes `false` for
        // *decomposition_enabled* the same as it would have before
        // that narrowing landed, so it would have passed either
        // way; the real guard for the narrowing itself is `electricity`
        // (lib)'s own `run_wiring.rs::
        // scoring_and_routing_enabled_without_decomposition_runs`,
        // which resolves a real `runtime.complexity` config with
        // scoring/routing on and checks the walker doesn't refuse it.
        let program = program_with_root(root_block(vec![]));
        assert!(first_unsupported(&program, false, &Supported::current(&["json"])).is_none());
    }

    #[test]
    fn decomposition_enabled_refuses_even_an_otherwise_empty_document() {
        // Issue #516 §4(b): decomposition stays refused through this
        // narrowed flag even after K2 wires scoring/routing on --
        // *decomposition_enabled* is `first_unsupported`'s own
        // argument, not something read off `program` at all, so this
        // refuses even a program with no prompt/tool effects in it
        // whatsoever.
        let program = program_with_root(root_block(vec![]));
        let refusal = first_unsupported(&program, true, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::DecompositionEnabled);
        assert_eq!(refusal.path, EffectPath::root());
    }

    #[test]
    fn decomposition_enabled_is_accepted_once_its_own_flag_is_set() {
        let program = program_with_root(root_block(vec![]));
        let supported = Supported {
            decomposition: true,
            ..m0()
        };
        assert!(first_unsupported(&program, true, &supported).is_none());
    }

    #[test]
    fn decomposition_disabled_is_fine_even_under_m0() {
        let program = program_with_root(root_block(vec![]));
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    #[test]
    fn a_prompt_with_split_budget_tokens_is_never_refused() {
        // Issue #682: the size trigger is a supported feature now --
        // `split.budget_tokens` on a prompt effect compiles cleanly and
        // never trips this walker, which no longer has any splitting-
        // specific check at all.
        let prompt = leaf_op(
            EffectPath::root().push_name("ask"),
            LeafKind::Prompt(PromptOp {
                content: PromptContent::Template(TemplateText::new("hi", false, Escape::None)),
                prompt_type: PromptType::Text,
                schema: None,
                model: None,
                provider: None,
                provider_fallbacks: Vec::new(),
                routing_override: None,
                model_params: None,
                timeout_ms: None,
                deterministic: false,
                inputs: None,
                assets: Vec::new(),
                needs: Default::default(),
                retries: None,
                description: None,
                group: None,
                split_budget_tokens: Some(1000),
                split_enabled: None,
                split_max_parts: None,
                split_separator: None,
                split_merge_template: None,
            }),
        );
        let program = program_with_root(root_block(vec![prompt]));
        let supported = Supported {
            prompt: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn a_document_level_adapter_refuses_even_with_an_otherwise_supported_tree() {
        let tool_path = EffectPath::root().push_name("parse");
        let tool = leaf_op(
            tool_path,
            LeafKind::Tool(tool_op(ParamNode::Map(IndexMap::new()))),
        );
        let mut program = program_with_root(root_block(vec![tool]));
        program.adapter = Some("openai".to_string());
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::DocumentAdapter("openai".to_string())
        );
        assert_eq!(refusal.path, EffectPath::root());
    }

    #[test]
    fn a_document_level_adapter_is_accepted_once_preflight_is_set() {
        let mut program = program_with_root(root_block(vec![]));
        program.adapter = Some("openai".to_string());
        let supported = Supported {
            preflight: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn a_document_level_adapter_is_stripped_the_same_way_cof_run_strips_it() {
        let mut program = program_with_root(root_block(vec![]));
        program.adapter = Some("  openai \t".to_string());
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::DocumentAdapter("openai".to_string())
        );
    }

    #[test]
    fn a_document_level_adapter_that_is_blank_after_stripping_is_not_refused() {
        let mut program = program_with_root(root_block(vec![]));
        program.adapter = Some("   ".to_string());
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    /// U+2003 (EM SPACE) is Unicode `White_Space`, so `char::is_whitespace()`
    /// alone already strips it the same way Python's `str.isspace()` does --
    /// unlike the \x1c-\x1f case below, this one needs no special-casing at
    /// all, only confirms `is_whitespace()` isn't itself ASCII-only.
    #[test]
    fn a_document_level_adapter_of_only_an_em_space_is_not_refused() {
        let mut program = program_with_root(root_block(vec![]));
        program.adapter = Some("\u{2003}".to_string());
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    /// \x1c (FILE SEPARATOR) is a C0 control character Python's
    /// `str.isspace()` counts as whitespace but Rust's `char::is_whitespace()`
    /// does not -- the one gap [`electricity_value::pycompat::is_py_whitespace`]'s
    /// own `\x1c`-`\x1f` range closes explicitly.
    #[test]
    fn a_document_level_adapter_of_only_a_file_separator_control_is_not_refused() {
        let mut program = program_with_root(root_block(vec![]));
        program.adapter = Some("\x1c".to_string());
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    /// U+00A0 (NO-BREAK SPACE) and U+2003 (EM SPACE) bracket "openai" --
    /// both outside ASCII, confirming the stripped name survives with
    /// neither left in it, not just that the whole string isn't blank.
    #[test]
    fn a_document_level_adapter_strips_unicode_whitespace_around_the_name() {
        let mut program = program_with_root(root_block(vec![]));
        program.adapter = Some("\u{a0}openai\u{2003}".to_string());
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(
            refusal.reason,
            RefusalReason::DocumentAdapter("openai".to_string())
        );
    }

    #[test]
    fn a_nested_use_effect_is_found_by_path() {
        let use_path = EffectPath::root().push_name("sub");
        let use_op = leaf_op(
            use_path.clone(),
            LeafKind::Use(crate::effects::UseOp {
                resume_mode: crate::ResumeMode::Continue,
                parent_trusted: false,
                source: crate::effects::UseSource::Path("child.yml".to_string()),
                inputs: None,
                outputs: None,
                validate: true,
                retries: RetryPolicy::default(),
                expect: None,
                description: None,
                allow_tools: std::collections::BTreeSet::new(),
                force_generated: false,
                generating_effect_path_override: None,
            }),
        );
        let program = program_with_root(root_block(vec![use_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn model_mode_if_is_refused() {
        let if_op = Op {
            path: EffectPath::root().push_name("gate"),
            name: Some("gate".to_string()),
            kind: NodeKind::Control(Region::If {
                cond: Condition::Model {
                    template: TemplateText::new("ok?", false, Escape::None),
                },
                then_: Box::new(Region::Block {
                    ops: Vec::new(),
                    overlay: true,
                }),
                else_: None,
                threshold: 0.5,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![if_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::ModelCondition);
    }

    #[test]
    fn a_decision_condition_is_refused_exactly_when_its_tool_is() {
        let decision = || {
            Condition::Decision(Box::new(crate::DecisionDef {
                model: "jev-latest".to_string(),
                question: TemplateText::new("ok?", false, Escape::None),
                state: ParamNode::Literal(Value::Bool(true)),
                criteria: None,
                threshold: 0.5,
            }))
        };
        let block = || {
            Box::new(Region::Block {
                ops: Vec::new(),
                overlay: true,
            })
        };
        for region in [
            Region::If {
                cond: decision(),
                then_: block(),
                else_: None,
                threshold: 0.5,
            },
            Region::Loop {
                name: Some("gate".to_string()),
                spec: LoopSpec::While(decision()),
                body: block(),
                flow: crate::region::LoopFlow::Chain,
                max_concurrency: None,
                max_iterations: None,
                min_iterations: 0,
                collect: None,
            },
        ] {
            let op = Op {
                path: EffectPath::root().push_name("gate"),
                name: Some("gate".to_string()),
                kind: NodeKind::Control(region),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: ResumeMode::Continue,
                label: None,
            };
            let program = program_with_root(root_block(vec![op]));
            let without = Supported {
                loop_: true,
                ..m0()
            };
            let refusal = first_unsupported(&program, false, &without).unwrap();
            assert_eq!(
                refusal.reason,
                RefusalReason::UnsupportedToolProvider("systemone".to_string())
            );
            let with = Supported {
                tool_systemone: true,
                ..without
            };
            assert!(first_unsupported(&program, false, &with).is_none());
        }
    }

    #[test]
    fn model_mode_if_is_accepted_once_its_own_flag_is_set_and_its_branches_still_walked() {
        let use_path = EffectPath::root().push_name("gate").push_name("sub");
        let if_op = Op {
            path: EffectPath::root().push_name("gate"),
            name: Some("gate".to_string()),
            kind: NodeKind::Control(Region::If {
                cond: Condition::Model {
                    template: TemplateText::new("ok?", false, Escape::None),
                },
                then_: Box::new(Region::Block {
                    ops: vec![use_leaf(use_path.clone())],
                    overlay: true,
                }),
                else_: None,
                threshold: 0.5,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![if_op]));
        let supported = Supported {
            model_condition: true,
            ..m0()
        };
        let refusal = first_unsupported(&program, false, &supported).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn cel_if_with_nested_use_is_found_inside_the_branch() {
        let use_path = EffectPath::root().push_name("gate").push_name("sub");
        let use_op = leaf_op(
            use_path.clone(),
            LeafKind::Use(crate::effects::UseOp {
                resume_mode: crate::ResumeMode::Continue,
                parent_trusted: false,
                source: crate::effects::UseSource::Path("child.yml".to_string()),
                inputs: None,
                outputs: None,
                validate: true,
                retries: RetryPolicy::default(),
                expect: None,
                description: None,
                allow_tools: std::collections::BTreeSet::new(),
                force_generated: false,
                generating_effect_path_override: None,
            }),
        );
        let if_op = Op {
            path: EffectPath::root().push_name("gate"),
            name: Some("gate".to_string()),
            kind: NodeKind::Control(Region::If {
                cond: Condition::Cel {
                    expr: "true".to_string(),
                    strict: false,
                },
                then_: Box::new(Region::Block {
                    ops: vec![use_op],
                    overlay: true,
                }),
                else_: None,
                threshold: 0.5,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![if_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn an_unsupported_effect_in_an_else_branch_is_found() {
        let use_path = EffectPath::root().push_name("gate").push_name("sub");
        let if_op = Op {
            path: EffectPath::root().push_name("gate"),
            name: Some("gate".to_string()),
            kind: NodeKind::Control(Region::If {
                cond: Condition::Cel {
                    expr: "true".to_string(),
                    strict: false,
                },
                then_: Box::new(Region::Block {
                    ops: Vec::new(),
                    overlay: true,
                }),
                else_: Some(Box::new(Region::Block {
                    ops: vec![use_leaf(use_path.clone())],
                    overlay: true,
                })),
                threshold: 0.5,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![if_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn an_unsupported_effect_inside_a_nested_chain_dynamic_is_found() {
        // The root is itself a chain `dynamic`; one of its own children
        // is a *second*, nested `dynamic` (also chain-flow) with the
        // unsupported effect inside *that* one, not the root's own
        // `ops` directly -- proves `walk_region`'s `Block` arm actually
        // recurses into a child `Op`'s own `Control` region rather than
        // only ever walking one level of `ops`.
        let use_path = EffectPath::root().push_name("inner").push_name("sub");
        let inner = nested_dynamic(
            "inner",
            EffectPath::root().push_name("inner"),
            vec![use_leaf(use_path.clone())],
        );
        let program = program_with_root(root_block(vec![inner]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn an_unsupported_effect_in_a_nested_dynamics_own_finally_is_found() {
        // A nested `dynamic` (not the root) with a `finally:` whose own
        // unsupported effect is reachable only through `walk_region`'s
        // `TryFinally` arm -- `body` fully supported, `finally` isn't.
        let use_path = EffectPath::root().push_name("inner").push_name("cleanup");
        let inner = Op {
            path: EffectPath::root().push_name("inner"),
            name: Some("inner".to_string()),
            kind: NodeKind::Control(Region::TryFinally {
                body: Box::new(Region::Block {
                    ops: Vec::new(),
                    overlay: false,
                }),
                finally: Box::new(Region::Block {
                    ops: vec![use_leaf(use_path.clone())],
                    overlay: false,
                }),
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![inner]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn a_loop_is_refused_even_with_an_otherwise_supported_body() {
        let loop_op = Op {
            path: EffectPath::root().push_name("each"),
            name: Some("each".to_string()),
            kind: NodeKind::Control(Region::Loop {
                name: Some("each".to_string()),
                spec: crate::region::LoopSpec::Each {
                    in_path: "input.items".to_string(),
                    as_name: "item".to_string(),
                    truncate: false,
                },
                body: Box::new(Region::Block {
                    ops: Vec::new(),
                    overlay: true,
                }),
                flow: crate::region::LoopFlow::Chain,
                max_concurrency: None,
                max_iterations: None,
                min_iterations: 0,
                collect: None,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![loop_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Loop);
    }

    #[test]
    fn a_loop_once_supported_still_recurses_into_its_own_body() {
        let use_path = EffectPath::root().push_name("each").push_name("sub");
        let loop_op = Op {
            path: EffectPath::root().push_name("each"),
            name: Some("each".to_string()),
            kind: NodeKind::Control(Region::Loop {
                name: Some("each".to_string()),
                spec: crate::region::LoopSpec::Each {
                    in_path: "input.items".to_string(),
                    as_name: "item".to_string(),
                    truncate: false,
                },
                body: Box::new(Region::Block {
                    ops: vec![use_leaf(use_path.clone())],
                    overlay: true,
                }),
                flow: crate::region::LoopFlow::Chain,
                max_concurrency: None,
                max_iterations: None,
                min_iterations: 0,
                collect: None,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![loop_op]));
        let supported = Supported {
            loop_: true,
            ..m0()
        };
        let refusal = first_unsupported(&program, false, &supported).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn a_tool_expect_in_model_mode_is_refused() {
        let mut op = tool_op(ParamNode::Map(IndexMap::new()));
        op.expect = Some(ExpectCondition::Model {
            template: TemplateText::new("ok?", false, Escape::None),
        });
        let tool = leaf_op(EffectPath::root().push_name("fetch"), LeafKind::Tool(op));
        let program = program_with_root(root_block(vec![tool]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::ModelExpect);
    }

    #[test]
    fn a_tool_expect_in_model_mode_is_accepted_once_its_own_flag_is_set() {
        let mut op = tool_op(ParamNode::Map(IndexMap::new()));
        op.expect = Some(ExpectCondition::Model {
            template: TemplateText::new("ok?", false, Escape::None),
        });
        let tool = leaf_op(EffectPath::root().push_name("fetch"), LeafKind::Tool(op));
        let program = program_with_root(root_block(vec![tool]));
        let supported = Supported {
            model_expect: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn a_use_expect_in_model_mode_is_refused_even_once_use_is_supported() {
        // `UseOp::expect` was never read by this walker at all -- a
        // `use` effect with a model-mode `expect:` was wrongly
        // accepted the instant `use_` turned on.
        let use_path = EffectPath::root().push_name("sub");
        let use_op = leaf_op(
            use_path.clone(),
            LeafKind::Use(crate::effects::UseOp {
                resume_mode: crate::ResumeMode::Continue,
                parent_trusted: false,
                source: crate::effects::UseSource::Path("child.yml".to_string()),
                inputs: None,
                outputs: None,
                validate: true,
                retries: RetryPolicy::default(),
                expect: Some(ExpectCondition::Model {
                    template: TemplateText::new("ok?", false, Escape::None),
                }),
                description: None,
                allow_tools: std::collections::BTreeSet::new(),
                force_generated: false,
                generating_effect_path_override: None,
            }),
        );
        let program = program_with_root(root_block(vec![use_op]));
        let supported = Supported { use_: true, ..m0() };
        let refusal = first_unsupported(&program, false, &supported).unwrap();
        assert_eq!(refusal.reason, RefusalReason::ModelExpect);
        assert_eq!(refusal.path, use_path);
    }

    #[test]
    fn a_use_expect_in_model_mode_is_accepted_once_model_expect_is_also_set() {
        let use_op = leaf_op(
            EffectPath::root().push_name("sub"),
            LeafKind::Use(crate::effects::UseOp {
                resume_mode: crate::ResumeMode::Continue,
                parent_trusted: false,
                source: crate::effects::UseSource::Path("child.yml".to_string()),
                inputs: None,
                outputs: None,
                validate: true,
                retries: RetryPolicy::default(),
                expect: Some(ExpectCondition::Model {
                    template: TemplateText::new("ok?", false, Escape::None),
                }),
                description: None,
                allow_tools: std::collections::BTreeSet::new(),
                force_generated: false,
                generating_effect_path_override: None,
            }),
        );
        let program = program_with_root(root_block(vec![use_op]));
        let supported = Supported {
            use_: true,
            model_expect: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn a_while_loops_model_mode_condition_is_refused_even_once_loop_is_supported() {
        // `LoopSpec::While`'s own `Condition` was never read by this
        // walker at all -- a `while` loop in `mode: model` was wrongly
        // accepted the instant `loop_` turned on.
        let loop_op = Op {
            path: EffectPath::root().push_name("poll"),
            name: Some("poll".to_string()),
            kind: NodeKind::Control(Region::Loop {
                name: Some("poll".to_string()),
                spec: LoopSpec::While(Condition::Model {
                    template: TemplateText::new("done?", false, Escape::None),
                }),
                body: Box::new(Region::Block {
                    ops: Vec::new(),
                    overlay: true,
                }),
                flow: crate::region::LoopFlow::Chain,
                max_concurrency: None,
                max_iterations: None,
                min_iterations: 0,
                collect: None,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![loop_op]));
        let supported = Supported {
            loop_: true,
            ..m0()
        };
        let refusal = first_unsupported(&program, false, &supported).unwrap();
        assert_eq!(refusal.reason, RefusalReason::ModelCondition);
    }

    #[test]
    fn a_while_loops_model_mode_condition_is_accepted_once_model_condition_is_also_set() {
        let use_path = EffectPath::root().push_name("poll").push_name("sub");
        let loop_op = Op {
            path: EffectPath::root().push_name("poll"),
            name: Some("poll".to_string()),
            kind: NodeKind::Control(Region::Loop {
                name: Some("poll".to_string()),
                spec: LoopSpec::While(Condition::Model {
                    template: TemplateText::new("done?", false, Escape::None),
                }),
                body: Box::new(Region::Block {
                    ops: vec![use_leaf(use_path.clone())],
                    overlay: true,
                }),
                flow: crate::region::LoopFlow::Chain,
                max_concurrency: None,
                max_iterations: None,
                min_iterations: 0,
                collect: None,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: ResumeMode::Continue,
            label: None,
        };
        let program = program_with_root(root_block(vec![loop_op]));
        let supported = Supported {
            loop_: true,
            model_condition: true,
            use_: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn an_unexpanded_partial_in_tool_params_now_runs_rather_than_being_refused() {
        // M1-P (#487): `RefusalReason::PartialReference` is gone -- a
        // `{{> name}}` tag in a tool's own `params`/`params_json`/
        // `prompt`, or a `use`'s own `inputs`/`inline`, is no longer a
        // case this walker refuses at all; it runs, through
        // `electricity_vm::compose::render_with_composition`.
        let mut params = IndexMap::new();
        params.insert(
            electricity_value::Value::Str("cmd".to_string()),
            ParamNode::Template(TemplateText::new("{{> greeting}}", true, Escape::Html)),
        );
        let tool = leaf_op(
            EffectPath::root().push_name("fetch"),
            LeafKind::Tool(tool_op(ParamNode::Map(params))),
        );
        let program = program_with_root(root_block(vec![tool]));
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    #[test]
    fn a_prompt_effect_is_refused_before_a_later_use_effect() {
        let prompt = leaf_op(
            EffectPath::root().push_name("ask"),
            LeafKind::Prompt(PromptOp {
                content: PromptContent::Template(TemplateText::new("hi", false, Escape::None)),
                prompt_type: PromptType::Text,
                schema: None,
                model: None,
                provider: None,
                provider_fallbacks: Vec::new(),
                routing_override: None,
                model_params: None,
                timeout_ms: None,
                deterministic: false,
                inputs: None,
                assets: Vec::new(),
                needs: Default::default(),
                retries: None,
                description: None,
                group: None,
                split_budget_tokens: None,
                split_enabled: None,
                split_max_parts: None,
                split_separator: None,
                split_merge_template: None,
            }),
        );
        let use_op = leaf_op(
            EffectPath::root().push_name("sub"),
            LeafKind::Use(crate::effects::UseOp {
                resume_mode: crate::ResumeMode::Continue,
                parent_trusted: false,
                source: crate::effects::UseSource::Path("child.yml".to_string()),
                inputs: None,
                outputs: None,
                validate: true,
                retries: RetryPolicy::default(),
                expect: None,
                description: None,
                allow_tools: std::collections::BTreeSet::new(),
                force_generated: false,
                generating_effect_path_override: None,
            }),
        );
        let program = program_with_root(root_block(vec![prompt, use_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Prompt);
    }

    #[test]
    fn a_prompt_effect_is_accepted_once_its_own_flag_is_set() {
        let prompt = leaf_op(
            EffectPath::root().push_name("ask"),
            LeafKind::Prompt(PromptOp {
                content: PromptContent::Template(TemplateText::new("hi", false, Escape::None)),
                prompt_type: PromptType::Text,
                schema: None,
                model: None,
                provider: None,
                provider_fallbacks: Vec::new(),
                routing_override: None,
                model_params: None,
                timeout_ms: None,
                deterministic: false,
                inputs: None,
                assets: Vec::new(),
                needs: Default::default(),
                retries: None,
                description: None,
                group: None,
                split_budget_tokens: None,
                split_enabled: None,
                split_max_parts: None,
                split_separator: None,
                split_merge_template: None,
            }),
        );
        let program = program_with_root(root_block(vec![prompt]));
        let supported = Supported {
            prompt: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn a_yield_effect_is_refused_and_then_accepted_once_its_own_flag_is_set() {
        let yield_op = leaf_op(
            EffectPath::root().push_name("say"),
            LeafKind::Yield(crate::effects::YieldOp {
                template: TemplateText::new("hi", false, Escape::None),
                inputs: None,
                description: None,
            }),
        );
        let program = program_with_root(root_block(vec![yield_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Yield);

        let supported = Supported {
            yield_: true,
            ..m0()
        };
        assert!(first_unsupported(&program, false, &supported).is_none());
    }

    #[test]
    fn a_reflector_effect_is_refused_and_then_recurses_into_its_own_inner_effects() {
        let use_path = EffectPath::root().push_name("think").push_name("sub");
        let reflector_op = leaf_op(
            EffectPath::root().push_name("think"),
            LeafKind::Reflector(crate::effects::ReflectorOp {
                inner: Box::new(Region::Block {
                    ops: vec![use_leaf(use_path.clone())],
                    overlay: true,
                }),
                plan_from_step: "propose_steps".to_string(),
                max_iterations: 1,
                generated_key: "generated".to_string(),
                stop_on_done: true,
                prime_template: TemplateText::new("", false, Escape::None),
                max_effects: 8,
                allow_tools: std::collections::BTreeSet::new(),
            }),
        );
        let program = program_with_root(root_block(vec![reflector_op]));
        let refusal = first_unsupported(&program, false, &m0()).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Reflector);

        let supported = Supported {
            reflector: true,
            ..m0()
        };
        let refusal = first_unsupported(&program, false, &supported).unwrap();
        assert_eq!(refusal.reason, RefusalReason::Use);
        assert_eq!(refusal.path, use_path);
    }

    /// Issue #518: a disabled subtree never executes, so it
    /// can't need a capability this build doesn't have -- a profile's
    /// own `enabled: false` (`electricity_compiler::overrides::
    /// apply_effect_overrides`) is the only thing that ever sets
    /// `Op::enabled` to `false` on a compiled `Op`; no orchestration
    /// YAML alone can.
    #[test]
    fn a_disabled_subtree_holding_an_unsupported_use_is_never_refused() {
        let use_path = EffectPath::root().push_name("d").push_name("sub");
        let disabled_use = Op {
            enabled: false,
            ..use_leaf(use_path)
        };
        let disabled_dynamic = Op {
            enabled: false,
            ..nested_dynamic("d", EffectPath::root().push_name("d"), vec![disabled_use])
        };
        let program = program_with_root(root_block(vec![disabled_dynamic]));
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }

    /// A disabled op's own M0 golden case is unaffected: the compiler
    /// never emits a disabled op on its own, so `Supported::m0`'s own
    /// acceptance set doesn't change -- this is a defensive regression
    /// test, not a new acceptance flag.
    #[test]
    fn an_enabled_sibling_next_to_a_disabled_unsupported_one_is_still_fully_supported() {
        let tool_path = EffectPath::root().push_name("fetch");
        let tool = leaf_op(
            tool_path,
            LeafKind::Tool(tool_op(ParamNode::Map(IndexMap::new()))),
        );
        let use_path = EffectPath::root().push_name("sub");
        let disabled_use = Op {
            enabled: false,
            ..use_leaf(use_path)
        };
        let program = program_with_root(root_block(vec![tool, disabled_use]));
        assert!(first_unsupported(&program, false, &m0()).is_none());
    }
}
