//! `core/child_templates.py`: the first of the two renderings that a child's
//! templates go through.
//!
//! A reflector's plan and the child of `use: {inline: ...}` are rendered
//! against the document around them before they start, and each of their
//! templates again when its step runs. So the first rendering has to leave two
//! things alone (#1096):
//!
//! * A tag that names a step of the child stays as it is written. Its step
//!   hasn't run yet; the second rendering has its value.
//! * A `{{` in a value that it puts in stays text. The value may be a model's
//!   answer or a page from the web, and as a tag it would read the child's
//!   state. In a field that is rendered again it is quoted ([`quoted`]).
//!
//! The value of a tag can also be the child itself, or steps of it
//! (`inline: "{{{prime.plan.value}}}"`). The tags in that are the child's own.

use std::collections::BTreeSet;

use electricity_compiler::inline_as_written;
use electricity_template::ScopeRoot;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use electricity_yaml::YamlError;
use indexmap::IndexMap;

use crate::compose::{expand_partials, render_expanded};

/// What a path that starts at the top of the state starts with.
const ROOTS: [&str; 3] = ["prime", "input", "runtime"];

const EFFECT_LISTS: [&str; 6] = ["effects", "steps", "body", "then", "else", "finally"];

/// The fields of an effect that are rendered when it runs. In one that isn't
/// listed a value is put in as it is.
const TEMPLATE_FIELDS: [&str; 13] = [
    "assets",
    "criteria",
    "data",
    "inline",
    "label",
    "message",
    "messages",
    "params",
    "params_json",
    "prime_template",
    "prompt",
    "split",
    "template",
];
const CONDITION_FIELDS: [&str; 3] = ["if", "while", "expect"];
const CONDITION_TEMPLATES: [&str; 4] = ["template", "question", "criteria", "state"];

const QUOTE_OPENS: &str = "{{=<% %>=}}";
const QUOTE_CLOSES: &str = "<%={{ }}=%>";

/// `{{` as text: other delimiters for as long as the braces last.
fn quoted(braces: &str) -> String {
    format!("{QUOTE_OPENS}{braces}{QUOTE_CLOSES}")
}

/// The length of a [`quoted`] that *text* starts with.
fn quoted_len(text: &str) -> Option<usize> {
    let braces = text.strip_prefix(QUOTE_OPENS)?;
    let rest = braces.trim_start_matches('{');
    let is_quoted = rest.len() < braces.len() && rest.starts_with(QUOTE_CLOSES);
    is_quoted.then(|| text.len() - rest.len() + QUOTE_CLOSES.len())
}

/// What both renderings of a child need of the document around it.
pub(crate) struct Around<'a, R> {
    pub ctx: &'a R,
    pub declared_prompts: &'a IndexMap<String, String>,
    pub effect_names: &'a BTreeSet<String>,
    pub escape: bool,
}

/// The names of a child that its tags can start with.
#[derive(Default, PartialEq)]
struct Names {
    /// `prime.<name>`: the steps, but not those that stand in a group, which
    /// have its name before theirs.
    at_prime: BTreeSet<String>,
    /// `<name>`: every step, and what a loop calls its item.
    short: BTreeSet<String>,
}

fn get<'v>(dict: &'v Dict, key: &str) -> Option<&'v Value> {
    dict.get(&Value::Str(key.to_string()))
}

fn type_of(effect: &Dict) -> String {
    let kind = get(effect, "type").and_then(Value::as_str).unwrap_or("");
    py_strip(kind).to_lowercase()
}

impl Names {
    fn of<R: ScopeRoot>(document: Option<&Value>, ctx: &R) -> Names {
        let mut names = Names::default();
        names.add_document(document, ctx);
        names
    }

    fn add_document<R: ScopeRoot>(&mut self, document: Option<&Value>, ctx: &R) {
        if let Some(document) = document.and_then(Value::as_dict) {
            for key in ["effects", "steps", "finally"] {
                self.add_effects(get(document, key), false, ctx);
            }
        }
    }

