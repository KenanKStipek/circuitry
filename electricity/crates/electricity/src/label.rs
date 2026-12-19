//! A run's label: the document's own top-level `name:` template, or
//! `--label` (#752, #908). Ports `circuitry.core.label` byte for byte: the same
//! cleaning rules, the same render-failure-warns-and-continues contract.
//! `clean_label`/`MAX_LABEL_LENGTH` live in `electricity_template` (an
//! effect's own `label:`, #861, shares the same cleaning rules through
//! `electricity_vm`'s own effect-label render, which this module's own
//! run-label render never calls into and vice versa).
//!
//! `name:`'s own syntax (does it parse as Mustache) is checked only by
//! `cof check` (`core/document_check.py::name_syntax_error`); electricity
//! has no `check` subcommand of its own. A malformed template that reaches
//! a run anyway -- an unchecked file, or `electricity run` itself -- is a
//! [`render_document_label`] warning, never a failure of
//! [`crate::run::run_orchestration`]'s own hard-fail gate.

use electricity_template::render_template_with_escape;
pub use electricity_template::{MAX_LABEL_LENGTH, clean_label};
use electricity_value::{Dict, Value};

/// Render the document's own top-level `name:` against a context
/// holding only this run's resolved `input.*` -- nothing else has run
/// yet (#752). Returns `(label, warning)`: *label* is `None` when
/// *label_template* isn't a non-empty string, or the rendered+cleaned
/// text was empty; *warning* is set, with *label* `None`, when
/// rendering raised (malformed template or any other render failure) --
/// `core/label.py::render_document_label`, ported.
pub fn render_document_label(
    label_template: Option<&str>,
    input_namespace: Value,
) -> (Option<String>, Option<String>) {
    let Some(template) = label_template.filter(|t| !t.is_empty()) else {
        return (None, None);
    };
    let mut root_dict = Dict::new();
    root_dict.insert(Value::Str("input".to_string()), input_namespace);
    let root = Value::Dict(root_dict);
    // escape: false -- a label is display text in a terminal or a log,
    // not HTML, the same reasoning that turned escaping off for prompt
    // text (#397).
    match render_template_with_escape(template, &root, "name", false) {
        Ok(rendered) => {
            let cleaned = clean_label(&rendered);
            if cleaned.is_empty() {
                (None, None)
            } else {
                (Some(cleaned), None)
            }
        }
        Err(err) => (
            None,
            Some(format!("{err}; the run continues without a name.")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_document_label_renders_against_input_only() {
        let mut input = Dict::new();
        input.insert(
            Value::Str("ticket".to_string()),
            Value::Str("42".to_string()),
        );
        let (label, warning) =
            render_document_label(Some("ticket {{input.ticket}}"), Value::Dict(input));
        assert_eq!(label, Some("ticket 42".to_string()));
        assert_eq!(warning, None);
    }

    #[test]
    fn render_document_label_missing_input_renders_empty_no_label() {
        let (label, warning) =
            render_document_label(Some("{{input.ticket}}"), Value::Dict(Dict::new()));
        assert_eq!(label, None);
        assert_eq!(warning, None);
    }

    #[test]
    fn render_document_label_none_or_empty_is_no_label_no_warning() {
        let (label, warning) = render_document_label(None, Value::Dict(Dict::new()));
        assert_eq!(label, None);
        assert_eq!(warning, None);

        let (label, warning) = render_document_label(Some(""), Value::Dict(Dict::new()));
        assert_eq!(label, None);
        assert_eq!(warning, None);
    }

    #[test]
    fn render_document_label_malformed_template_warns_once_no_label() {
        let (label, warning) = render_document_label(Some("{{#open"), Value::Dict(Dict::new()));
        assert_eq!(label, None);
        let warning = warning.expect("a malformed template warns");
        assert!(warning.starts_with("name: "));
        assert!(warning.contains("malformed Mustache template"));
        assert!(warning.ends_with("the run continues without a name."));
    }

    #[test]
    fn render_document_label_does_not_html_escape() {
        let mut input = Dict::new();
        input.insert(
            Value::Str("raw".to_string()),
            Value::Str("R&D \"fix\" <x> 'y'".to_string()),
        );
        let (label, warning) = render_document_label(Some("{{input.raw}}"), Value::Dict(input));
        assert_eq!(label, Some("R&D \"fix\" <x> 'y'".to_string()));
        assert_eq!(warning, None);
    }

    #[test]
    fn render_document_label_cleans_the_result() {
        let mut input = Dict::new();
        input.insert(Value::Str("a".to_string()), Value::Str("x".to_string()));
        input.insert(Value::Str("b".to_string()), Value::Str("y".to_string()));
        let (label, warning) =
            render_document_label(Some("  {{input.a}}\t{{input.b}}  "), Value::Dict(input));
        assert_eq!(label, Some("x y".to_string()));
        assert_eq!(warning, None);
    }
}
