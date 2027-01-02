//! The human-readable text a [`crate::Refusal`] renders as -- moved out
//! of `electricity` (lib)'s own `src/lib.rs` (issue #448)
//! so a mid-run refusal (a freshly-compiled `use` child
//! that [`crate::first_unsupported`] rejects once its own path is
//! actually reached) can report the exact same
//! preview-marker phrasing an up-front refusal already does, without
//! `electricity-vm` depending on the `electricity` (lib) crate itself
//! (DESIGN.md §2's own dependency direction: `vm` never depends on the
//! top crate that in turn depends on it).
//!
//! [`VERSION`] is this crate's own `CARGO_PKG_VERSION`, which --
//! `version.workspace = true` in every crate's own `Cargo.toml` -- is
//! always the same string `electricity` (lib)'s own `VERSION` const
//! is, so [`format_refusal`]'s own output is unchanged from before this
//! move (every existing CLI/refusal test keeps passing unmodified).

use crate::refusal::{Refusal, RefusalReason};
use electricity_value::Value;

/// This crate's own version -- see this module's own doc comment for
/// why it is always identical to `electricity` (lib)'s own `VERSION`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The stable substring every preview refusal carries (issue #476):
/// matched in lockstep by the conformance harness's own
/// `PREVIEW_MESSAGE_MARKER`, osi's e2e test, and this crate's,
/// `electricity` (lib)'s and `electricity-tools`' own tests. Every
/// refusal message below, `electricity::format_config_refusal`, and
/// `electricity_tools::fs::preview_marker_codec_error` build their
/// text around this one constant, so the marker can only ever change
/// in one place per language.
pub const PREVIEW_MARKER: &str = "is a preview and can't run this orchestration";

/// `electricity_bytecode::RefusalReason` -> the human-readable half of
/// the refusal message [`format_refusal`] builds (issue #431:
/// "the refusal message keeps the existing preview marker phrase
/// and adds the effect path and the reason").
pub fn refusal_reason_text(reason: &RefusalReason) -> String {
    match reason {
        RefusalReason::Prompt => "a prompt effect".to_string(),
        RefusalReason::Loop => "a loop effect".to_string(),
        RefusalReason::Use => "a use effect".to_string(),
        RefusalReason::Reflector => "a reflector effect".to_string(),
        RefusalReason::Yield => "a yield effect".to_string(),
        RefusalReason::ModelCondition => "an if/while condition in mode: model".to_string(),
        RefusalReason::ModelExpect => "an expect: in mode: model".to_string(),
        RefusalReason::DeclaredPrompts => "a document that declares prompts:".to_string(),
        RefusalReason::UnsupportedToolProvider(provider) => {
            format!("a tool effect with provider {provider:?}")
        }
        RefusalReason::DocumentAdapter(adapter) => format!(
            "a document that names adapter {adapter:?}, and electricity does not run preflight checks yet"
        ),
        RefusalReason::DecompositionEnabled => {
            "a run whose effective config enables complexity decomposition".to_string()
        }
        RefusalReason::UnsupportedAdapter(name) => format!(
            "a prompt effect naming adapter {name:?}, which this build of electricity has no builder for"
        ),
        RefusalReason::SecretReference => {
            "a tool effect whose params name a secret ({secret: ...})".to_string()
        }
        RefusalReason::HttpSaveTo => "an http effect with save_to".to_string(),
    }
}

/// The exact text an up-front refusal reports: the preview marker
/// phrase (kept so the conformance runner's "refusal keeps the preview
/// marker" skip rule keeps working), the effect path, and the reason.
pub fn format_refusal(refusal: &Refusal) -> String {
    format!(
        "electricity {VERSION} {PREVIEW_MARKER}: {} is {}; use `cof run` instead",
        refusal.path,
        refusal_reason_text(&refusal.reason)
    )
}

/// The preview-marker refusal for a document/config that configures
/// persistence or recorders (issue #431's "Out of scope"
/// section: "refused with the preview marker, after the step-6/9
/// validation" -- PR #441) -- *reason* names what was
/// configured ("runtime.persistence"/"runtime.record_to (...)"). No
/// `EffectPath` to report, unlike [`format_refusal`]'s own per-effect
/// refusals: this is a run-level setting, not a node in the compiled
/// tree.
pub fn format_config_refusal(reason: &str) -> String {
    format!(
        "electricity {VERSION} {PREVIEW_MARKER}: {reason} is not \
         supported until a later milestone; use `cof run` instead"
    )
}

