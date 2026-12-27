//! `core/large_prompt.py`: a prompt that is far too large says so (issue
//! #1093). It is still sent; `meta.warnings` names its size and the largest
//! value in it, by the path the document writes.

use crate::RunContext;
use crate::compose::render_with_composition;
use crate::params::ParamsCtx;
use electricity_bytecode::effects::{DispatchFile, PromptContent, PromptOp, Role};
use std::collections::BTreeSet;

pub(crate) const LARGE_PROMPT_BYTES: usize = 1024 * 1024;

/// `(path, a tag that renders to its value alone)` for every value *template*
/// names, the ones of its declared prompts in their place (`_tags`).
fn tags<'a>(
    template: &'a str,
    declared: &'a indexmap::IndexMap<String, String>,
    seen: &mut BTreeSet<&'a str>,
    found: &mut Vec<(&'a str, String)>,
) {
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        if let Some((_, length)) = electricity_template::quoted_at(&rest[start..]) {
            rest = &rest[start + length..];
            continue;
        }
        let Some((is_partial, path, after)) = value_tag(&rest[start + 2..]) else {
            rest = &rest[start + 1..];
            continue;
        };
        rest = after;
        match declared.get(path) {
            Some(text) if is_partial => {
                if seen.insert(path) {
                    tags(text, declared, seen, found);
                }
            }
            _ if is_partial => found.push((path, format!("{{{{> {path}}}}}"))),
            _ => found.push((path, format!("{{{{{{{path}}}}}}}"))),
        }
    }
}

/// `_VALUE_TAG` after its two braces: whether it is a `{{> name}}`, its path,
/// and what follows its closing brace.
fn value_tag(text: &str) -> Option<(bool, &str, &str)> {
    let blank = |c| c == ' ' || c == '\t';
    let inner = text.strip_prefix(['{', '&', '#', '>']).unwrap_or(text);
    let inner = inner.trim_start_matches(blank);
    let end = inner
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
        .filter(|end| *end > 0 && !inner.starts_with(['.', '-']))?;
    let after = inner[end..].trim_start_matches(blank).strip_prefix('}')?;
    Some((text.starts_with('>'), &inner[..end], after))
}

/// The warning for *prompt_sent*, or `None` when it isn't too large.
/// *messages* are what `render_prompt` gave beside it.
pub(crate) fn large_prompt_warning<R: ParamsCtx>(
    prompt: &PromptOp,
    prompt_sent: &str,
    messages: &[(Role, String)],
    root: &R,
    run_ctx: &RunContext<'_>,
) -> Option<String> {
    if prompt_sent.len() <= LARGE_PROMPT_BYTES {
        return None;
    }
    let file = |source: &DispatchFile, text: &str| {
        let named = format!("the file that {} names", source.path_from);
        (named, text.len())
    };
    let mut named: Vec<(String, usize)> = Vec::new();
    let mut templates: Vec<&str> = Vec::new();
    match &prompt.content {
        PromptContent::Template(text) => templates.push(&text.source),
        PromptContent::TemplateFile(source) => named.push(file(source, prompt_sent)),
        PromptContent::Messages(sources) => {
            for (message, (_, text)) in sources.iter().zip(messages) {
                match &message.file {
                    Some(source) => named.push(file(source, text)),
                    None => templates.push(&message.content.source),
                }
            }
        }
    }
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for template in templates {
        tags(template, run_ctx.declared_prompts, &mut seen, &mut found);
    }
    for (path, tag) in found {
        // Not every one is a tag for the prompt itself, which rendered: `{{{> x}}}`.
        let Ok(value) = render_with_composition(
            &tag,
            root,
            run_ctx.declared_prompts,
            run_ctx.effect_names,
            "template",
            false,
        ) else {
            continue;
        };
        named.push((path.to_string(), value.len()));
    }
    let mut warning = format!(
        "the prompt has {} of text, more than most models read",
        megabytes(prompt_sent.len())
    );
    // The first of several as large, as Python's `max` gives.
    let largest = named.iter().rev().max_by_key(|(_, size)| *size);
    if let Some((path, size)) = largest.filter(|(_, size)| *size > 0) {
        warning.push_str(&format!(
            "; the largest value in it is {path}, with {}",
            megabytes(*size)
        ));
    }
    Some(warning)
}

fn megabytes(size: usize) -> String {
    format!("{:.1} MB", size as f64 / LARGE_PROMPT_BYTES as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_a_template_names_is_found_in_order() {
        let declared =
            indexmap::IndexMap::from([("intro".to_string(), "{{a.b}} {{> intro}}".to_string())]);
        let mut found = Vec::new();
        tags(
            "{{ x }} {{{y.0}}} {{& z }} {{#list}}{{.}}{{/list}} {{^no}}{{/no}} {{> intro}}{{> intro}} {{>find}} {{! note }} {{{{q}}}}",
            &declared,
            &mut BTreeSet::new(),
            &mut found,
        );
        let paths: Vec<&str> = found.iter().map(|(path, _)| *path).collect();
        assert_eq!(paths, ["x", "y.0", "z", "list", "a.b", "find", "q"]);
        assert_eq!(found[0].1, "{{{x}}}");
        assert_eq!(found[5].1, "{{> find}}");

        let mut found = Vec::new();
        let quoted = electricity_template::as_template("{{x}} {{", false) + "{{y}}";
        tags(&quoted, &declared, &mut BTreeSet::new(), &mut found);
        assert_eq!(found, [("y", "{{{y}}}".to_string())]);
    }
}
