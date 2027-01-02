//! electricity-compiler: the load-and-check pipeline and compiler for
//! electricity orchestrations (issue #408's Scope section).
//!
//! This crate ports, in order: loading a document ([`load`]), its
//! structural checks ([`structural`], [`electricity_value::difflib`], [`schema_instance`]),
//! compilation to [`electricity_bytecode::Program`] ([`compile`],
//! [`state_ns`], [`groups`], [`cycles`]), the compile-time half of #406
//! ([`compose`], [`prompt_files`], [`digest`]), and the two entry points
//! that reproduce Circuitry's two surfaces ([`pipeline`]).
//!
//! # Modules (issue #408)
//!
//! Each module below ports a disjoint part of Circuitry's own
//! load-and-check pipeline and has landed — see each module's own
//! header for which Circuitry source it ports:
//!
//! | Module | Circuitry source |
//! |---|---|
//! | [`load`] | `cli/orchestration_loader.py` |
//! | [`structural`] | `core/document_check.py` (orchestrates [`electricity_value::difflib`]/[`schema_instance`]) |
//! | [`electricity_value::difflib`] | `difflib.get_close_matches` (Python stdlib) |
//! | [`schema_instance`] | the `Value` -> schema-instance conversion |
//! | [`pipeline`] | `cli/runtime_shim.py` (`validate`/`run`, and `core/concurrency.py`'s config-parsing errors) |
//! | [`project_root`] | `core/prompt_files.py::default_project_root` |
//! | [`compile`] (`containers`/`leaves`) | `core/compiler.py` |
//! | [`state_ns`] | `core/state_ns.py` |
//! | [`groups`] | `core/compiler.py`'s `unknown_concurrency_group_errors` (an effect's `group:` reference; the `max_concurrency`/`concurrency_groups` config-parsing errors are [`pipeline`]'s) |
//! | [`cycles`] | `core/cycle_check.py` |
//! | [`compose`] | `core/prompt_compose.py` (composition checks) |
//! | [`prompt_files`] | `core/prompt_files.py` |
//! | [`overrides`] (#518) | `core/compiler.py::apply_effect_overrides`/`_overlay_effect`/`_disable_subtree` |
//! | [`digest`] | `core/prompt_compose.py::document_content_digest` |
//! | [`document_text`] (#1130) | `core/document_text.py`, `cli/run_as.py` |
//! | [`draft_check`] (#1180) | `plugins/validate_yaml.py::_validate_document` |
//! | [`bundled`] (#1045) | `cli/registry.py`, with Circuitry's own library inside the binary |
//! | [`library_sources`] (#1045) | `cli/library_sources.py`, `cli/github_source.py`, `core/library_ref.py` |
//! | [`library`] | `cli/document_consent.py` |
//! | [`lint`] (#428) | `core/lint.py::lint_orchestration` |
//! | [`tool_param_check`] (#1179) | `core/tool_param_check.py` |
//!
//! # Known divergences
//!
//! - `.toon` documents are refused outright (an electricity-specific
//!   message: convert to YAML or JSON) — Circuitry's own TOON support
//!   has no Rust-side port.
//! - The `jsonschema` crate's `oneOf` failures don't append Circuitry's
//!   own "best match" suffix.
//! - [`schema_instance`]'s conversion of a `Date`/`DateTime`/`Bytes`/
//!   `NaN`/`Infinity` value fails every `"type"` keyword exactly the way
//!   Python's own `isinstance` verdict would (including `"object"` --
//!   `electricity-schema`'s own overridden `"type"` keyword, not this
//!   crate's marker representation alone -- see that module's own doc
//!   comment), except one narrow, live case: `minimum`/`maximum` against
//!   an `Infinity`/`-Infinity` value only vacuously pass rather than
//!   enforcing a finite bound (e.g. `threshold: .inf` passes here, a
//!   `maximum` error in Python) -- a deliberate, documented trade-off
//!   against a panic risk in the `jsonschema` crate itself (same doc
//!   comment), not an inert gap.
//! - [`electricity_schema::json_path_from_pointer`]'s non-string-key
//!   location: decoded back exactly for an `int`/`bool` key (`1:` ->
//!   `[1]`, `yes:` -> `[True]`). For any other hashable non-string key
//!   (a float, `None`, a date/datetime, bytes), Python's own `json_path`
//!   raises `TypeError` instead, collapsing the whole structural check
//!   into one error rather than this location's own -- not reproduced
//!   here (`schema_instance`'s own doc comment has the full rationale);
//!   the location instead falls back to a non-empty, best-effort quoted
//!   rendering of the key's own `repr()` text.
//! - [`pipeline::pre_state_checks`]'s `runtime.complexity`/
//!   `runtime.persistence` validation (`resolve_complexity_settings`/
//!   `build_persistence_backend`'s own pre-structural checks) is
//!   [`electricity_config::validate_complexity`]/[`electricity_config::
//!   validate_persistence`]'s own port (issue #431) -- neither
//!   backend subsystem itself (complexity routing/decomposition,
//!   persistence backends) has an IR representation *in this crate*,
//!   so only their *validation* is ported here, not their behaviour.
//!   Complexity scoring/routing/decomposition's own behaviour runs in
//!   `electricity_vm::complexity::score_and_route` and `electricity_vm::
//!   decompose::maybe_decompose`, called from `exec/prompt.rs` (issues
//!   #516 and #522);
//!   persistence (`--resume`, state-snapshot backends) has no run
//!   behaviour anywhere yet -- `runtime.persistence` is still refused
//!   outright (M2-G).
//! - [`structural::schema_errors`] sorts multiple simultaneous schema
//!   violations by `(location, message)`, not Circuitry's own `str(err)`
//!   order (third-party `jsonschema` text from a different
//!   implementation) -- see that function's own doc comment.
//! - [`compile::containers`]'s [`compile::containers::compile_effects_in_scope`]
//!   rejects more than `MAX_COMPILE_DEPTH` (128) nested effect
//!   containers with its own distinct error. Circuitry has no fixed
//!   limit of its own: its YAML loader and its schema-instance check
//!   each raise Python's `RecursionError` at a caller-dependent depth,
//!   well before `compile_orchestration`'s own stack frames would
//!   (`compile::containers`'s own module docs have the measured
//!   numbers).
//! - [`cycles`]'s own non-UTF-8-content gap: a `use` child that isn't
//!   valid UTF-8 is treated as unreadable (an empty document, never a
//!   cycle edge through it), where Circuitry's own `load_orch` raises
//!   an uncaught `UnicodeDecodeError` ([`cycles`]'s own module docs).
//! - [`compile::coerce::py_int`]/[`compile::coerce::py_float`]: a value
//!   of the wrong Python type (one schema validation would
//!   already have rejected) coerces to `0`/`0.0` rather than raising,
//!   so this compiler never panics on it ([`compile::coerce`]'s own
//!   module docs).
//! - A handful of narrower whitespace/Unicode divergences, declined as
//!   out of scope (PR #415): the
//!   `\x1c`-`\x1f` control characters Python's `str.strip()`/`.isspace()`
//!   treat as whitespace but Rust's `char::is_whitespace` does not
//!   ([`compose`]'s own module docs); [`compile::names`]'s own
//!   `iter_<n>`-reserved-pattern check is ASCII-digit-only, where
//!   Circuitry's `re.fullmatch(r"iter_\d+", name)` matches any Unicode
//!   decimal digit; [`state_ns`]'s own `iter_template_strings` silently
//!   drops a non-string leaf under a checked field rather than
//!   reporting it, matching `core/state_ns.py::_iter_template_strings`'s
//!   own `isinstance(str)` guard exactly, but still a narrower overall
//!   behavior than Circuitry's, since nothing later reports that leaf
//!   either; a declared `use.inputs: {}` and an absent `inputs` compile
//!   identically here, where Circuitry's schema instance
//!   distinguishes the two; and an unknown chat-message `role` value
//!   (unreachable today -- the schema's `role` is a closed enum).
//! - [`prompt_files`]'s confinement-root resolve: `core/prompt_files.py::
//!   resolve_prompt_file_path` lets the confinement root's own `Path.
//!   resolve(strict=False)` raise an *uncaught* `RuntimeError` (only the
//!   candidate path's own resolve is wrapped in a `PromptFileError`) --
//!   a latent bug, reachable only by a confinement root itself behind a
//!   symlink *loop* (on CPython 3.11, `Path.resolve(strict=False)` only
//!   raises there; a merely dangling/broken chain with no cycle resolves
//!   fine, leaving the missing target as a literal trailing path
//!   segment). This port wraps both resolves the same way, as a
//!   [`CompileError`] rather than an uncaught panic (Rust has no
//!   equivalent of letting an arbitrary exception type propagate out of
//!   a `Result`-returning function); not pinned by a corpus case, since
//!   the exact OS error text this produces is errno-message dependent
//!   even in CPython itself.
//! - A prompt file that exists but cannot be read (permission denied,
//!   say) reports the OS error text verbatim after "could not be
//!   read: " -- `std::io::Error`'s own `Display`, which never matches
//!   Python's `OSError.__str__` word for word (e.g. Rust's `Permission
//!   denied (os error 13)` vs. Python's `[Errno 13] Permission denied:
//!   '<path>'`). Only the Circuitry-owned prefix in front of it is
//!   pinned exactly by a corpus case; the OS-specific suffix is
//!   compared by location only (DESIGN.md §1, §12).
//! - [`pipeline`]'s `int()`/`float()`/boolean emulation for a CLI
//!   `-e` text value accepts only ASCII digits and strips only its own
//!   ASCII whitespace set (`is_python_strip_whitespace`, same
//!   divergence as the file-emptiness check above) -- where CPython's
//!   own `int()`/`float()`/`str.strip()` accept any Unicode
//!   `Nd`-category decimal digit and the full `str.isspace()` set. No
//!   exact Unicode `Nd` table exists anywhere in this workspace to
//!   port against; a `-e` value made of non-ASCII decimal digits
//!   (e.g. Arabic-Indic digits) reports electricity's own "could not
//!   be converted"/"is not a boolean" text where `cof run` would
//!   accept it.