/// `recorders/address.py::as_name`: *text*, which should be the name of a recorder, for a
/// message. An address or a setting in its place can have a password in it.
pub fn recorder_name(text: &str) -> String {
    let is_no_name = ["://", "@", "="].iter().any(|sign| text.contains(sign));
    if is_no_name { "?" } else { text }.to_string()
}

/// `recorders/address.py::looks_like_a_key`: a part of *text* is long, with letters and digits,
/// as no kind of recorder is called.
pub fn looks_like_a_key(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| {
            part.len() >= 16
                && part.contains(|c: char| c.is_ascii_digit())
                && part.contains(|c: char| c.is_ascii_alphabetic())
        })
}

/// What [`format_config_refusal`] is told about a document's `plugins:`.
pub fn runtime_plugins_reason(plugins: &[Value]) -> String {
    let names: Vec<String> = plugins
        .iter()
        .map(|plugin| recorder_name(&plugin.py_str()))
        .collect();
    format!("plugins ({})", names.join(", "))
}

/// What [`format_config_refusal`] is told about `runtime.record_to`, with the kinds in it.
pub fn recorders_reason(kinds: &[String]) -> String {
    if kinds.is_empty() {
        return "runtime.record_to".to_string();
    }
    format!("runtime.record_to ({})", kinds.join(", "))
}

/// The adapters Circuitry knows and electricity has no builder for, ever.
/// A run asks its own adapter registry; this list is for a caller without
/// one, and a test in `electricity` (lib) keeps the two the same.
pub const PERMANENTLY_REFUSED_ADAPTERS: &[&str] = &["litellm"];

/// The preview-marker refusal for a Circuitry-known adapter name this
/// build has no builder for at all (issue #495) --
/// unlike [`format_config_refusal`]'s own "later milestone" phrasing,
/// this one never promises electricity will run it eventually: as of
/// issue #539, `litellm` is the only such name (it embeds the Python
/// `litellm` package, which electricity neither embeds nor
/// reimplements), and stays refused for good.
pub fn format_permanent_adapter_refusal(name: &str) -> String {
    format!(
        "electricity {VERSION} {PREVIEW_MARKER}: adapter '{name}' has no \
         electricity builder and is refused permanently; use `cof run` instead"
    )
}

/// The same preview-marker phrasing as [`format_refusal`], for a
/// refusal found *mid-run* rather than up front -- a freshly-compiled
/// `use` child whose own path the static walker could never see ahead
/// of time (`electricity_vm::VmError::Refused`). *child_label*
/// names the child document the way `cli/allowlist.py::check_allowlist`'s
/// own `f"use child {label}: {denial}"` already does for the same kind
/// of per-child reporting, so a user sees the same wording for a
/// static allowlist denial and a mid-run capability refusal of the
/// same child.
pub fn format_refused_child(child_label: &str, refusal: &Refusal) -> String {
    format!(
        "electricity {VERSION} {PREVIEW_MARKER}: use child {child_label}: {} is {}; use `cof run` instead",
        refusal.path,
        refusal_reason_text(&refusal.reason)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::EffectPath;

    #[test]
    fn format_refusal_names_the_path_and_reason() {
        let refusal = Refusal {
            path: EffectPath::root().push_name("step"),
            reason: RefusalReason::Loop,
        };
        let text = format_refusal(&refusal);
        assert!(text.starts_with(&format!("electricity {VERSION} {PREVIEW_MARKER}: ")));
        assert!(text.contains("prime.step is a loop effect"));
        assert!(text.ends_with("use `cof run` instead"));
    }

    #[test]
    fn format_refused_child_names_the_child_and_the_path() {
        let refusal = Refusal {
            path: EffectPath::root().push_name("step"),
            reason: RefusalReason::Use,
        };
        let text = format_refused_child("child.yaml", &refusal);
        assert!(text.contains("use child child.yaml: prime.step is a use effect"));
    }
}
