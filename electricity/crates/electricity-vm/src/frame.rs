//! `core/effect_identity.py`'s `call_path`/`nested_container`, ported as
//! a cheap-to-clone value rather than a `contextvars.ContextVar` (issue
//! #449, items 4/6; PR #454) --
//! threaded by [`crate::exec::execute_op`] and every container executor
//! (including every still-stubbed one, down to the two `condition_model`
//! stubs) so a later `prompt`/`loop`/`use` effect type never has to
//! widen one of those shared signatures to carry one.
//!
//! [`Frame::effect_path`] is the one path every observer hook and
//! [`crate::adapter::CallContext::path`] both read -- `effect_identity.py`'s
//! own docstring says the two always coincide.
//!
//! Unlike Python, electricity-compiler already bakes a globally
//! absolute [`EffectPath`] into every compiled `Op` (DESIGN.md's own
//! "stable effect-path ID" -- `electricity-bytecode::path`'s own module
//! doc comment), rather than deriving one at run time from a live,
//! possibly-isolated `Store`'s own path prefix the way Python's
//! `store.effect_path`/`own_path` do. That means [`Frame::nested`] (the
//! `nested_container` prefix push) is only ever needed where Python's
//! *reason* for it still applies in this architecture too: a `use`/
//! decomposition child compiles as its own, independent [`electricity_bytecode::Program`],
//! whose own root starts fresh at `prime` with no idea where its parent
//! placed it. An ordinary named `dynamic`/`if`/loop-pass child needs no
//! prefix push at all -- its own compiled [`EffectPath`] is already
//! globally unique (a `dynamic`'s tree branches are named distinctly by
//! the document itself; a loop pass's own [`electricity_bytecode::LoopId`]
//! placeholder already disambiguates every concurrent instance of one
//! shared body once [`Frame::with_pass`] resolves it) -- so
//! [`Frame::root`]'s own empty prefix and empty pass map make
//! [`Frame::effect_path`] return exactly *path* unchanged for the whole
//! of any M0-shaped run (no `use`, no `loop`), keeping `--events`
//! output byte-identical until a caller actually calls [`Frame::nested`]/
//! [`Frame::with_pass`].

use crate::{CancellationToken, StopAfter};
use electricity_ask::Answers;
use electricity_bytecode::{EffectPath, LoopId, ResumeMode};
use electricity_value::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

