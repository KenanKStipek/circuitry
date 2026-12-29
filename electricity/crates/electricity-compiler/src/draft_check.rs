//! What a check says of a document that has no file: the text that a model has
//! just written, or one that a run has in its state. It is what Circuitry's
//! `validate_yaml` tool says (`plugins/validate_yaml.py::_validate_document`):
//! what `cof check` calls an error or a warning about the document itself, in the
//! same words. What depends on the computer is neither.

use crate::finding::{Code, Finding, messages};
use crate::use_children::missing_refs;
use crate::{
    DocumentOrigin, compile_document, compose, library, lint, pipeline, provider_names, structural,
};
use electricity_value::{Dict, Value};

/// What [`check_draft`] found, as sentences. No errors means valid.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DraftCheck {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Checks *document*. *runtime* is the run's own configuration: a library or an
/// alias of an adapter that it has is one that the document may name. Without
/// *run_compile*, the compiler is left out.
pub fn check_draft(document: &Value, run_compile: bool, runtime: &Value) -> DraftCheck {
    let (unknown_errors, unknown_warnings) = structural::unknown_keys(document);
    let mut warnings = lint::lint_findings(document);
    warnings.extend(unknown_warnings);
    let mut warnings = messages(warnings);
    let errors = errors_of(
        document,
        unknown_errors,
        run_compile,
        runtime,
        &mut warnings,
    );
    DraftCheck { errors, warnings }
}

/// The errors of the first check that has some, in the order of `cof check`. What
/// it has to warn about on the way goes to *warnings*.
fn errors_of(
    document: &Value,
    unknown_errors: Vec<Finding>,
    run_compile: bool,
    runtime: &Value,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let errors = structural::structural_findings(document, unknown_errors);
    if !errors.is_empty() {
        return messages(errors);
    }
    if let Some(error) = name_syntax_error(document) {
        return messages(vec![error]);
    }
    let errors = provider_names::unknown_tool_findings(document);
    if !errors.is_empty() {
        return messages(errors);
    }

    if run_compile {
        let origin = DocumentOrigin::Generated;
        let program = match compile_document(document, &origin) {
            Ok(program) => program,
            Err(err) => return vec![format!("Compile error: {err}")],
        };
        let siblings = compose::tree_sibling_warnings(document, &origin, &program.prompts);
        warnings.extend(messages(siblings));
    }

    let own_runtime = get(document, "runtime").filter(|it| it.as_dict().is_some());
    warnings.extend(messages(lint::splitting_merge_findings(
        document,
        own_runtime,
    )));
    let aliases = adapters_of(runtime, own_runtime);
    warnings.extend(messages(provider_names::misspelled_adapters(
        document,
        Some(&aliases),
    )));

    let errors = pipeline::setting_errors(document, own_runtime);
    if !errors.is_empty() {
        return errors;
    }
    // With a mistake in the configuration of the libraries, nothing is known
    // about what they have.
    let missing = missing_refs(document, library::came_in(runtime), Some(runtime));
    let (absorbed, missing): (Vec<_>, Vec<_>) = missing
        .unwrap_or_default()
        .into_iter()
        .partition(|problem| problem.is_absorbed);
    warnings.extend(absorbed.into_iter().map(|problem| problem.message));
    missing.into_iter().map(|problem| problem.message).collect()
}

/// `core/document_check.py::name_syntax_error`: why the top-level `name:`
/// template does not parse.
fn name_syntax_error(document: &Value) -> Option<Finding> {
    let reason = electricity_template::template_syntax_error(get(document, "name")?.as_str()?)?;
    let message = format!("name: malformed Mustache template: {reason}");
    Some(Finding::at("name", Code::TemplateSyntax, message))
}

/// A `runtime:` block with the adapters of both. A name that is an alias in the
/// configuration is no misspelling.
fn adapters_of(runtime: &Value, own_runtime: Option<&Value>) -> Value {
    let mut adapters = Dict::new();
    for block in [Some(runtime), own_runtime].into_iter().flatten() {
        let named = get(block, "adapters").and_then(Value::as_dict);
        for (name, settings) in named.into_iter().flatten() {
            adapters.insert(name.clone(), settings.clone());
        }
    }
    let mut block = Dict::new();
    block.insert(Value::from("adapters"), Value::Dict(adapters));
    Value::Dict(block)
}

fn get<'a>(mapping: &'a Value, key: &str) -> Option<&'a Value> {
    mapping.as_dict()?.get(&Value::from(key))
}
