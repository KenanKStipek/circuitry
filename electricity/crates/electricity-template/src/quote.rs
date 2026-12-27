//! `core/template_quote.py`: text in a template that no rendering takes for
//! tags (#1096).
//!
//! A template has no other way to write a `{{` that is text than other
//! delimiters: `{{=<0% %0>=}}` before the text and `<0%={{ }}=%0>` after it.
//! One pair is enough for a text of any length, whatever tags there are in it.
//! The number is the first one that makes a delimiter which the text doesn't
//! have.
//!
//! The tokenizer reads that by itself. Code that looks for tags with a pattern
//! doesn't, and goes through [`without_quotes`] or [`outside_quotes`].

use std::borrow::Cow;
use std::collections::HashSet;

/// The template that renders to *text*, whatever tags there are in it.
///
/// *before_a_tag*: a tag comes right after it, which a brace at its end would
/// become a part of.
pub fn as_template(text: &str, before_a_tag: bool) -> String {
    let mut start = text.find("{{");
    let mut end = text.rfind("{{").map_or(0, |at| at + 2);
    if before_a_tag && text.ends_with('{') {
        end = text.len();
        start = start.or(Some(end - 1));
    }
    let Some(start) = start else {
        return text.to_string();
    };
    let stretch = &text[start..end];
    let taken: HashSet<&str> = stretch.split('<').skip(1).filter_map(number_at).collect();
    let number = (0_usize..)
        .map(|number| number.to_string())
        .find(|number| !taken.contains(number.as_str()))
        .expect("a text has fewer numbers than there are");
    format!(
        "{}{{{{=<{number}% %{number}>=}}}}{stretch}{}{}",
        &text[..start],
        closing(&number),
        &text[end..]
    )
}

/// The number of a delimiter that *text* is after its `<`.
fn number_at(text: &str) -> Option<&str> {
    let end = text.find(|one: char| !one.is_ascii_digit())?;
    (end > 0 && text[end..].starts_with('%')).then(|| &text[..end])
}

fn closing(number: &str) -> String {
    format!("<{number}%={{{{ }}}}=%{number}>")
}

/// The text that *template* starts with a quote of, and the length of that
/// quote.
pub fn quoted_at(template: &str) -> Option<(&str, usize)> {
    let number = number_at(template.strip_prefix("{{=<")?)?;
    let opening = format!("{{{{=<{number}% %{number}>=}}}}");
    let rest = template.strip_prefix(opening.as_str())?;
    let end = rest.find(&format!("<{number}%"))?;
    let closing = closing(number);
    rest[end..]
        .starts_with(&closing)
        .then(|| (&rest[..end], opening.len() + end + closing.len()))
}

/// *template* in parts, each with the text that it quotes, if it is a quote.
fn parts(template: &str) -> Vec<(&str, Option<&str>)> {
    let mut parts = Vec::new();
    let (mut done, mut at) = (0, 0);
    while let Some(found) = template[at..].find("{{=<") {
        at += found;
        let Some((quoted, length)) = quoted_at(&template[at..]) else {
            at += 1;
            continue;
        };
        parts.push((&template[done..at], None));
        parts.push((&template[at..at + length], Some(quoted)));
        at += length;
        done = at;
    }
    parts.push((&template[done..], None));
    parts
}

/// *template* with *change* made to all of it but what is quoted.
pub fn outside_quotes<E>(
    template: &str,
    mut change: impl FnMut(&str) -> Result<String, E>,
) -> Result<String, E> {
    let mut result = String::with_capacity(template.len());
    for (part, quoted) in parts(template) {
        match quoted {
            Some(_) => result.push_str(part),
            None => result.push_str(&change(part)?),
        }
    }
    Ok(result)
}

/// *template* with each text that is quoted as it reads, but *brace* for a `{`
/// that would open a tag: what is left of tags are those of the template.
pub fn without_quotes(template: &str, brace: char) -> Cow<'_, str> {
    if !template.contains("{{=<") {
        return Cow::Borrowed(template);
    }
    let mut result = String::with_capacity(template.len());
    for (part, quoted) in parts(template) {
        let Some(mut rest) = quoted else {
            result.push_str(part);
            continue;
        };
        while let Some(at) = rest.find("{{") {
            let after = rest[at..].trim_start_matches('{');
            result.push_str(&rest[..at]);
            result.extend(std::iter::repeat_n(brace, rest.len() - after.len() - at));
            rest = after;
        }
        let last = rest.strip_suffix('{');
        result.push_str(last.unwrap_or(rest));
        result.extend(last.map(|_| brace));
    }
    Cow::Owned(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_template;
    use electricity_value::{Dict, Value};

    fn rendered(template: &str) -> String {
        render_template(template, &Value::Dict(Dict::new()), "template").unwrap()
    }

    #[test]
    fn one_quote_is_enough_for_a_text_of_any_length() {
        for tag in ["{{#a}}", "{{=<% %>=}}", "{{prime.a.value}}", "{{{", "<0%{{"] {
            let text = tag.repeat(1000);
            let template = as_template(&text, false);
            assert!(template.len() < text.len() + 40, "{tag}");
            assert_eq!(rendered(&template), text);
        }
    }

    #[test]
    fn the_delimiter_is_the_first_one_that_the_text_does_not_have() {
        for (text, number) in [
            ("{{a}}{{", "0"),
            ("{{<0%{{", "1"),
            ("{{<0% <1% <<2% <3 <00% <4%{{", "3"),
            ("{{ä<{{", "0"),
        ] {
            let template = as_template(text, false);
            assert!(template.starts_with(&format!("{{{{=<{number}% ")), "{text}");
            assert_eq!(rendered(&template), text);
        }
    }

    #[test]
    fn a_brace_before_a_tag_is_quoted() {
        assert_eq!(as_template("a{", false), "a{");
        let template = as_template("a{", true) + "{{x}}";
        assert_eq!(template, "a{{=<0% %0>=}}{<0%={{ }}=%0>{{x}}");
        assert_eq!(rendered(&template), "a{");
    }

    #[test]
    fn what_looks_for_tags_does_not_look_into_a_quote() {
        let template = format!(
            "{{{{a}}}} {} {{{{b}}}}",
            as_template("é{{> c}} {x{{{", false)
        );
        assert_eq!(without_quotes(&template, 'x'), "{{a}} éxx> c}} {xxxx {{b}}");
        let before_a_tag = as_template("a{", true) + "{{b}}";
        assert_eq!(without_quotes(&before_a_tag, 'x'), "ax{{b}}");
        let changed: Result<String, ()> =
            outside_quotes(&template, |part| Ok(part.replace("{{", "[[")));
        assert_eq!(
            changed.unwrap(),
            format!("[[a}}}} {} [[b}}}}", as_template("é{{> c}} {x{{{", false))
        );
    }

    #[test]
    fn a_tag_in_other_delimiters_is_no_quote() {
        for template in [
            "{{=<0% %0>=}}<0%a%0><0%={{ }}=%0>",
            "{{=<0% %1>=}}a<0%={{ }}=%1>",
            "{{=<% %>=}}{{a}}<%={{ }}=%>",
            "{{=<0% %0>=}}{{a}}",
        ] {
            assert_eq!(quoted_at(template), None, "{template}");
            assert_eq!(without_quotes(template, 'x'), template);
        }
    }
}