/// Per-call context threaded alongside [`crate::exec::CtxChain`] --
/// cheap to clone (an `Rc` bump, plus, at most, one new small map/`Vec`
/// on the rare branch that actually extends one) so every container
/// executor can hand a child its own extended [`Frame`] without any
/// ancestor's own copy changing underneath it. That matters because a
/// *shared*, mutated-in-place call stack is exactly the false-cycle
/// hazard `core/use.py:856-871` describes for concurrent tree/loop
/// branches: two sibling branches must each see the use-call-stack (and
/// pass-index map) as it stood when *they* branched off, never a
/// sibling's own later push.
#[derive(Clone)]
pub struct Frame {
    /// `core/effect_identity.py::_PATH_PREFIX` -- the empty path
    /// (`EffectPath(vec![])`) outside a `use`/decomposition child,
    /// otherwise that child's own absolute path in the *parent*
    /// document (already stripped of the child's own `prime` root by
    /// the [`Frame::nested`] call that built this frame).
    prefix: Rc<EffectPath>,
    /// Every [`LoopId`] pass placeholder resolved so far, for
    /// [`EffectPath::resolve_passes`] -- extended, never mutated in
    /// place, by [`Frame::with_pass`].
    pass_indices: Rc<HashMap<LoopId, u32>>,
    /// `core/use.py`'s own `use_call_stack` -- *document identities*
    /// on the call stack (`core/use.py::_load_child_orch`'s own
    /// *identity*: a path-`use`'s resolved absolute path, an inline
    /// `use`'s own inline-document form -- never the `use` effect's own
    /// *name*, which two unrelated `use` effects can share without
    /// that being a cycle, and which the same child document reached
    /// through two different `use` effects would wrongly miss), one
    /// per level, extended by [`Frame::push_use`], for the `use`
    /// effect's own cycle detection. A path-`use`'s
    /// own identity is its resolved absolute path, verbatim; an inline
    /// `use`'s own identity (documenting `core/use.py::_load_child_orch`'s own exact form)
    /// is `format!("inline:{:016x}", ...)`-shaped but not literally
    /// that macro call -- `"inline:"` plus the first 16 **hex
    /// characters** (not bytes) of the SHA-256 hex digest of the
    /// rendered, fence-cleaned YAML text, UTF-8 encoded, lowercase
    /// (Python's own `hashlib.sha256(cleaned.encode("utf-8")).hexdigest()[:16]`).
    use_call_stack: Rc<Vec<String>>,
    /// A reflector's own inner-dynamic path rewrite (issue #506),
    /// pushed by [`Frame::rebased`] -- empty for every frame
    /// outside a reflector's inner dynamic. Each `(from, to)` entry is
    /// already resolved against this frame's own [`Frame::pass_indices`]
    /// at the point [`Frame::rebased`] pushed it (never re-resolved per
    /// lookup). [`Frame::apply_rebase`] applies every entry, *last
    /// pushed first* -- a reflector nested inside another reflector's
    /// own `effects:` pushes a second entry onto the outer's own stack
    /// rather than replacing it (PR #510: a single `Option` here could only ever rewrite the
    /// innermost reflector's own prefix, losing every outer one's own
    /// rewrite entirely) -- applying the innermost rule first and
    /// re-checking the *result* against each earlier, outer rule in
    /// turn is what turns a raw compiled `<outer>.<inner>.<step>` into
    /// `<outer>.inner.<inner>.inner.<step>`, matching Python's own
    /// nested `DynamicRuntime(inner).execute` naming at every depth,
    /// not just `<outer>.<inner>.inner.<step>` (one rewrite short).
    /// Applied right after *path*'s own placeholders resolve and before
    /// this frame's own [`Frame::prefix`] composes on top -- see
    /// [`Frame::rebased`]'s own doc comment for why this composes
    /// correctly with both [`Frame::nested`] and [`Frame::with_pass`].
    rebase: Rc<Vec<(EffectPath, EffectPath)>>,
    /// `circuitry.generated_doc.GENERATED_DOCUMENT_PROVIDERS_KEY` (#772):
    /// the *current* document's own, statically referenced tool-plugin
    /// provider names -- the ceiling a nested `use`/`reflector` effect's
    /// own generated child is judged against (plus that effect's own
    /// literal `allow_tools:`, unless [`Frame::document_is_generated`] is
    /// set -- see that field's own doc comment). Replaced, never
    /// extended, by [`Frame::with_document_tool_providers`] -- unlike
    /// [`Frame::use_call_stack`], this is not a history, only the
    /// providers of whichever document is executing right now. Every
    /// other builder on this struct carries it forward unchanged.
    document_tool_providers: Rc<std::collections::BTreeSet<String>>,
    /// `circuitry.generated_doc.GENERATED_DOCUMENT_SHELL_COMMANDS_KEY`
    /// (#772 rule 2): the current document's own, resolved shell
    /// allowlist (host config default/pin union the enclosing document's
    /// own literal `shell` effects' `allowed_commands`) -- the ceiling a
    /// generated `shell` effect's own `params.allowed_commands` is
    /// checked against. Set alongside [`Frame::document_tool_providers`]
    /// by the same [`Frame::with_document_tool_providers`] call, never on
    /// its own.
    document_shell_commands: Rc<std::collections::BTreeSet<String>>,
    /// `circuitry.generated_doc.GENERATED_DOCUMENT_IS_GENERATED_KEY`
    /// (#772 rule 2): whether the document currently executing (the one
    /// that holds whatever `use`/`reflector` effect is about to be
    /// checked) is itself generated. `true` means every nested document
    /// inside it is generated too, whatever its own shape looks like,
    /// and its own `allow_tools` can never grant anything the inherited
    /// [`Frame::document_tool_providers`] ceiling didn't already --
    /// `exec::use_`'s own generated-document check reads this the same
    /// way `core.use.UseRuntime._check_generated_document` reads
    /// `runtime_config[GENERATED_DOCUMENT_IS_GENERATED_KEY]`.
    document_is_generated: bool,
    /// `circuitry.generated_doc.GENERATED_DOCUMENT_GENERATING_PATH_KEY`
    /// (#772): the dotted path of the `use`/`reflector` effect that
    /// generated the document currently executing, or
    /// `"decomposition of '<path>'"`/`"split of '<path>'"` for a
    /// decomposition plan (which has no single generating effect of its
    /// own) -- named in a dispatch-time refusal
    /// ([`crate::generated_doc::dispatch_errors`]) the same way the
    /// compile-time check already names it. Set alongside
    /// [`Frame::document_tool_providers`] by the same
    /// [`Frame::with_document_tool_providers`] call, never on its own.
    generating_effect_path: Rc<String>,
    /// `circuitry.generated_doc.GENERATED_DOCUMENT_ALLOW_TOOLS_AVAILABLE_KEY`
    /// (#772): whether a provider-ceiling refusal in the current
    /// document should name `allow_tools` as the fix (`true`, a
    /// `use`/`reflector` child) or the fixed decomposition safe set
    /// (`false`, a decomposition plan, which has no `allow_tools` field
    /// of its own to name). Set alongside [`Frame::document_tool_providers`]
    /// by the same [`Frame::with_document_tool_providers`] call, never on
    /// its own.
    allow_tools_available: bool,
    /// `core/templates.py`'s own bare-sibling-reference fallback chain
    /// (issue #778), ported: one entry per enclosing effect container,
    /// nearest first -- its own self-alias (`"prime"` for a document's
    /// own root or a `use`/decomposition child's own isolated root,
    /// `"inner"` for a reflector's own inner dynamic, or a nested
    /// dynamic's own declared name, e.g. `"d"` -- never a dotted path
    /// built from an ancestor's own name) and its own body-and-
    /// `finally:` effect names. Consulted by a template render only
    /// after every normal scope has missed ([`electricity_template::
    /// ScopeRoot::bare_fallback`], `exec::live_scope::LiveRoot`'s own
    /// impl) -- a bare reference whose first segment names one of a
    /// listed container's own effects resolves as `<that container's
    /// own self-alias>.<the rest of the reference>`, through the same
    /// live lookup the dotted spelling already uses. The self-alias
    /// alone, not a computed dotted path, because `exec::dynamic::
    /// execute_dynamic` widens the live `CtxChain` with exactly that
    /// one flat key on every dynamic, nested or not -- the live node
    /// stays reachable this way through a loop body, an `if` branch or
    /// a tree branch, where the canonical dotted spelling computed
    /// from an ancestor's own path would not be (#778).
    /// Pushed by [`Frame::with_bare_effect_scope`], called by
    /// `exec::dynamic::execute_dynamic` for every dynamic it runs --
    /// `core/templates.py::push_bare_effect_scope`'s own `ContextVar`,
    /// carried here as an ordinary, cheap-to-clone [`Frame`] field
    /// instead: electricity threads [`Frame`] explicitly through every
    /// container executor rather than relying on Python's implicit
    /// per-task context, so a tree flow's own concurrent branches need
    /// no thread-copying trick to each see the chain as it stood when
    /// they branched off.
    bare_effect_chain: Rc<Vec<(String, Rc<std::collections::BTreeSet<String>>)>>,
    /// `core/store/store.py::Store.scope_names`: the path at which the node
    /// of the container that is running is read, name by name from the top
    /// (`["prime", "group"]`). A pass of a named loop starts again at
    /// `["prime"]` (#1095).
    scope_names: Rc<Vec<String>>,
    /// Whether the effects run directly in an `if` branch or a loop's body,
    /// where the ones after a container read it as `prime.<name>`.
    in_body: bool,
    /// `core/prompt.py`'s own container-nesting display depth
    /// (`structure.depth`, a.k.a. the `structural_position` signal) --
    /// issue #516's §4(c) table, superseding the one-value-per-run
    /// `RunContext::display_depth` (that field no
    /// longer exists -- §4(c)'s own "one source of truth" rule): every
    /// container executor hands a child frame its own depth through
    /// [`crate::complexity`]'s table functions, called right where
    /// that child is dispatched, never derived from [`Frame::prefix`]/
    /// [`Frame::pass_indices`] (a `use` child's own root depth and a
    /// reflector's own reset both move independently of path nesting).
    display_depth: u32,
    /// The library entries that the run has used so far.
    library_pins: LibraryPins,
    /// The step that the run ends after (`--until`). None in a `finally:`,
    /// which always runs whole.
    stop_after: Option<Rc<StopAfter>>,
    /// The answers that the run has for the questions of its `ask` steps.
    answers: Option<Rc<Answers>>,
    /// In a `finally:`, the token that a stop of the run sets: what runs there
    /// gets one of its own, which nothing sets.
    stopped_by: Option<CancellationToken>,
    /// The prompt that writes the plan of the reflector that is running.
    plan_question: Option<Rc<PlanQuestion>>,
    /// `core/resume.py::BEGAN_AGAIN_KEY`: in a container that a resumed run always begins
    /// again, why.
    began_again: Option<Rc<str>>,
    /// `core/resume.py::FIRST_STARTED_KEY`: in a run that goes on, when the first run began.
    first_started_at: Option<Rc<str>>,
}

/// `core/prompt.py::PLAN_QUESTIONS_KEY`: what the prompt at *path* asked, as it
/// was sent. A refused plan is asked for again with it.
pub(crate) struct PlanQuestion {
    pub(crate) path: EffectPath,
    pub(crate) sent: RefCell<Option<String>>,
}

/// `core/library_ref.py::LibraryPins`: every library entry that a run has used,
/// each once, in the order of their first use, and what the run has said about
/// the files it takes instead. All frames of a run share it.
#[derive(Clone, Default)]
pub(crate) struct LibraryPins(Rc<RefCell<Pins>>);

#[derive(Default)]
struct Pins {
    entries: Vec<Value>,
    /// The commit that the run which is being resumed used last, by ref and source.
    saved_commits: HashMap<[String; 2], String>,
    warnings: Vec<String>,
    said: HashSet<String>,
    /// The path of the run's own document, links followed.
    document: Option<PathBuf>,
}

fn pin_field<'a>(pin: &'a Value, key: &str) -> Option<&'a Value> {
    pin.as_dict()?.get(&Value::from(key))
}

/// `core/library_ref.py::same_entry`.
pub(crate) fn same_entry(one: &Value, other: &Value) -> bool {
    ["ref", "source", "path", "sha"]
        .iter()
        .all(|key| pin_field(one, key) == pin_field(other, key))
}