    fn add_effects<R: ScopeRoot>(&mut self, effects: Option<&Value>, in_group: bool, ctx: &R) {
        let Some(Value::List(effects)) = effects else {
            return;
        };
        for effect in effects.iter().filter_map(Value::as_dict) {
            if let Some(name) = get(effect, "name").and_then(Value::as_str) {
                if !name.is_empty() {
                    self.short.insert(name.to_string());
                    if !in_group {
                        self.at_prime.insert(name.to_string());
                    }
                }
            }
            let kind = type_of(effect);
            if kind == "loop" {
                if let Some(each) = get(effect, "each").and_then(Value::as_dict) {
                    let item = get(each, "as").and_then(Value::as_str).unwrap_or("");
                    let item = if item.is_empty() { "item" } else { item };
                    self.short.insert(item.to_string());
                }
                if !ctx.contains("iter") {
                    self.short.insert("iter".to_string());
                }
            } else if kind == "use" {
                if let Some(inline) = get(effect, "inline").and_then(Value::as_str) {
                    self.add_document(inline_as_written(inline).as_ref(), ctx);
                }
            }
            for key in EFFECT_LISTS {
                self.add_effects(get(effect, key), kind == "dynamic", ctx);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    /// A tag whose value the first rendering puts in.
    Value,
    /// A tag of the child.
    Kept,
}

/// The name of the variable that stands for a kept `{{> name}}`.
const KEPT_PARTIAL: &str = "__circuitry_kept_partial_";

/// A template, read once for its first rendering.
struct Reader<'a, R> {
    names: &'a Names,
    ctx: &'a R,
    /// Tags that name a step of the child and one of the document around it.
    clashes: &'a mut Vec<String>,
    kept_partials: Vec<String>,
}

impl<R: ScopeRoot> Reader<'_, R> {
    /// What stands for a `{{> name}}` of the child until the end.
    fn keep_partial(&mut self, tag: &str, name: &str, is_declared: bool) -> Option<String> {
        let head = name.split('.').next().unwrap_or(name);
        if !self.names.short.contains(head) {
            return None;
        }
        if is_declared || self.ctx.contains(&format!("prime.{head}")) {
            self.clashes.push(tag.to_string());
        }
        self.kept_partials.push(tag.to_string());
        let number = self.kept_partials.len() - 1;
        Some(format!("{{{{{{{KEPT_PARTIAL}{number}}}}}}}"))
    }

    /// Whether the tag is the child's. *sections*: those that it stands in,
    /// true for one of the child's. The short names in a section belong to it.
    fn is_kept(&mut self, key: &str, tag: &str, sections: &[bool]) -> bool {
        let (head, rest) = key.split_once('.').unwrap_or((key, ""));
        if ROOTS.contains(&head) && !rest.is_empty() {
            let name = rest.split('.').next().unwrap_or(rest);
            if head != "prime" || !self.names.at_prime.contains(name) {
                return false;
            }
            if self.ctx.contains(&format!("prime.{name}")) {
                self.clashes.push(tag.to_string());
            }
            return true;
        }
        if sections.last() == Some(&true) {
            return true;
        }
        if !self.names.short.contains(head) || (!sections.is_empty() && rest.is_empty()) {
            return false;
        }
        if self.ctx.contains(head) {
            self.clashes.push(tag.to_string());
        }
        true
    }

    /// *template* in pieces, read like chevron reads it. One that is malformed
    /// ends as text, for the rendering to refuse it.
    fn pieces(&mut self, template: &str) -> Vec<(Kind, String)> {
        let mut pieces: Vec<(Kind, String)> = Vec::new();
        let (mut left, mut right) = ("{{".to_string(), "}}".to_string());
        let mut sections: Vec<bool> = Vec::new();
        let mut at = 0;
        while !left.is_empty() {
            let Some(start) = template[at..].find(&left).map(|found| at + found) else {
                break;
            };
            let usual = left == "{{" && right == "}}";
            if left == "{{" {
                if let Some(len) = quoted_len(&template[start..]) {
                    pieces.push((Kind::Text, template[at..start].to_string()));
                    at = start + len;
                    pieces.push((Kind::Value, template[start..at].to_string()));
                    continue;
                }
            }
            let inside = start + left.len();
            let Some(stop) = template[inside..].find(&right).map(|found| inside + found) else {
                break;
            };
            let Some(first) = template[inside..stop].chars().next() else {
                break;
            };
            let mut end = stop + right.len();
            let has_sigil = "!#^/>=&{".contains(first);
            let mut sigil = if has_sigil { first } else { ' ' };
            let key = py_strip(&template[inside + usize::from(has_sigil)..stop]).to_string();
            if sigil == '{' && usual && template[end..].starts_with('}') {
                end += 1;
                sigil = '&';
            }
            let mut delimiters = None;
            let kind = match sigil {
                '!' | '>' | '{' => Kind::Text,
                '=' => {
                    let Some(both) = key.strip_suffix('=') else {
                        break;
                    };
                    let both: Vec<&str> = py_strip(both).split(' ').collect();
                    delimiters = Some((both[0].to_string(), both[both.len() - 1].to_string()));
                    Kind::Text
                }
                '/' => match sections.pop() {
                    None => break,
                    Some(true) => Kind::Kept,
                    Some(false) => Kind::Text,
                },
                _ => {
                    let partial = key
                        .strip_prefix(KEPT_PARTIAL)
                        .and_then(|number| number.parse::<usize>().ok())
                        .and_then(|number| self.kept_partials.get(number));
                    if let Some(partial) = partial {
                        pieces.push((Kind::Text, template[at..start].to_string()));
                        pieces.push((Kind::Kept, partial.clone()));
                        at = end;
                        continue;
                    }
                    let kept = self.is_kept(&key, &template[start..end], &sections);
                    let is_section = matches!(sigil, '#' | '^');
                    if is_section {
                        sections.push(kept);
                    }
                    match (kept, is_section) {
                        (true, _) => Kind::Kept,
                        (false, true) => Kind::Text,
                        (false, false) => Kind::Value,
                    }
                }
            };
            let source = if kind == Kind::Kept && !usual {
                let sigil = if has_sigil {
                    sigil.to_string()
                } else {
                    String::new()
                };
                format!("{{{{{sigil}{key}}}}}")
            } else {
                template[start..end].to_string()
            };
            pieces.push((Kind::Text, template[at..start].to_string()));
            pieces.push((kind, source));
            at = end;
            if let Some(both) = delimiters {
                (left, right) = both;
            }
        }
        pieces.push((Kind::Text, template[at..].to_string()));
        pieces
    }
}

/// Four characters that the rendered text has nowhere, to mark in it what came
/// from where until it is a document.
#[derive(Clone, Copy)]
struct Marks {
    opening: char,
    closing: char,
    tag: char,
    brace: char,
}

impl Marks {
    fn for_text(texts: [&str; 2]) -> Result<Marks, String> {
        let lowered = texts.map(str::to_lowercase);
        for first in (0xE000_u32..0xF8FC).step_by(4) {
            let marks: Vec<char> = (first..first + 4).filter_map(char::from_u32).collect();
            // Nor written as an escape, which YAML reads as the character.
            let is_free = |mark: &char| {
                let code = format!("{:x}", *mark as u32);
                let has = |text: &String| text.contains(*mark) || text.contains(&code);
                !lowered.iter().any(has)
            };
            if marks.iter().all(is_free) {
                return Ok(Marks {
                    opening: marks[0],
                    closing: marks[1],
                    tag: marks[2],
                    brace: marks[3],
                });
            }
        }
        Err("inline: the text uses every character for private use.".to_string())
    }
}

/// A text after the first rendering that has something in it which the second
/// one could mistake.
struct Marked {
    text: String,
    marks: Marks,
    kept: Vec<String>,
}

enum Rendered {
    Plain(String),
    Marked(Marked),
}

impl Marked {
    /// The text in turns, and whether a tag put that part in.
    fn values(&self) -> impl Iterator<Item = (usize, bool, &str)> {
        let parts = self.text.split([self.marks.opening, self.marks.closing]);
        parts
            .enumerate()
            .map(|(index, part)| (index / 2, index % 2 == 1, part))
    }