pub mod bundled;
mod child_check;
pub mod compile;
pub mod compose;
pub mod cycles;
pub mod digest;
pub mod document_text;
pub mod draft_check;
pub mod file_cache;
mod finding;
pub mod groups;
pub mod inspect;
pub mod library;
pub mod library_sources;
pub mod lint;
pub mod load;
pub mod overrides;
mod path_lint;
pub mod pipeline;
pub mod profile;
pub mod project_root;
pub mod prompt_files;
pub mod provider_names;
pub mod questions;
pub mod reflector_prime;
pub mod schema_instance;
pub mod state_ns;
pub mod structural;
pub mod tool_param_check;
mod tool_params;
pub mod use_children;

pub use compile::compile_document;
pub use compose::inline_as_written;
pub use digest::{document_content_digest, legacy_document_sha256};
pub use document_text::{DocumentText, Entry};
pub use inspect::{InspectOptions, Inspection, inspect};
pub use lint::lint_warnings;
pub use load::load_document;
pub use pipeline::{
    Loaded, apply_declared_inputs, build_input_namespace, build_input_namespace_best_effort,
    check_for_run, check_report, merged_runtime_block, post_state_checks, pre_input_checks,
    pre_state_checks, prepare_document, prepare_text, seeded_input_namespace,
};
pub use structural::{structural_errors, unknown_key_warnings};