fn pin_text(pin: &Value, key: &str) -> Option<String> {
    match pin_field(pin, key)? {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

/// Which entry it is, and its commit, if it has one.
fn commit_of(pin: &Value) -> Option<([String; 2], String)> {
    let entry = [pin_text(pin, "ref")?, pin_text(pin, "source")?];
    Some((entry, pin_text(pin, "sha")?))
}

impl LibraryPins {
    /// With what the run that is being resumed had on its list (*saved*).
    /// *document* is the path of the run's own, links followed.
    pub(crate) fn going_on_from(saved: Option<&Value>, document: Option<PathBuf>) -> Self {
        let entries: Vec<Value> = match saved {
            Some(Value::List(saved)) => saved
                .iter()
                .filter(|pin| pin.as_dict().is_some())
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        LibraryPins(Rc::new(RefCell::new(Pins {
            saved_commits: entries.iter().filter_map(commit_of).collect(),
            entries,
            warnings: Vec::new(),
            said: HashSet::new(),
            document,
        })))
    }

    /// Whether nobody has asked this about *message* before.
    pub(crate) fn is_first_time(&self, message: &str) -> bool {
        self.0.borrow_mut().said.insert(message.to_string())
    }

    /// Adds *pin* ([`electricity_compiler::library_sources::Entry::as_pin`]).
    pub(crate) fn record(&self, pin: Value) {
        let mut pins = self.0.borrow_mut();
        if let Some((entry, now)) = commit_of(&pin) {
            // Taken out, so that it is said once for each ref.
            let before = pins.saved_commits.remove(&entry);
            if let Some(before) = before.filter(|before| *before != now) {
                let short = |commit: &str| commit.chars().take(7).collect::<String>();
                let [reference, _] = entry;
                pins.warnings.push(format!(
                    "use {}: it is at commit {} now; the run that is being resumed used {}.",
                    Value::Str(reference).py_repr(),
                    short(&now),
                    short(&before)
                ));
            }
        }
        if !pins.entries.iter().any(|known| same_entry(known, &pin)) {
            pins.entries.push(pin);
        }
    }

    pub(crate) fn list(&self) -> Vec<Value> {
        self.0.borrow().entries.clone()
    }

    pub(crate) fn warnings(&self) -> Vec<String> {
        self.0.borrow().warnings.clone()
    }
}

impl Frame {
    /// The frame a run's own root `dynamic` starts under -- no
    /// `use`/decomposition nesting, no loop pass resolved yet, depth 0
    /// (`cli/runtime_shim.py` constructs the root `DynamicRuntime`
    /// without `depth=`, so Python's own default applies).
    pub fn root() -> Self {
        Frame {
            prefix: Rc::new(EffectPath(Vec::new())),
            pass_indices: Rc::new(HashMap::new()),
            use_call_stack: Rc::new(Vec::new()),
            rebase: Rc::new(Vec::new()),
            display_depth: 0,
            document_tool_providers: Rc::new(std::collections::BTreeSet::new()),
            document_shell_commands: Rc::new(std::collections::BTreeSet::new()),
            document_is_generated: false,
            generating_effect_path: Rc::new(String::new()),
            allow_tools_available: true,
            bare_effect_chain: Rc::new(Vec::new()),
            scope_names: Rc::new(Vec::new()),
            in_body: false,
            library_pins: LibraryPins::default(),
            stop_after: None,
            answers: None,
            stopped_by: None,
            plan_question: None,
            began_again: None,
            first_started_at: None,
        }
    }

    /// The library entries that the run has used so far.
    pub(crate) fn library_pins(&self) -> &LibraryPins {
        &self.library_pins
    }

    /// This frame, for a run that begins with *library_pins* on its list.
    pub(crate) fn with_library_pins(mut self, library_pins: LibraryPins) -> Frame {
        self.library_pins = library_pins;
        self
    }

    /// `core/prompt.py`'s own `self.depth` for the runtime about to
    /// dispatch through this frame.
    pub fn display_depth(&self) -> u32 {
        self.display_depth
    }

    /// This frame, with [`Frame::display_depth`] overridden -- every
    /// other field unchanged. A container executor calls this (never
    /// constructs a bare [`Frame`] literal) whenever issue #516's
    /// §4(c) table gives a child a depth other than this frame's own:
    /// a nested `dynamic`/an `if` branch/a loop body's own ambient
    /// bump, or a reflector's own reset to `0`.
    pub fn with_display_depth(&self, display_depth: u32) -> Frame {
        Frame {
            prefix: Rc::clone(&self.prefix),
            pass_indices: Rc::clone(&self.pass_indices),
            use_call_stack: Rc::clone(&self.use_call_stack),
            rebase: self.rebase.clone(),
            display_depth,
            document_tool_providers: Rc::clone(&self.document_tool_providers),
            document_shell_commands: Rc::clone(&self.document_shell_commands),
            document_is_generated: self.document_is_generated,
            generating_effect_path: Rc::clone(&self.generating_effect_path),
            allow_tools_available: self.allow_tools_available,
            bare_effect_chain: Rc::clone(&self.bare_effect_chain),
            scope_names: Rc::clone(&self.scope_names),
            in_body: self.in_body,
            library_pins: self.library_pins.clone(),
            stop_after: self.stop_after.clone(),
            answers: self.answers.clone(),
            stopped_by: self.stopped_by.clone(),
            plan_question: self.plan_question.clone(),
            began_again: self.began_again.clone(),
            first_started_at: self.first_started_at.clone(),
        }
    }

    /// This frame, with [`Frame::document_tool_providers`],
    /// [`Frame::document_shell_commands`] and
    /// [`Frame::document_is_generated`] replaced together -- every other
    /// field unchanged. Called once, when a `use`/decomposition child's
    /// own document starts executing: a non-generated child gets its own
    /// providers/shell-commands recomputed fresh from its own text
    /// (*is_generated* `false`); a generated child instead inherits the
    /// ceiling it was just checked against unchanged (#772 rule 2) --
    /// `exec::use_`'s own call site picks which.
    pub fn with_document_tool_providers(
        &self,
        providers: std::collections::BTreeSet<String>,
        shell_commands: std::collections::BTreeSet<String>,
        is_generated: bool,
        generating_effect_path: String,
        allow_tools_available: bool,
    ) -> Frame {
        Frame {
            prefix: Rc::clone(&self.prefix),
            pass_indices: Rc::clone(&self.pass_indices),
            use_call_stack: Rc::clone(&self.use_call_stack),
            rebase: self.rebase.clone(),
            display_depth: self.display_depth,
            document_tool_providers: Rc::new(providers),
            document_shell_commands: Rc::new(shell_commands),
            document_is_generated: is_generated,
            generating_effect_path: Rc::new(generating_effect_path),
            allow_tools_available,
            bare_effect_chain: Rc::clone(&self.bare_effect_chain),
            scope_names: Rc::clone(&self.scope_names),
            in_body: self.in_body,
            library_pins: self.library_pins.clone(),
            stop_after: self.stop_after.clone(),
            answers: self.answers.clone(),
            stopped_by: self.stopped_by.clone(),
            plan_question: self.plan_question.clone(),
            began_again: self.began_again.clone(),
            first_started_at: self.first_started_at.clone(),
        }
    }

    /// The current document's own static tool providers (#772) -- the
    /// ceiling a nested generated child is judged against.
    pub fn document_tool_providers(&self) -> &std::collections::BTreeSet<String> {
        &self.document_tool_providers
    }

    /// The current document's own resolved shell allowlist (#772 rule 2).
    pub fn document_shell_commands(&self) -> &std::collections::BTreeSet<String> {
        &self.document_shell_commands
    }

    /// Whether the document currently executing is itself generated
    /// (#772 rule 2) -- see [`Frame::document_is_generated`]'s own field
    /// doc comment.
    pub fn document_is_generated(&self) -> bool {
        self.document_is_generated
    }

    /// The dotted path of the `use`/`reflector` effect that generated
    /// the document currently executing (#772) -- see
    /// [`Frame::generating_effect_path`]'s own field doc comment.
    pub fn generating_effect_path(&self) -> &str {
        &self.generating_effect_path
    }

    /// Whether a provider-ceiling refusal in the current document
    /// should name `allow_tools` as the fix (#772) -- see
    /// [`Frame::allow_tools_available`]'s own field doc comment.
    pub fn allow_tools_available(&self) -> bool {
        self.allow_tools_available
    }

    /// `core/effect_identity.py::call_path` -- *path*'s own pass
    /// placeholders resolved against this frame's own pass indices
    /// ([`EffectPath::resolve_passes`]), with the innermost
    /// `nested_container` prefix (if any) composed on in front, *path*'s
    /// own leading `prime` segment dropped first exactly as
    /// `_without_child_root` drops it. Feeds both `--events`'s own
    /// `path`/`dispatch` fields and [`crate::adapter::CallContext::path`]
    /// -- `effect_identity.py`'s own docstring: the two always
    /// coincide.
    ///
    /// `resolve_passes` fails only when *path* still carries a
    /// [`electricity_bytecode::PathSegment::Pass`] placeholder this
    /// frame's own [`Frame::pass_indices`] has no entry for yet --
    /// every real caller resolves a loop's own body path through
    /// [`Frame::with_pass`] before ever asking this frame for one of
    /// its paths, so that can only mean a caller bug (this used to
    /// fall back to *path* silently, placeholder segment and all, which would have
    /// shipped a malformed `--events` path instead of catching the
    /// bug that produced it). The `debug_assert!` below catches that
    /// in every debug build (every test in this workspace included);
    /// a release build still falls back to the unresolved *path*
    /// rather than panicking a real run over a cosmetic one.
    pub fn effect_path(&self, path: &EffectPath) -> EffectPath {
        let resolved = self.local_effect_path(path);
        if self.prefix.0.is_empty() {
            return resolved;
        }
        let mut segments = self.prefix.0.clone();
        segments.extend(resolved.without_child_root().0);
        EffectPath(segments)
    }

    /// *path*'s own pass placeholders resolved and [`Frame::rebase`]
    /// applied, but *without* this frame's own [`Frame::prefix`] composed
    /// on top -- [`Frame::effect_path`]'s own first half, giving the path
    /// *this* document's own text would show it
    /// (`core/store/store.py::Store.effect_path`'s own semantics on a
    /// `use`/decomposition child's fresh, unprefixed store), before
    /// [`Frame::effect_path`] composes the globally-namespaced prefix on
    /// top.
    fn local_effect_path(&self, path: &EffectPath) -> EffectPath {
        let resolved = path
            .resolve_passes(&self.pass_indices)
            .unwrap_or_else(|loop_id| {
                debug_assert!(
                    false,
                    "{path}: no pass index resolved yet for {loop_id:?} -- every caller must \
                 resolve a loop's own body path through Frame::with_pass before asking \
                 this frame for one of its paths"
                );
                path.clone()
            });
        self.apply_rebase(resolved)
    }

    /// [`Frame::rebase`]'s own prefix swap, applied to an already
    /// pass-resolved *path* -- a no-op (returns *path* unchanged) for
    /// every frame outside a reflector's inner dynamic, or for a path
    /// that doesn't start with any entry's own *from*. Walks the stack
    /// in reverse -- the *last* pushed (innermost) entry first -- so a
    /// nested reflector's own rewrite lands before the outer
    /// reflector's own rewrite re-checks the now-rewritten path against
    /// *its* own *from* in turn (this struct's own `rebase` field doc
    /// comment has the worked example).
    fn apply_rebase(&self, mut path: EffectPath) -> EffectPath {
        for (from, to) in self.rebase.iter().rev() {
            if path.0.len() >= from.0.len() && path.0[..from.0.len()] == from.0[..] {
                let mut segments = to.0.clone();
                segments.extend_from_slice(&path.0[from.0.len()..]);
                path = EffectPath(segments);
            }
        }
        path
    }

    /// A reflector's own inner-dynamic path rewrite (issue #506):
    /// every path this frame is ever asked to resolve that starts
    /// with *from* -- both *from* and *to* given in the same,
    /// not-yet-prefixed coordinate space [`Frame::effect_path`]'s own
    /// *resolved* local reaches right after pass-placeholder
    /// resolution, before this frame's own [`Frame::prefix`] composes
    /// on top -- gets that prefix replaced by *to* instead. *from*/
    /// *to* are resolved against this frame's own [`Frame::pass_indices`]
    /// immediately, not deferred to each later [`Frame::effect_path`]
    /// call, so a reflector compiled inside a named loop body (whose
    /// own path, and so every inner child's, still carries a
    /// [`electricity_bytecode::PathSegment::Pass`] placeholder at this
    /// point) rebases correctly: the caller passes the placeholder-
    /// bearing `from`/`to` straight through (no need to resolve them
    /// itself first), and this method resolves both exactly once,
    /// against the loop pass [`Frame::with_pass`] already set on
    /// *self* before the reflector ever ran.
    ///
    /// Composes with both other builders because it never touches
    /// [`Frame::prefix`]/[`Frame::pass_indices`] at all, only pushing
    /// one more entry onto whatever this frame's own [`Frame::rebase`]
    /// stack already carries: [`Frame::nested`] (a reflector inside a
    /// `use` child) still prefixes the *rebased* result afterward, in
    /// [`Frame::effect_path`]'s own order; [`Frame::with_pass`] (a
    /// reflector inside a named loop) has already resolved the loop's
    /// own placeholder into *this* frame's [`Frame::pass_indices`]
    /// before this call ever reads it; a reflector nested inside
    /// another reflector's own `effects:` calls this a second time on
    /// a frame whose own [`Frame::rebase`] already carries the outer
    /// reflector's own entry, which this pushes onto rather than
    /// replacing (this struct's own `rebase` field doc comment).
    pub fn rebased(&self, from: &EffectPath, to: &EffectPath) -> Frame {
        let from_resolved = from
            .resolve_passes(&self.pass_indices)
            .unwrap_or_else(|_| from.clone());
        let to_resolved = to
            .resolve_passes(&self.pass_indices)
            .unwrap_or_else(|_| to.clone());
        let mut stack = (*self.rebase).clone();
        stack.push((from_resolved, to_resolved));
        Frame {
            prefix: Rc::clone(&self.prefix),
            pass_indices: Rc::clone(&self.pass_indices),
            use_call_stack: Rc::clone(&self.use_call_stack),
            rebase: Rc::new(stack),
            display_depth: self.display_depth,
            document_tool_providers: Rc::clone(&self.document_tool_providers),
            document_shell_commands: Rc::clone(&self.document_shell_commands),
            document_is_generated: self.document_is_generated,
            generating_effect_path: Rc::clone(&self.generating_effect_path),
            allow_tools_available: self.allow_tools_available,
            bare_effect_chain: Rc::clone(&self.bare_effect_chain),
            scope_names: Rc::clone(&self.scope_names),
            in_body: self.in_body,
            library_pins: self.library_pins.clone(),
            stop_after: self.stop_after.clone(),
            answers: self.answers.clone(),
            stopped_by: self.stopped_by.clone(),
            plan_question: self.plan_question.clone(),
            began_again: self.began_again.clone(),
            first_started_at: self.first_started_at.clone(),
        }
    }

    /// `core/effect_identity.py::nested_container` -- the [`Frame`] a
    /// `use`/decomposition child's own freshly-compiled
    /// [`electricity_bytecode::Program`] runs under: its own prefix is
    /// *this* frame's [`Frame::effect_path`] of *path* (the `use`
    /// effect's own container path in the *parent* document), and its
    /// own [`Frame::pass_indices`] start over empty -- the child's own
    /// compiled paths carry no [`LoopId`] of the parent run's. The
    /// [`Frame::use_call_stack`] carries forward unchanged; a caller
    /// that is pushing a `use` effect's own name onto it chains
    /// [`Frame::push_use`] separately. [`Frame::display_depth`] carries
    /// forward unchanged -- issue #516 §4(c)'s "`use` child root
    /// `dynamic`" row is one level deeper than the `use` effect that
    /// spawned it, but that's [`crate::complexity::depth::use_child_root`]'s
    /// call site's own job ([`Frame::with_display_depth`], chained onto
    /// this call) to apply, not this method's -- every other builder on
    /// this struct carries the field forward the same way, and
    /// `use`/decomposition is the one case this crate's own table of
    /// child-depth rules lives outside `frame.rs` altogether.
    pub fn nested(&self, path: &EffectPath) -> Frame {
        Frame {
            prefix: Rc::new(self.effect_path(path)),
            pass_indices: Rc::new(HashMap::new()),
            use_call_stack: Rc::clone(&self.use_call_stack),
            rebase: Rc::new(Vec::new()),
            display_depth: self.display_depth,
            document_tool_providers: Rc::clone(&self.document_tool_providers),
            document_shell_commands: Rc::clone(&self.document_shell_commands),
            document_is_generated: self.document_is_generated,
            generating_effect_path: Rc::clone(&self.generating_effect_path),
            allow_tools_available: self.allow_tools_available,
            bare_effect_chain: Rc::clone(&self.bare_effect_chain),
            scope_names: Rc::clone(&self.scope_names),
            in_body: self.in_body,
            library_pins: self.library_pins.clone(),
            stop_after: self.stop_after.clone(),
            answers: self.answers.clone(),
            stopped_by: self.stopped_by.clone(),
            plan_question: self.plan_question.clone(),
            began_again: self.began_again.clone(),
            first_started_at: self.first_started_at.clone(),
        }
    }

    /// One more loop pass resolved -- no prefix push of its own
    /// (`core/effect_identity.py`'s own module doc comment: "a
    /// chain-flow loop pass needs no special handling here", and a
    /// `flow: tree` pass's own concurrent instances are already
    /// disambiguated by this same resolution once concretized, never by
    /// a [`Frame::nested`] prefix -- see this module's own doc comment).
    pub fn with_pass(&self, loop_id: LoopId, index: u32) -> Frame {
        let mut indices = (*self.pass_indices).clone();
        indices.insert(loop_id, index);
        Frame {
            prefix: Rc::clone(&self.prefix),
            pass_indices: Rc::new(indices),
            use_call_stack: Rc::clone(&self.use_call_stack),
            rebase: self.rebase.clone(),
            display_depth: self.display_depth,
            document_tool_providers: Rc::clone(&self.document_tool_providers),
            document_shell_commands: Rc::clone(&self.document_shell_commands),
            document_is_generated: self.document_is_generated,
            generating_effect_path: Rc::clone(&self.generating_effect_path),
            allow_tools_available: self.allow_tools_available,
            bare_effect_chain: Rc::clone(&self.bare_effect_chain),
            scope_names: Rc::clone(&self.scope_names),
            in_body: self.in_body,
            library_pins: self.library_pins.clone(),
            stop_after: self.stop_after.clone(),
            answers: self.answers.clone(),
            stopped_by: self.stopped_by.clone(),
            plan_question: self.plan_question.clone(),
            began_again: self.began_again.clone(),
            first_started_at: self.first_started_at.clone(),
        }
    }

    /// `core/use.py`'s own `parent_stack + [identity]` -- a fresh
    /// `Vec`, never the parent's own mutated in place (this module's
    /// own doc comment on why that would be wrong for a concurrent
    /// sibling branch). *identity* is the child document's own
    /// identity (this struct's own field doc comment), computed by the
    /// caller the same way `core/use.py::_load_child_orch` computes
    /// *identity* -- never the `use` effect's own name.
    pub fn push_use(&self, identity: String) -> Frame {
        let mut stack = (*self.use_call_stack).clone();
        stack.push(identity);
        Frame {
            prefix: Rc::clone(&self.prefix),
            pass_indices: Rc::clone(&self.pass_indices),
            use_call_stack: Rc::new(stack),
            rebase: self.rebase.clone(),
            display_depth: self.display_depth,
            document_tool_providers: Rc::clone(&self.document_tool_providers),
            document_shell_commands: Rc::clone(&self.document_shell_commands),
            document_is_generated: self.document_is_generated,
            generating_effect_path: Rc::clone(&self.generating_effect_path),
            allow_tools_available: self.allow_tools_available,
            bare_effect_chain: Rc::clone(&self.bare_effect_chain),
            scope_names: Rc::clone(&self.scope_names),
            in_body: self.in_body,
            library_pins: self.library_pins.clone(),
            stop_after: self.stop_after.clone(),
            answers: self.answers.clone(),
            stopped_by: self.stopped_by.clone(),
            plan_question: self.plan_question.clone(),
            began_again: self.began_again.clone(),
            first_started_at: self.first_started_at.clone(),
        }
    }

    /// Every child document identity currently on the call stack,
    /// outermost first -- the `use` effect's own cycle check: a
    /// path-`use`'s resolved path or an inline `use`'s own inline form, never a
    /// `use` effect's name.
    pub fn use_call_stack(&self) -> &[String] {
        &self.use_call_stack
    }

    /// The path of the document whose steps run, links followed: that of the
    /// enclosing one for an inline `use` or a plan.
    pub(crate) fn document(&self) -> Option<PathBuf> {
        let mut used = self.use_call_stack.iter().rev();
        let file = used.find(|identity| !identity.starts_with("inline:"));
        file.map(PathBuf::from)
            .or_else(|| self.library_pins.0.borrow().document.clone())
    }

    /// `core/templates.py::push_bare_effect_scope`, ported: one more
    /// enclosing effect container pushed onto [`Frame::bare_effect_
    /// chain`]. *own_name* is this container's own name (a dynamic's
    /// own `self.defn.name` -- always `"prime"` for a document's real
    /// root or a `use`/decomposition child's own isolated root,
    /// `"inner"` for a reflector's own inner dynamic, or a nested
    /// dynamic's own declared name); *own_effect_names* is its own
    /// body-and-`finally:` effect names.
    ///
    /// *isolated* starts a brand new chain rooted at *own_name* alone,
    /// sharing nothing with whatever chain this frame already carries
    /// -- a document executed via `use`, a reflector or a
    /// decomposition plan has its own isolated state and its own
    /// effect names, unrelated to its caller's. `exec::dynamic::
    /// execute_dynamic`'s own callers pass this exactly where
    /// `core/dynamic.py::DynamicRuntime.execute`'s own `ctx_override is
    /// None` does: the document's real root, and every call that
    /// starts a brand new, independent program execution -- never a
    /// plain nested `dynamic:` effect inside the same chain/tree, which
    /// always nests under whatever chain is already running. Otherwise
    /// (*isolated* `false`) this container also nests at *own_name*
    /// alone, never a dotted path built from an ancestor's own name --
    /// `exec::dynamic::execute_dynamic` widens the live `CtxChain` with
    /// exactly this one flat key (*own_name* -> this dynamic's own
    /// node) on every nested dynamic, so the live node stays reachable
    /// this way through a loop body, an `if` branch or a tree branch,
    /// where the canonical dotted spelling computed from an ancestor's
    /// own path would not be (#778; matches `push_bare_effect_
    /// scope`'s own `(own_name, own_effect_names), *chain`).
    pub fn with_bare_effect_scope(
        &self,
        own_name: &str,
        own_effect_names: std::collections::BTreeSet<String>,
        isolated: bool,
    ) -> Frame {
        let own_effect_names = Rc::new(own_effect_names);
        let new_chain = if isolated {
            vec![(own_name.to_string(), own_effect_names)]
        } else {
            let mut chain = vec![(own_name.to_string(), own_effect_names)];
            chain.extend(self.bare_effect_chain.iter().cloned());
            chain
        };
        Frame {
            prefix: Rc::clone(&self.prefix),
            pass_indices: Rc::clone(&self.pass_indices),
            use_call_stack: Rc::clone(&self.use_call_stack),
            rebase: self.rebase.clone(),
            display_depth: self.display_depth,
            document_tool_providers: Rc::clone(&self.document_tool_providers),
            document_shell_commands: Rc::clone(&self.document_shell_commands),
            document_is_generated: self.document_is_generated,
            generating_effect_path: Rc::clone(&self.generating_effect_path),
            allow_tools_available: self.allow_tools_available,
            bare_effect_chain: Rc::new(new_chain),
            scope_names: Rc::clone(&self.scope_names),
            in_body: self.in_body,
            library_pins: self.library_pins.clone(),
            stop_after: self.stop_after.clone(),
            answers: self.answers.clone(),
            stopped_by: self.stopped_by.clone(),
            plan_question: self.plan_question.clone(),
            began_again: self.began_again.clone(),
            first_started_at: self.first_started_at.clone(),
        }
    }

    /// The bare-sibling-reference fallback chain this frame currently
    /// carries (issue #778) -- see [`Frame::bare_effect_chain`]'s own
    /// field doc comment. Nearest enclosing container first.
    pub fn bare_effect_chain(&self) -> &[(String, Rc<std::collections::BTreeSet<String>>)] {
        &self.bare_effect_chain
    }

    /// The path of the container that is running, from the top.
    pub(crate) fn scope_names(&self) -> &[String] {
        &self.scope_names
    }

    pub(crate) fn in_body(&self) -> bool {
        self.in_body
    }

    /// This frame, for what runs in the container at *names*.
    pub(crate) fn with_scope_names(&self, names: Vec<String>) -> Frame {
        Frame {
            scope_names: Rc::new(names),
            in_body: false,
            ..self.clone()
        }
    }

    /// This frame, for what runs in the container *name* of this one.
    pub(crate) fn within(&self, name: &str) -> Frame {
        let mut names = (*self.scope_names).clone();
        names.push(name.to_string());
        self.with_scope_names(names)
    }

    pub(crate) fn stop_after(&self) -> Option<&StopAfter> {
        self.stop_after.as_deref()
    }

    /// This frame, for a run that ends after the step of *stop_after*.
    pub(crate) fn until(&self, stop_after: Option<Rc<StopAfter>>) -> Frame {
        Frame {
            stop_after,
            ..self.clone()
        }
    }

    /// This frame, for a run that has *answers*.
    pub(crate) fn answered_by(mut self, answers: Option<Rc<Answers>>) -> Frame {
        self.answers = answers;
        self
    }

    pub(crate) fn answers(&self) -> Option<&Answers> {
        self.answers.as_deref()
    }

    /// This frame, for a `finally:` of what *token* stops.
    pub(crate) fn cleaning_up(mut self, token: &CancellationToken) -> Frame {
        self.stopped_by.get_or_insert_with(|| token.clone());
        self
    }

    /// In a `finally:`, the token that says if the run was stopped.
    pub(crate) fn stopped_by(&self) -> Option<&CancellationToken> {
        self.stopped_by.as_ref()
    }

    /// `core/resume.py::beginning_again`: this frame, for what is in a container that a
    /// resumed run always begins again. The outermost one says *why*.
    pub(crate) fn beginning_again(mut self, why: impl FnOnce() -> String) -> Frame {
        self.began_again.get_or_insert_with(|| why().into());
        self
    }

    /// `core/resume.py::restarting`: the same for the group or the `use` *name*, if it has
    /// `resume: restart`.
    pub(crate) fn restarting(self, name: &str, mode: ResumeMode) -> Frame {
        match mode {
            ResumeMode::Continue => self,
            ResumeMode::Restart => {
                self.beginning_again(|| format!("'{name}' has 'resume: restart' and began again"))
            }
        }
    }

    pub(crate) fn began_again(&self) -> &str {
        let unknown = "what is around it began again";
        self.began_again.as_deref().unwrap_or(unknown)
    }

    /// This frame, for a run that goes on with one that began at *first*.
    pub(crate) fn first_started_at(mut self, first: Option<&str>) -> Frame {
        self.first_started_at = first.map(Rc::from);
        self
    }

    /// `core/resume.py::first_started_at`.
    pub(crate) fn since(&self) -> Option<&str> {
        self.first_started_at.as_deref()
    }

    /// This frame, for the planning of a reflector.
    pub(crate) fn planning(mut self, question: Rc<PlanQuestion>) -> Frame {
        self.plan_question = Some(question);
        self
    }

    /// *asked* is what the prompt at *path* sends.
    pub(crate) fn note_question(&self, path: &EffectPath, asked: &str) {
        if let Some(question) = &self.plan_question {
            if question.path == *path {
                *question.sent.borrow_mut() = Some(asked.to_string());
            }
        }
    }

    /// This frame, for the effects of an `if` branch or a loop's body.
    pub(crate) fn for_a_body(&self) -> Frame {
        Frame {
            in_body: true,
            ..self.clone()
        }
    }
}

impl Default for Frame {
    fn default() -> Self {
        Frame::root()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_bytecode::PathSegment;

    fn path(segments: &[&str]) -> EffectPath {
        EffectPath(
            segments
                .iter()
                .map(|s| PathSegment::Name(s.to_string()))
                .collect(),
        )
    }

    fn pin(name: &str, commit: Option<&str>, at: &str) -> Value {
        let folder = commit.unwrap_or("folder");
        let keys = [
            ("ref", Value::from(name)),
            ("source", Value::from("s")),
            ("path", Value::Str(format!("{folder}/{name}"))),
            ("sha", commit.map_or(Value::None, Value::from)),
            ("resolved_at", Value::from(at)),
        ];
        Value::Dict(keys.map(|(key, value)| (Value::from(key), value)).into())
    }

    #[test]
    fn a_library_entry_is_on_the_runs_list_once_however_deep_it_was_used() {
        let run = Frame::root();
        // The run itself has used none yet.
        let child = run.nested(&path(&["prime", "kid"]));
        let deeper = child.nested(&path(&["prime", "kid"]));
        deeper.library_pins().record(pin("deep", None, "1"));
        run.library_pins().record(pin("a", None, "2"));
        child.library_pins().record(pin("a", None, "3"));
        child.library_pins().record(pin("deep", None, "4"));
        let expected = [pin("deep", None, "1"), pin("a", None, "2")];
        assert_eq!(run.library_pins().list(), expected);
        assert_eq!(run.library_pins().warnings(), [""; 0]);
    }

    #[test]
    fn a_resumed_run_says_once_that_an_entry_is_at_another_commit() {
        let same = pin("same", Some("1111111111"), "1");
        let moved = pin("moved", Some("1111111111"), "1");
        let folder = pin("folder", None, "1");
        let saved = Value::List(vec![same.clone(), moved.clone(), folder.clone()]);
        let pins = LibraryPins::going_on_from(Some(&saved), None);
        let moved_now = pin("moved", Some("2222222222"), "2");
        for used in [
            &pin("same", Some("1111111111"), "2"),
            &moved_now,
            &moved_now,
            &pin("folder", None, "2"),
        ] {
            pins.record(used.clone());
        }
        assert_eq!(pins.list(), [same, moved, folder, moved_now]);
        let warned = "use 'moved': it is at commit 2222222 now; \
                      the run that is being resumed used 1111111.";
        assert_eq!(pins.warnings(), [warned]);
    }

    #[test]
    fn root_frame_leaves_an_ordinary_named_path_unchanged() {
        // Named container (`Store.child(name)`): a `dynamic`/`if` child's
        // own compiled path is already globally absolute, so the root
        // frame -- empty prefix, empty pass map -- must hand it back
        // byte-for-byte. This is the guarantee that keeps every M0
        // `--events` case identical: M0 never calls `Frame::nested`/
        // `Frame::with_pass`, so every path it ever resolves takes this
        // branch.
        let p = path(&["prime", "outer", "answer"]);
        assert_eq!(Frame::root().effect_path(&p), p);
    }

    #[test]
    fn with_pass_resolves_a_named_loop_pass() {
        // `loop.py:1398`'s own `store.child(iter_key)` -- a named loop's
        // pass placeholder resolves to `iter_<N>`, composed into the
        // path exactly where the placeholder sat, no prefix push
        // involved.
        let loop_id = LoopId(0);
        let mut p = EffectPath::root().push_name("shots");
        p = p.push_pass(loop_id).push_name("describe");
        let frame = Frame::root().with_pass(loop_id, 2);
        assert_eq!(
            frame.effect_path(&p).to_string(),
            "prime.shots.iter_2.describe"
        );
    }

    #[test]
    #[should_panic(expected = "no pass index resolved yet")]
    #[cfg(debug_assertions)]
    fn effect_path_with_no_pass_index_resolved_yet_panics_in_debug() {
        // A caller asking for a
        // loop body's own path before `Frame::with_pass` has resolved
        // that pass is a caller bug, not a legitimate path shape -- the
        // `debug_assert!` catches it here rather than silently handing
        // back a path with the placeholder segment still in it.
        let loop_id = LoopId(0);
        let p = EffectPath::root()
            .push_name("shots")
            .push_pass(loop_id)
            .push_name("describe");
        let _ = Frame::root().effect_path(&p);
    }

    #[test]
    fn with_pass_disambiguates_concurrent_tree_flow_passes() {
        // A `flow: tree` loop's own concurrent passes share one compiled
        // body (one `LoopId` placeholder for all of them) -- each
        // branch's own `Frame::with_pass` call (never `Frame::nested`)
        // is what tells two concurrently-dispatched passes' identically
        // *shaped* paths apart.
        let loop_id = LoopId(0);
        let p = EffectPath::root()
            .push_name("lp")
            .push_pass(loop_id)
            .push_name("step");
        let first = Frame::root().with_pass(loop_id, 0);
        let second = Frame::root().with_pass(loop_id, 1);
        assert_eq!(first.effect_path(&p).to_string(), "prime.lp.iter_0.step");
        assert_eq!(second.effect_path(&p).to_string(), "prime.lp.iter_1.step");
    }

    #[test]
    fn nested_composes_a_use_childs_own_root_path_onto_the_parent() {
        // `use`/decomposition child: the child's own compiled Program
        // starts fresh at `prime` -- `nested_container(store, use_name)`
        // with the child root stripped.
        let use_path = EffectPath::root().push_name("outer").push_name("fetch");
        let frame = Frame::root().nested(&use_path);
        let child_root = EffectPath::root();
        assert_eq!(
            frame.effect_path(&child_root).to_string(),
            "prime.outer.fetch"
        );
        let child_leaf = EffectPath::root().push_name("answer");
        assert_eq!(
            frame.effect_path(&child_leaf).to_string(),
            "prime.outer.fetch.answer"
        );
    }

    #[test]
    fn nested_composes_to_arbitrary_depth() {
        // A `use` child nested inside another `use` child: the
        // docstring's own "nesting composes to arbitrary depth" case.
        let outer_use = EffectPath::root().push_name("a");
        let frame1 = Frame::root().nested(&outer_use);
        let inner_use = EffectPath::root().push_name("b");
        let frame2 = frame1.nested(&inner_use);
        let leaf = EffectPath::root().push_name("answer");
        assert_eq!(frame2.effect_path(&leaf).to_string(), "prime.a.b.answer");
    }

    #[test]
    fn rebased_rewrites_the_matching_prefix() {
        // The reflector's own seam: an inner effect compiled at
        // `<refl>.<step>` (never `<refl>.inner.<step>` -- the compiler
        // never emits that segment) must report the run-time path
        // `<refl>.inner.<step>`.
        let refl = EffectPath::root().push_name("plan_it");
        let frame = Frame::root().rebased(&refl, &refl.push_name("inner"));
        let refl_own_path = refl.clone();
        assert_eq!(
            frame.effect_path(&refl_own_path).to_string(),
            "prime.plan_it.inner"
        );
        let step = refl.push_name("propose_steps");
        assert_eq!(
            frame.effect_path(&step).to_string(),
            "prime.plan_it.inner.propose_steps"
        );
    }

    #[test]
    fn rebased_leaves_an_unrelated_path_untouched() {
        let refl = EffectPath::root().push_name("plan_it");
        let frame = Frame::root().rebased(&refl, &refl.push_name("inner"));
        let sibling = EffectPath::root().push_name("other");
        assert_eq!(frame.effect_path(&sibling).to_string(), "prime.other");
    }

    #[test]
    fn rebased_composes_with_nested_a_reflector_inside_a_use_child() {
        // A reflector running inside a `use` child: the child's own
        // `Frame::nested` prefix must still land in front of the
        // rebased `inner` segment, in `effect_path`'s own order
        // (rebase first, prefix second).
        let use_path = EffectPath::root().push_name("outer").push_name("fetch");
        let child_frame = Frame::root().nested(&use_path);
        let refl = EffectPath::root().push_name("plan_it");
        let frame = child_frame.rebased(&refl, &refl.push_name("inner"));
        let step = refl.push_name("propose_steps");
        assert_eq!(
            frame.effect_path(&step).to_string(),
            "prime.outer.fetch.plan_it.inner.propose_steps"
        );
    }

    #[test]
    fn rebased_composes_with_with_pass_a_reflector_inside_a_named_loop() {
        // A reflector inside a named loop body: the loop's own pass
        // index must already be resolved (`Frame::with_pass`, applied
        // by the loop before the reflector ever runs) by the time
        // `rebased`'s own `from`/`to` -- which still carry the loop's
        // `Pass` placeholder -- are themselves resolved.
        let loop_id = LoopId(0);
        let refl = EffectPath::root()
            .push_name("shots")
            .push_pass(loop_id)
            .push_name("plan_it");
        let frame = Frame::root()
            .with_pass(loop_id, 2)
            .rebased(&refl, &refl.push_name("inner"));
        let step = refl.push_name("propose_steps");
        assert_eq!(
            frame.effect_path(&step).to_string(),
            "prime.shots.iter_2.plan_it.inner.propose_steps"
        );
    }

    #[test]
    fn rebased_composes_with_itself_a_reflector_nested_in_another_reflector() {
        // An inner reflector ("ir") inside an outer reflector's own
        // effects: -- compile_reflector's own scope choice means IR's
        // own compiled path is outer.ir (never outer.inner.ir: the
        // issue's own "Inner effects are compiled in scope <refl>, not
        // <refl>.inner" rule applies at every nesting depth), so IR's
        // own rebased call -- on the frame the outer reflector already
        // built -- must push its own entry onto that frame's own
        // stack rather than replacing the outer's entry (PR #510: a
        // single Option field
        // here used to lose the outer rewrite entirely, reporting
        // prime.outer.ir.inner.propose_steps instead of Python's own
        // prime.outer.inner.ir.inner.propose_steps).
        let outer = EffectPath::root().push_name("outer");
        let outer_frame = Frame::root().rebased(&outer, &outer.push_name("inner"));
        let ir = outer.push_name("ir");
        let frame = outer_frame.rebased(&ir, &ir.push_name("inner"));
        let step = ir.push_name("propose_steps");
        assert_eq!(
            frame.effect_path(&step).to_string(),
            "prime.outer.inner.ir.inner.propose_steps"
        );
    }

    #[test]
    fn transparent_unnamed_containers_need_no_new_segment() {
        // An unnamed `if`/`dynamic`/loop never gets its own `push_name`
        // at compile time (`electricity-compiler`'s own `own_path`
        // falls through to the parent's path unchanged) -- so there is
        // nothing for `Frame` to do here beyond the identity case
        // already covered above; this test only pins that an unnamed
        // child's path (indistinguishable, at this layer, from its
        // parent's) still round-trips.
        let parent = path(&["prime", "outer"]);
        assert_eq!(Frame::root().effect_path(&parent), parent);
    }

    #[test]
    fn root_frame_has_display_depth_zero() {
        assert_eq!(Frame::root().display_depth(), 0);
    }

    #[test]
    fn with_display_depth_overrides_only_that_field() {
        let frame = Frame::root().with_pass(LoopId(0), 3).with_display_depth(5);
        assert_eq!(frame.display_depth(), 5);
        assert_eq!(frame.with_display_depth(0).display_depth(), 0);
    }

    #[test]
    fn nested_carries_display_depth_forward_unchanged() {
        // A `use`/decomposition child's own root `dynamic` is one level
        // deeper (issue #516 §4(c)) -- but that's applied at the call
        // site (`crate::complexity::depth::use_child_root`, chained
        // through `with_display_depth`), not by `nested` itself.
        let use_path = EffectPath::root().push_name("fetch");
        assert_eq!(Frame::root().nested(&use_path).display_depth(), 0);
        let bumped = Frame::root().with_display_depth(2);
        assert_eq!(bumped.nested(&use_path).display_depth(), 2);
    }

    #[test]
    fn rebased_with_pass_and_push_use_all_preserve_display_depth() {
        let frame = Frame::root().with_display_depth(4);
        let refl = EffectPath::root().push_name("plan_it");
        assert_eq!(
            frame
                .rebased(&refl, &refl.push_name("inner"))
                .display_depth(),
            4
        );
        assert_eq!(frame.with_pass(LoopId(0), 1).display_depth(), 4);
        assert_eq!(frame.push_use("a.yml".to_string()).display_depth(), 4);
    }

    #[test]
    fn push_use_extends_a_fresh_stack_not_the_parents_own() {
        let base = Frame::root();
        let child = base.push_use("child.yml".to_string());
        assert_eq!(base.use_call_stack(), &[] as &[String]);
        assert_eq!(child.use_call_stack(), &["child.yml".to_string()]);
    }

    #[test]
    fn two_sibling_tree_branches_using_the_same_child_see_no_false_cycle() {
        // `core/use.py:856-871`'s own
        // concern -- a *shared*, mutated-in-place call stack would let
        // one tree-flow branch's own push become visible to a sibling
        // branch as a false ancestor. `Frame::push_use` instead extends
        // a fresh `Vec` per call, off the *same* parent frame, so two
        // sibling branches that each `use` the identical child document
        // never see each other's own push at all.
        let parent = Frame::root();
        let left = parent.push_use("child.yml".to_string());
        let right = parent.push_use("child.yml".to_string());
        assert_eq!(left.use_call_stack(), &["child.yml".to_string()]);
        assert_eq!(right.use_call_stack(), &["child.yml".to_string()]);
        assert_eq!(parent.use_call_stack(), &[] as &[String]);
        // Neither sibling's own identity shows up twice -- each one's
        // own stack has exactly the one push it made itself.
        assert_eq!(left.use_call_stack().len(), 1);
        assert_eq!(right.use_call_stack().len(), 1);
    }

    #[test]
    fn a_real_cycle_is_detected_by_the_identity_already_being_on_the_stack() {
        // A real cycle: the same child document reached a second time
        // on one call path (not two siblings -- one branch nesting into
        // itself). The identity the `use` effect's own cycle check
        // compares against is already on `Frame::use_call_stack` by the time the
        // same child is about to be pushed again.
        let root = Frame::root();
        let one_level = root.push_use("a.yml".to_string());
        let two_levels = one_level.push_use("b.yml".to_string());
        let identity = "a.yml".to_string();
        assert!(two_levels.use_call_stack().contains(&identity));
    }

    fn names(items: &[&str]) -> std::collections::BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn with_bare_effect_scope_isolated_starts_a_fresh_chain_rooted_at_own_name() {
        // #778: an isolated root (`use`/decomposition/reflector's own
        // child) shares nothing with whatever chain the caller already
        // carries -- the new chain has exactly the one entry.
        let parent = Frame::root().with_bare_effect_scope("outer", names(&["a"]), true);
        let child = parent.with_bare_effect_scope("prime", names(&["b"]), true);
        assert_eq!(
            child.bare_effect_chain(),
            &[("prime".to_string(), std::rc::Rc::new(names(&["b"])))]
        );
    }

    #[test]
    fn with_bare_effect_scope_nested_resolves_through_its_own_self_alias_not_a_dotted_path() {
        // #778: a non-isolated (nested) entry's own chain key
        // is its bare self-alias (`own_name`), never a dotted path
        // computed from the parent entry's own path -- `format!("
        // {parent_path}.{own_name}")` would miss the live node while
        // the nested dynamic runs inside a loop body, an `if` branch,
        // or a tree branch, where the canonical dotted spelling isn't
        // the chain's own live top-level key.
        let root = Frame::root().with_bare_effect_scope("prime", names(&["a"]), true);
        let nested = root.with_bare_effect_scope("d", names(&["x"]), false);
        let chain = nested.bare_effect_chain();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].0, "d");
        assert_eq!(chain[1].0, "prime");
    }

    #[test]
    fn with_bare_effect_scope_nested_twice_keeps_every_entry_at_its_own_self_alias() {
        let root = Frame::root().with_bare_effect_scope("prime", names(&["a"]), true);
        let outer = root.with_bare_effect_scope("outer", names(&["x"]), false);
        let inner = outer.with_bare_effect_scope("inner", names(&["y"]), false);
        let paths: Vec<&str> = inner
            .bare_effect_chain()
            .iter()
            .map(|(path, _)| path.as_str())
            .collect();
        assert_eq!(paths, vec!["inner", "outer", "prime"]);
    }
}