    /// The text with a mark for each brace that a value put in and that could
    /// open a tag, for the values that are data.
    fn with_marked_braces(&self, is_data: impl Fn(usize) -> bool) -> String {
        let mut chars: Vec<(char, bool)> = Vec::with_capacity(self.text.len());
        for (number, put_in, part) in self.values() {
            let from_data = put_in && is_data(number);
            chars.extend(part.chars().map(|one| (one, from_data)));
        }
        let mut text = String::with_capacity(self.text.len());
        let mut at = 0;
        while at < chars.len() {
            let run = chars[at..]
                .iter()
                .take_while(|(one, _)| *one == '{')
                .count();
            if run == 0 {
                text.push(chars[at].0);
                at += 1;
                continue;
            }
            let end = at + run;
            let opens = run > 1
                || chars
                    .get(end)
                    .is_some_and(|(one, _)| *one == self.marks.tag);
            let marked = opens && chars[at..end].iter().any(|(_, from_data)| *from_data);
            let brace = if marked { self.marks.brace } else { '{' };
            text.extend(std::iter::repeat_n(brace, run));
            at = end;
        }
        text
    }

    fn unmarked(&self, text: &str, is_template: bool) -> String {
        let mut result = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find([self.marks.brace, self.marks.tag]) {
            result.push_str(&rest[..at]);
            rest = &rest[at..];
            if let Some(tag) = rest.strip_prefix(self.marks.tag) {
                let (number, after) = tag.split_once(self.marks.tag).unwrap_or((tag, ""));
                let kept = number.parse().ok().and_then(|at: usize| self.kept.get(at));
                result.push_str(kept.map_or("", String::as_str));
                rest = after;
                continue;
            }
            let after = rest.trim_start_matches(self.marks.brace);
            let braces = "{".repeat((rest.len() - after.len()) / self.marks.brace.len_utf8());
            if is_template {
                result.push_str(&quoted(&braces));
            } else {
                result.push_str(&braces);
            }
            rest = after;
        }
        result + rest
    }