use electricity_bytecode::OwnNames;
use electricity_value::Value;
use std::fmt;
use std::path::PathBuf;

/// Where a document came from (`core/compiler.py`'s
/// `document_dir`/`confinement_root` parameters to `compile_orchestration`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentOrigin {
    /// A document with a real file of its own: its directory, and the
    /// confinement root a `{file: ...}` prompt source must stay inside.
    File {
        document_dir: PathBuf,
        confinement_root: PathBuf,
    },
    /// A document with a real file of its own that is *limited*, not the
    /// user's own: one from the library cache directory, or a `use` child
    /// of a limited parent (a child of a trusted parent is
    /// [`DocumentOrigin::File`]). It resolves `{file: ...}` exactly like
    /// [`DocumentOrigin::File`]; the one difference is a prompt's
    /// `file: {from: ...}` (issue #578), whose `within` must stay inside
    /// `confinement_root` here.
    LimitedFile {
        document_dir: PathBuf,
        confinement_root: PathBuf,
    },
    /// The user's own document as a text that is read from nowhere: one in
    /// an editor ([`inspect`]). Trusted like [`DocumentOrigin::File`]; a
    /// `{file: ...}` is checked as it is written, never opened.
    Text,
    /// A text that will be the user's own document, but has no file yet: what
    /// `validate_yaml` checks. Trusted like [`DocumentOrigin::File`]; `file:` is
    /// a compile error, as there is no folder to look in.
    Draft,
    /// Generated at run time (a reflector/decompose plan, a `use:
    /// inline` child) or with no path at all — `file:` is a compile
    /// error against this origin.
    Generated,
}

impl DocumentOrigin {
    /// The document's own directory and the project a `{file: ...}` must stay
    /// inside, for any origin with a file of its own.
    pub fn file_dirs(&self) -> Option<(&std::path::Path, &std::path::Path)> {
        match self {
            DocumentOrigin::File {
                document_dir,
                confinement_root,
            }
            | DocumentOrigin::LimitedFile {
                document_dir,
                confinement_root,
            } => Some((document_dir, confinement_root)),
            DocumentOrigin::Text | DocumentOrigin::Draft | DocumentOrigin::Generated => None,
        }
    }

