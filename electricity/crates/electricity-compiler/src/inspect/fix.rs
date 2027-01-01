//! The one edit that puts a problem right, where there is a single clear one.
//! A wrong one is worse than none. `core/problems.py` follows the same rules.

use super::Fix;
use super::place::At;
use crate::finding::{Correction, StateName};
use crate::state_ns::{NAMESPACES, declared_input_names, root_effect_names};
use crate::{compose, structural};
use electricity_value::Value;
use electricity_value::pycompat::py_strip;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// The edit of *key*, or else of its *value*, in *mapping*.
pub(super) fn of_pair(
    mapping: &At<'_>,
    key: &At<'_>,
    value: &At<'_>,
    correction: &Correction,
    document: &Value,
) -> Option<Fix> {
    let name = match correction {
        Correction::Rename(name) => name,
        Correction::ToolOfAKind { tool, kind } => return tool_of_a_kind(mapping, tool, kind),
        _ => return of_value(value, correction, document),
    };
    // The new name may be there already: only its author knows which is meant.
    if mapping.get(name).is_some() {
        return None;
    }
    key.edit(0..key.text()?.len(), name.clone())
}

pub(super) fn of_value(at: &At<'_>, correction: &Correction, document: &Value) -> Option<Fix> {
    let text = at.text()?;
    match correction {
        Correction::Rename(_) | Correction::ToolOfAKind { .. } => None,
        Correction::Replace(new) => at.edit(0..text.len(), new.clone()),
        Correction::Rewrite(range, new) => at.edit(range.clone(), new.clone()),
        Correction::BareInput(tag) => {
            let name = text.get(tag.clone())?;
            at.edit(tag.clone(), format!("input.{name}"))
        }
        Correction::StateName(name) => {
            let start = only_place_of(name, text)?;
            let end = start + name.written.len();
            let new = state_name(name, &text[end..], document)?;
            at.edit(start..end, new)
        }
    }
}

/// One edit for both places, with all that is between them.
fn tool_of_a_kind(step: &At<'_>, tool: &str, kind: &str) -> Option<Fix> {
    let (provider, params) = (step.get("provider")?.value, step.get("params")?.value);
    if params.through_alias || params.get("kind").is_some() {
        return None;
    }
    let source = step.source();
    let first = params.first_own_key()?;
    let line = source[..first].rfind('\n').map_or(0, |end| end + 1);
    let before = &source[line..first];
    let kind = if source[params.range.start..].starts_with('{') {
        let quote = if source[first..].starts_with('"') {
            "\""
        } else {
            ""
        };
        format!("{quote}kind{quote}: {quote}{kind}{quote}, ")
    } else if before.trim().is_empty() {
        format!("kind: {kind}\n{before}")
    } else {
        return None;
    };
    let mut edits = [
        (
            provider.written_at(0..provider.text()?.len())?,
            tool.to_string(),
        ),
        (first..first, kind),
    ];
    edits.sort_by_key(|(range, _)| range.start);
    let [(one, text), (other, more)] = edits;
    Some(Fix {
        span: step.span_of(one.start..other.end),
        text: format!("{text}{}{more}", &source[one.end..other.start]),
    })
}

/// Where `name.written` is in *text*, if that is one place and certain.
fn only_place_of(name: &StateName, text: &str) -> Option<usize> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        let name = "[A-Za-z_][A-Za-z0-9_]*";
        let blank = r"[ \t\n\r\x0B\x0C]*";
        let word =
            format!(r#"'[^'\n]*'|"[^"\n]*"|(?P<dot>\.{blank})?(?P<path>{name}(?:\.{name})*)"#);
        Regex::new(&word).expect("static regex")
    });
    let written = name.written.as_str();
    if name.roots.is_empty() {
        let start = text.find(py_strip(text))?;
        return text[start..].starts_with(written).then_some(start);
    }
    if ["\\", "//", "'''", "\"\"\""]
        .iter()
        .any(|sign| text.contains(sign))
    {
        return None;
    }
    let mut found = WORD.captures_iter(text).filter_map(|word| {
        let path = word.name("path").filter(|_| word.name("dot").is_none())?;
        let rest = path.as_str().strip_prefix(written)?;
        (rest.is_empty() || rest.starts_with('.')).then_some(path.start())
    });
    found.next().filter(|_| found.next().is_none())
}

/// What should be there instead of `name.written`, which *rest* follows:
/// `None` unless the document leaves only one answer.
fn state_name(fix: &StateName, rest: &str, document: &Value) -> Option<String> {
    static READS_A_STEP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\.(?:value|meta)(?-u:\b)").expect("static regex"));
    let name = fix.written.rsplit('.').next()?;
    let prefix = if fix.roots.is_empty() { "" } else { "state." };
    if fix.loop_names.contains(name) || NAMESPACES.contains(&name) {
        return Some(format!("{prefix}{name}"));
    }
    let declared = declared_input_names(document).contains(name);
    if compose::all_effect_names(document).contains(name) {
        let clear =
            READS_A_STEP.is_match(rest) && root_effect_names(document).contains(name) && !declared;
        return clear.then(|| format!("{prefix}prime.{name}"));
    }
    if declared {
        return Some(format!("{prefix}input.{name}"));
    }
    // Never one of a loop's names or `value`: `items` in a loop over `item` is
    // more likely an input that isn't declared than a slip.
    let mut known = BTreeSet::from(NAMESPACES.map(str::to_string));
    if fix.written == name && fix.roots.contains("state") {
        known.insert("state".to_string());
    }
    // None of these is ever read as a whole.
    let near = structural::near_miss(name, &known).filter(|_| rest.starts_with('.'))?;
    let prefix = if near == "state" { "" } else { prefix };
    Some(format!("{prefix}{near}"))
}