    /// Which of the values that were put into a text are data in the document,
    /// by their number. The others are the document, or steps of it: in the
    /// text with only a mark for each value, they stand where a step belongs.
    fn data_values(&self) -> BTreeSet<usize> {
        let Marks {
            opening, closing, ..
        } = self.marks;
        let skeleton: String = self
            .values()
            .map(|(number, put_in, part)| match put_in {
                true => format!("{opening}{number}{closing}"),
                false => part.to_string(),
            })
            .collect();
        let mut data = BTreeSet::new();
        let Some(document) = parsed(&electricity_yaml::clean_yaml_fences(&skeleton)) else {
            return data;
        };
        let mut note = |text: &str, _: bool| {
            for after in text.split(opening).skip(1) {
                data.extend(
                    after
                        .split(closing)
                        .next()
                        .and_then(|number| number.parse::<usize>().ok()),
                );
            }
            Ok(text.to_string())
        };
        // Its strings are read, not changed: there is no error to pass on.
        let _ = map_strings(&without_missing_steps(&document), &mut note);
        data
    }
}

fn parsed(text: &str) -> Option<Value> {
    electricity_yaml::load_yaml(text).ok()
}

/// *document* without what stands where steps belong and isn't one.
fn without_missing_steps(document: &Value) -> Value {
    let Some(dict) = document.as_dict() else {
        return Value::None;
    };
    let mut result = Dict::new();
    for (key, value) in dict {
        let value = match value {
            _ if !is_one_of(key, &EFFECT_LISTS) => value.clone(),
            Value::List(steps) => Value::List(
                steps
                    .iter()
                    .filter(|step| step.as_dict().is_some())
                    .map(without_missing_steps)
                    .collect(),
            ),
            _ => Value::None,
        };
        result.insert(key.clone(), value);
    }
    Value::Dict(result)
}

fn is_one_of(key: &Value, names: &[&str]) -> bool {
    key.as_str().is_some_and(|key| names.contains(&key))
}

fn render<R: ScopeRoot>(
    template: &str,
    around: &Around<'_, R>,
    names: &Names,
    clashes: &mut Vec<String>,
) -> Result<Rendered, String> {
    let mut reader = Reader {
        names,
        ctx: around.ctx,
        clashes,
        kept_partials: Vec::new(),
    };
    let (expanded, extra) = expand_partials(
        template,
        around.ctx,
        around.declared_prompts,
        around.effect_names,
        "inline",
        &mut |tag, name, is_declared| reader.keep_partial(tag, name, is_declared),
    )?;
    let pieces = reader.pieces(&expanded);
    let render =
        |template: &str| render_expanded(template, around.ctx, &extra, "inline", around.escape);
    let mut kept = Vec::new();
    let mut plain_template = String::new();
    for (kind, source) in &pieces {
        match kind {
            Kind::Kept => kept.push(source.clone()),
            Kind::Text | Kind::Value => plain_template.push_str(source),
        }
    }
    let plain = render(&plain_template)?;
    if kept.is_empty() && !plain.contains("{{") {
        return Ok(Rendered::Plain(plain));
    }
    let marks = Marks::for_text([&plain_template, &plain])?;
    let mut marked = String::new();
    let mut count = 0;
    for (kind, source) in &pieces {
        match kind {
            Kind::Text => marked.push_str(source),
            Kind::Value => {
                marked.push(marks.opening);
                marked.push_str(source);
                marked.push(marks.closing);
            }
            Kind::Kept => {
                marked.push_str(&format!("{0}{count}{0}", marks.tag));
                count += 1;
            }
        }
    }
    Ok(Rendered::Marked(Marked {
        text: render(&marked)?,
        marks,
        kept,
    }))
}

type Change<'c> = dyn FnMut(&str, bool) -> Result<String, String> + 'c;

/// *document* with every string in it changed; *change* also gets whether the
/// string is a template that is rendered again when its step runs.
fn map_strings(document: &Value, change: &mut Change<'_>) -> Result<Value, String> {
    let Some(dict) = document.as_dict() else {
        return map_value(document, false, change);
    };
    let mut result = Dict::new();
    for (key, value) in dict {
        let value = if is_one_of(key, &EFFECT_LISTS) {
            map_effects(value, change)?
        } else {
            map_value(value, is_one_of(key, &["name", "prompts"]), change)?
        };
        result.insert(key.clone(), value);
    }
    Ok(Value::Dict(result))
}

fn map_value(node: &Value, is_template: bool, change: &mut Change<'_>) -> Result<Value, String> {
    match node {
        Value::Str(text) => change(text, is_template).map(Value::Str),
        Value::Dict(dict) => {
            let is_reference = get(dict, "from").is_some();
            map_fields(dict, |_, _| is_template && !is_reference, change)
        }
        Value::List(items) => items
            .iter()
            .map(|item| map_value(item, is_template, change))
            .collect::<Result<_, _>>()
            .map(Value::List),
        other => Ok(other.clone()),
    }
}

fn map_fields(
    dict: &Dict,
    is_template: impl Fn(&Value, &Value) -> bool,
    change: &mut Change<'_>,
) -> Result<Value, String> {
    let mut result = Dict::new();
    for (key, value) in dict {
        let mapped = map_value(value, is_template(key, value), change)?;
        result.insert(key.clone(), mapped);
    }
    Ok(Value::Dict(result))
}

fn map_effects(node: &Value, change: &mut Change<'_>) -> Result<Value, String> {
    let Value::List(effects) = node else {
        return map_value(node, false, change);
    };
    let mut result = Vec::with_capacity(effects.len());
    for effect in effects {
        result.push(match effect.as_dict() {
            Some(effect) => map_effect(effect, change)?,
            None => map_value(effect, false, change)?,
        });
    }
    Ok(Value::List(result))
}

fn map_effect(effect: &Dict, change: &mut Change<'_>) -> Result<Value, String> {
    let is_use = type_of(effect) == "use";
    let mut result = Dict::new();
    for (key, value) in effect {
        let mapped = match value {
            _ if is_one_of(key, &EFFECT_LISTS) => map_effects(value, change)?,
            Value::Dict(condition) if is_one_of(key, &CONDITION_FIELDS) => {
                let is_template = |name: &Value, _: &Value| is_one_of(name, &CONDITION_TEMPLATES);
                map_fields(condition, is_template, change)?
            }
            Value::Dict(inputs) if is_one_of(key, &["inputs"]) => {
                let is_template = |_: &Value, one: &Value| is_use && one.as_str().is_some();
                map_fields(inputs, is_template, change)?
            }
            _ => map_value(value, is_one_of(key, &TEMPLATE_FIELDS), change)?,
        };
        result.insert(key.clone(), mapped);
    }
    Ok(Value::Dict(result))
}

/// A plan that is a document already, each string in it rendered by itself.
/// Its keys and its structure are the model's and stay as they are.
///
/// *clashes* gets the tags that name a step of the plan as well as one of the
/// document around it: the plan's counts.
pub(crate) fn render_child_document<R: ScopeRoot>(
    document: &Value,
    around: &Around<'_, R>,
    clashes: &mut Vec<String>,
) -> Result<Value, String> {
    let names = Names::of(Some(document), around.ctx);
    map_strings(document, &mut |text, is_template| {
        Ok(match render(text, around, &names, clashes)? {
            Rendered::Plain(text) => text,
            Rendered::Marked(marked) => {
                marked.unmarked(&marked.with_marked_braces(|_| true), is_template)
            }
        })
    })
}

/// An `inline:` text after its first rendering.
pub(crate) struct ChildText {
    /// As it reads, the tags of the child in it.
    pub text: String,
    pub document: Result<Value, YamlError>,
}

/// An `inline:` text, rendered as a whole.
///
/// The child's names are needed to render it, and it takes a rendering to know
/// them. So they come from the text as it is written, and once more from the
/// result when that has other names.
pub(crate) fn render_child_text<R: ScopeRoot>(
    template: &str,
    around: &Around<'_, R>,
    clashes: &mut Vec<String>,
) -> Result<ChildText, String> {
    let mut attempt = |names: &Names| -> Result<_, String> {
        clashes.clear();
        let rendered = render(template, around, names, clashes)?;
        let text = match &rendered {
            Rendered::Plain(text) => electricity_yaml::clean_yaml_fences(text),
            Rendered::Marked(marked) => {
                let data = marked.data_values();
                let text = marked.with_marked_braces(|number| data.contains(&number));
                electricity_yaml::clean_yaml_fences(&text)
            }
        };
        let document = electricity_yaml::load_yaml(&text);
        Ok((rendered, text, document))
    };
    let names = Names::of(inline_as_written(template).as_ref(), around.ctx);
    let (mut rendered, mut text, mut document) = attempt(&names)?;
    if let Ok(found) = &document {
        let found = Names::of(Some(found), around.ctx);
        if found != names {
            (rendered, text, document) = attempt(&found)?;
        }
    }
    let Rendered::Marked(marked) = rendered else {
        return Ok(ChildText { text, document });
    };
    let readable = marked.unmarked(&text, false);
    let document = match document {
        // Says what is wrong in the words of the text.
        Err(error) => Err(electricity_yaml::load_yaml(&readable)
            .err()
            .unwrap_or(error)),
        Ok(document) => Ok(map_strings(&document, &mut |one, is_template| {
            Ok(marked.unmarked(one, is_template))
        })?),
    };
    Ok(ChildText {
        text: readable,
        document,
    })
}