    /// Whether the document is the user's own, not a limited one.
    pub(crate) fn trusted(&self) -> bool {
        matches!(
            self,
            DocumentOrigin::File { .. } | DocumentOrigin::Text | DocumentOrigin::Draft
        )
    }

    /// Whether a `{file: ...}` in it can mean a file at all.
    pub(crate) fn may_name_files(&self) -> bool {
        !matches!(self, DocumentOrigin::Draft | DocumentOrigin::Generated)
    }
}

/// A compile-time error from [`compile_document`] — Circuitry's own
/// message, word for word (issue #408's Goal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError(pub String, pub(crate) Box<finding::Mistake>);

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for CompileError {}

/// The exact error text a `cof run` of a document reports — the
/// [`check_for_run`] half of issue #408's two entry points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunCheckError {
    /// Structural or concurrency-group errors: formatted as
    /// `Orchestration validation failed:\n  - ...`.
    Structural(Vec<String>),
    /// A `compile_document` error's raw message, unprefixed.
    Compile(String),
    /// Prompt composition errors (compile-time half of #406): formatted
    /// as `Prompt composition errors:\n  - ...`.
    Composition(Vec<String>),
    /// A `use` cycle: `Cycle: a → b → a`, already formatted.
    Cycle(String),
    /// The pipeline step that would have produced one of
    /// the variants above isn't implemented yet.
    NotImplemented(String),
}

impl fmt::Display for RunCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunCheckError::Structural(errors) => {
                write!(f, "Orchestration validation failed:")?;
                for error in errors {
                    write!(f, "\n  - {error}")?;
                }
                Ok(())
            }
            RunCheckError::Compile(message) => write!(f, "{message}"),
            RunCheckError::Composition(errors) => {
                write!(f, "Prompt composition errors:")?;
                for error in errors {
                    write!(f, "\n  - {error}")?;
                }
                Ok(())
            }
            RunCheckError::Cycle(message) => write!(f, "{message}"),
            RunCheckError::NotImplemented(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for RunCheckError {}

/// Options shared by [`check_report`] and [`check_for_run`] — the
/// `skip_preflight`/`trust_document` flags `cli/runtime_shim.py`'s
/// `validate`/`run` both take, plus what the pipeline needs from the
/// *config file* itself (issue #408's Scope section): its own
/// `runtime:` block, merged under the document's own (document wins
/// key by key).
/// `None` — the default, and what every golden corpus case runs
/// with, since Circuitry's own ground truth always calls
/// `validate`/`run` with `config=None` — behaves exactly like an
/// empty config: the merged runtime is just the document's own
/// `runtime:` block, unchanged. Populated by the `electricity` CLI
/// alone, from the `config.json` positional argument.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckOptions {
    pub skip_preflight: bool,
    pub trust_document: bool,
    pub config_runtime: Option<Value>,
    /// The CLI's `-e key=value` pairs, as given, text — in command-line
    /// order, with a later occurrence of a key replacing an earlier
    /// one's *value* but not its position (`IndexMap::insert`'s own
    /// behavior on a repeated key, matching Python's `dict.__setitem__`
    /// exactly: `cli/app.py::_parse_env_vars`'s `result[key] = parsed`
    /// keeps a repeated key at its first position, last value wins).
    /// Empty by default, so every existing caller and golden corpus
    /// case behaves as it did before this field existed —
    /// [`pipeline::check_interface_inputs_error`] reduces to its old,
    /// always-empty-input-namespace behavior when this is empty.
    pub inputs: indexmap::IndexMap<String, String>,
    /// A loaded `--profile`'s own `inputs:` (issue #495) --
    /// the base layer under *inputs* in the `input` namespace: a
    /// profile key comes first in key order, an `-e` value for the
    /// same key wins but keeps the profile key's position, and an
    /// `-e`-only key follows (`cli/runtime_shim.py::run`, `merged =
    /// dict(profile.inputs); merged.update(input_ns)`). Already
    /// resolved `Value`s (a profile's own YAML, not CLI text), unlike
    /// *inputs* -- never sniffed/re-stringified the way an `-e` value
    /// is. Empty by default, so every existing caller is unaffected.
    pub profile_inputs: indexmap::IndexMap<String, Value>,
    /// The tools and adapters of the app that will run the document
    /// (`electricity::Host::names`), which are then no mistakes.
    pub own_names: OwnNames,
}

/// Matches `runtime_shim.validate(...)`'s return shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}
