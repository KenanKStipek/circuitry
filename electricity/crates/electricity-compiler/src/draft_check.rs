//! What a check says of a document that has no file: the text that a model has
//! just written, or one that a run has in its state. It is what Circuitry's
//! `validate_yaml` tool says (`plugins/validate_yaml.py::_validate_document`):
//! what `cof check` calls an error or a warning about the document itself, in the
//! same words. What depends on the computer is neither.

use crate::finding::{Code, Finding, messages};
use crate::use_children::missing_refs;
use crate::{
    DocumentOrigin, compile_document, compose, document_rules, library, lint, pipeline,
    provider_names, structural, tool_param_check,
};
use electricity_value::Value;

/// What [`check_draft`] found, as sentences. No errors means valid.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DraftCheck {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Checks *document*. *runtime* is the run's own configuration: a library or an
/// alias of an adapter that it has is one that the document may name. The
/// document's own `runtime:` goes over it, as in a run. Without *run_compile*,
/// the compiler is left out.
pub fn check_draft(document: &Value, run_compile: bool, runtime: &Value) -> DraftCheck {
    let (unknown_errors, unknown_warnings) = structural::unknown_keys(document);
    let mut warnings = lint::lint_findings(document);
    warnings.extend(unknown_warnings);
    let mut warnings = messages(warnings);
    let mut errors = errors_of(
        document,
        unknown_errors,
        run_compile,
        runtime,
        &mut warnings,
    );
    if errors.is_empty() && document_rules::has_rules(document) {
        let own_runtime = get(document, "runtime").filter(|it| it.as_dict().is_some());
        let merged = electricity_config::merge_runtime(Some(runtime), own_runtime);
        let came_in = library::came_in(runtime);
        errors = document_rules::rule_errors(document, None, came_in, merged.as_ref());
    }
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

    let mut compiled = None;
    if run_compile {
        // The user's own, as for `cof check` (#1269): whoever drafts a document
        // saves it and runs it by its path.
        let origin = match get(runtime, library::CHECKS_A_PLAN_KEY) {
            Some(_) => DocumentOrigin::Generated,
            None => DocumentOrigin::Draft,
        };
        let program = match compile_document(document, &origin) {
            Ok(program) => program,
            Err(err) => return vec![format!("Compile error: {err}")],
        };
        let siblings = compose::tree_sibling_warnings(document, &origin, &program.prompts);
        warnings.extend(messages(siblings));
        compiled = Some(program);
    }
    let params = tool_param_check::tool_param_findings(document, &|_| false);
    warnings.extend(messages(params.warnings));
    if !params.errors.is_empty() {
        return messages(params.errors);
    }

    // The settings that the document would run with: its own over the run's.
    let own_runtime = get(document, "runtime").filter(|it| it.as_dict().is_some());
    let merged = electricity_config::merge_runtime(Some(runtime), own_runtime);
    let merged = merged.as_ref();
    let splits = lint::splitting_merge_findings(document, merged);
    warnings.extend(messages(splits));
    let adapters = provider_names::misspelled_adapters(document, merged);
    warnings.extend(messages(adapters));

    let mut errors = pipeline::setting_errors(document, merged);
    if let (true, Some(program)) = (errors.is_empty(), &compiled) {
        errors = pipeline::unknown_groups_of(document, program, merged);
    }
    if !errors.is_empty() {
        return errors;
    }
    // Libraries of its own are folders of the user's: a library's document isn't
    // told what is in them.
    let came_in = library::came_in(runtime);
    let has_own_libraries = own_runtime.is_some_and(|own| get(own, "library").is_some());
    if came_in.is_some() && has_own_libraries {
        return Vec::new();
    }
    let missing = match missing_refs(document, came_in, merged) {
        Ok(missing) => missing,
        Err(message) if has_own_libraries => return vec![message],
        // A mistake in the configuration isn't one of the document.
        Err(_) => return Vec::new(),
    };
    let (absorbed, missing): (Vec<_>, Vec<_>) =
        missing.into_iter().partition(|problem| problem.is_absorbed);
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

fn get<'a>(mapping: &'a Value, key: &str) -> Option<&'a Value> {
    mapping.as_dict()?.get(&Value::from(key))
}
