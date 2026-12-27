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
//!   state. In a field that is rendered again it is quoted ([`as_template`]).
//!
//! A value can also write a brace so that only YAML reads it as one (`\x7b`).
//! So what is marked are the `{{` of the document's own, before it is parsed:
//! any other that is there afterwards is text.
//!
//! The value of a tag can also be the child itself, or steps of it
//! (`inline: "{{{prime.plan.value}}}"`). The tags in that are the child's own.

use std::collections::BTreeSet;

use electricity_compiler::inline_as_written;
use electricity_template::{ScopeRoot, as_template, quoted_at, without_quotes};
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
const TEMPLATE_FIELDS: [&str; 11] = [
    "assets",
    "criteria",
    "data",
    "inline",
    "label",
    "message",
    "messages",
    "params_json",
    "prime_template",
    "prompt",
    "template",
];
/// The keys of a `{from: <path>}`, which isn't rendered (`core/tool.py`).
const REFERENCE_KEYS: [&str; 3] = ["from", "default", "as"];
const CONDITION_FIELDS: [&str; 3] = ["if", "while", "expect"];
const CONDITION_TEMPLATES: [&str; 4] = ["template", "question", "criteria", "state"];

/// How many places for values on lines of their own are tried
/// ([`Marked::own_values`]); each takes up to three readings of the whole text.
const MOST_PLACES_TRIED: usize = 50;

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
    /// Text that is quoted.
    Quoted,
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
    /// A reflector's plan is rendered against the node that has the reflector
    /// in it. That node has the steps of the document without a `prime` around.
    is_plan: bool,
    kept_partials: Vec<String>,
}

impl<R: ScopeRoot> Reader<'_, R> {
    /// What stands for a `{{> name}}` of the child until the end.
    fn keep_partial(&mut self, tag: &str, name: &str, is_declared: bool) -> Option<String> {
        let head = name.split('.').next().unwrap_or(name);
        if !self.names.short.contains(head) {
            return None;
        }
        if is_declared || self.is_step_around(head) {
            self.clashes.push(tag.to_string());
        }
        self.kept_partials.push(tag.to_string());
        let number = self.kept_partials.len() - 1;
        Some(format!("{{{{{{{KEPT_PARTIAL}{number}}}}}}}"))
    }

    fn is_step_around(&self, name: &str) -> bool {
        self.ctx.contains(&format!("prime.{name}")) || (self.is_plan && self.ctx.contains(name))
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
            if self.is_step_around(name) {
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
                if let Some((_, length)) = quoted_at(&template[start..]) {
                    pieces.push((Kind::Text, template[at..start].to_string()));
                    at = start + length;
                    pieces.push((Kind::Quoted, template[start..at].to_string()));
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

/// Five characters that the rendered text has nowhere, to mark in it what came
/// from where until it is a document.
#[derive(Clone, Copy)]
struct Marks {
    opening: char,
    closing: char,
    tag: char,
    /// Stands for a brace of a value, which YAML then reads as text.
    brace: char,
    /// Stands between the braces of a `{{` of the document's own.
    own: char,
}

impl Marks {
    fn for_text(texts: &[&str]) -> Result<Marks, String> {
        let lowered: Vec<String> = texts.iter().map(|text| text.to_lowercase()).collect();
        for first in (0xE000_u32..0xF8FB).step_by(5) {
            let marks: Vec<char> = (first..first + 5).filter_map(char::from_u32).collect();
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
                    own: marks[4],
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

    /// The text with its marks for braces: those that could open a tag are the
    /// document's own, or came with a value that is data.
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
                .take_while(|(one, _)| *one == '{' || *one == self.marks.brace)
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
            let is_text = |(one, from_data): &(char, bool)| *from_data || *one != '{';
            if !opens {
                text.push('{');
            } else if chars[at..end].iter().any(is_text) {
                text.extend(std::iter::repeat_n(self.marks.brace, run));
            } else {
                text.push('{');
                for _ in 1..run {
                    text.push(self.marks.own);
                    text.push('{');
                }
            }
            at = end;
        }
        text
    }

    /// *text* as it reads, or the template for it: there each `{{` that isn't
    /// the document's own is quoted.
    fn unmarked(&self, text: &str, is_template: bool) -> String {
        let marks = self.marks;
        let read = |part: &str, before_a_tag: bool| {
            let part = part.replace(marks.brace, "{");
            if is_template {
                as_template(&part, before_a_tag)
            } else {
                part
            }
        };
        let mut result = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find([marks.own, marks.tag]) {
            if let Some(tag) = rest[at..].strip_prefix(marks.tag) {
                result.push_str(&read(&rest[..at], true));
                let (number, after) = tag.split_once(marks.tag).unwrap_or((tag, ""));
                let kept = number.parse().ok().and_then(|at: usize| self.kept.get(at));
                result.push_str(kept.map_or("", String::as_str));
                rest = after;
                continue;
            }
            // The first brace of the document's own is before its mark.
            let own = at - usize::from(rest[..at].ends_with('{'));
            result.push_str(&read(&rest[..own], true));
            result.push_str(&rest[own..at]);
            rest = &rest[at..];
            while let Some(after) = rest.strip_prefix(marks.own) {
                let brace = usize::from(after.starts_with('{'));
                result.push_str(&after[..brace]);
                rest = &after[brace..];
            }
        }
        result + &read(rest, false)
    }

    /// Which of the values that were put into a text are the document, or
    /// steps or fields of a step in it, by their number. Where a value stands
    /// tells it, not what is in it: this looks at the text with only a mark for
    /// each value. A value whose place can't be told is data, like all the
    /// others.
    fn own_values(&self) -> BTreeSet<usize> {
        let marks = self.marks;
        let mut count = 0;
        let mut text = String::new();
        for (number, put_in, part) in self.values() {
            if put_in {
                count += 1;
                text.push_str(&marks.numbered(number));
            } else {
                text.push_str(part);
            }
        }
        if count == 0 {
            return BTreeSet::new();
        }
        let text = electricity_yaml::clean_yaml_fences(&text);
        let places = Places::of(&text, marks);
        if (0..count).all(|number| places.has(number)) {
            return places.own;
        }

        // Where a value brings lines of the document, a mark alone doesn't have
        // to be YAML: `{{{prime.plan.value}}}`, and below it one more step. So
        // each value that has its line to itself is tried as a text, as an
        // entry of a list and as a field. Those that weren't tried yet are
        // comments, and all of them stay it when there are too many: each try
        // reads the whole text.
        let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let mut groups: Vec<Vec<WholeLine>> = Vec::new();
        for (at, line) in text.split('\n').enumerate() {
            let Some(whole) = marks.whole_line(at, line) else {
                continue;
            };
            lines[at] = format!("{}#", whole.indent);
            match groups.last_mut() {
                Some(group)
                    if group
                        .last()
                        .is_some_and(|last| last.at + 1 == at && last.indent == whole.indent) =>
                {
                    group.push(whole);
                }
                _ => groups.push(vec![whole]),
            }
        }
        let mut own = Places::of(&lines.join("\n"), marks).own;
        if groups.len() > MOST_PLACES_TRIED {
            return own;
        }
        let field = format!("{}:", marks.own);
        for group in groups {
            for (start, end) in [("", ""), ("- ", ""), ("", field.as_str())] {
                let mut attempt = lines.clone();
                for WholeLine { at, indent, number } in &group {
                    attempt[*at] = format!("{indent}{start}{}{end}", marks.numbered(*number));
                }
                let tried = Places::of(&attempt.join("\n"), marks);
                if group.iter().all(|line| tried.has(line.number)) {
                    lines = attempt;
                    own = tried.own;
                    break;
                }
            }
        }
        own
    }
}

/// A line that has nothing but a value.
struct WholeLine<'t> {
    at: usize,
    indent: &'t str,
    number: usize,
}

impl Marks {
    fn numbered(&self, number: usize) -> String {
        format!("{}{number}{}", self.opening, self.closing)
    }

    /// The numbers of the marked values in *text*, and whether there is nothing
    /// else in it.
    fn numbers(&self, text: &str) -> (Vec<usize>, bool) {
        let mut parts = text.split(self.opening);
        let mut is_all = parts.next().is_none_or(|part| py_strip(part).is_empty());
        let mut numbers = Vec::new();
        for part in parts {
            let (number, after) = part.split_once(self.closing).unwrap_or((part, ""));
            numbers.extend(number.parse::<usize>().ok());
            is_all &= py_strip(after).is_empty();
        }
        (numbers, is_all)
    }

    fn whole_line<'t>(&self, at: usize, line: &'t str) -> Option<WholeLine<'t>> {
        let blank = [' ', '\t'];
        let rest = line.trim_start_matches(blank);
        let number = rest
            .trim_end_matches(blank)
            .strip_prefix(self.opening)?
            .strip_suffix(self.closing)?;
        Some(WholeLine {
            at,
            indent: &line[..line.len() - rest.len()],
            number: number.parse().ok()?,
        })
    }
}

/// The numbers of the marked values that stand in a document where a step or a
/// field of one belongs, and of those that stand in its data.
struct Places {
    marks: Marks,
    own: BTreeSet<usize>,
    data: BTreeSet<usize>,
}

impl Places {
    fn of(text: &str, marks: Marks) -> Places {
        let mut places = Places {
            marks,
            own: BTreeSet::new(),
            data: BTreeSet::new(),
        };
        match &parsed(text) {
            Some(Value::Dict(document)) => places.add_step(document),
            Some(document) => places.add_steps(document),
            None => {}
        }
        places
    }

    fn has(&self, number: usize) -> bool {
        self.own.contains(&number) || self.data.contains(&number)
    }

    fn only_values(&self, node: &Value) -> Vec<usize> {
        match node.as_str().map(|text| self.marks.numbers(text)) {
            Some((numbers, true)) => numbers,
            _ => Vec::new(),
        }
    }

    fn add_steps(&mut self, node: &Value) {
        let Value::List(steps) = node else {
            self.own.extend(self.only_values(node));
            return;
        };
        for step in steps {
            match step.as_dict() {
                Some(step) => self.add_step(step),
                None => self.own.extend(self.only_values(step)),
            }
        }
    }

    fn add_step(&mut self, step: &Dict) {
        for (key, value) in step {
            let tried_as_field = key
                .as_str()
                .and_then(|key| key.strip_suffix(self.marks.own));
            if let Some(field) = tried_as_field {
                // Below it can be more steps of its last list. Values with
                // nothing else there can as well be its text.
                let text = self.only_values(value);
                if !text.is_empty() || matches!(value, Value::None | Value::List(_)) {
                    self.own.extend(self.marks.numbers(field).0);
                }
                self.data.extend(text);
                if matches!(value, Value::List(_)) {
                    self.add_steps(value);
                }
                continue;
            }
            let brought = self.only_values(key);
            if matches!(value, Value::None) && !brought.is_empty() {
                self.own.extend(brought);
            } else if is_one_of(key, &EFFECT_LISTS) {
                self.add_steps(value);
            } else {
                self.add_data(key);
                self.add_data(value);
            }
        }
    }

    fn add_data(&mut self, node: &Value) {
        match node {
            Value::Str(text) => self.data.extend(self.marks.numbers(text).0),
            Value::Dict(dict) => {
                for (key, value) in dict {
                    self.add_data(key);
                    self.add_data(value);
                }
            }
            Value::List(items) => items.iter().for_each(|item| self.add_data(item)),
            _ => {}
        }
    }
}

fn parsed(text: &str) -> Option<Value> {
    electricity_yaml::load_yaml(text).ok()
}

fn is_one_of(key: &Value, names: &[&str]) -> bool {
    key.as_str().is_some_and(|key| names.contains(&key))
}

fn render<R: ScopeRoot>(
    template: &str,
    around: &Around<'_, R>,
    names: &Names,
    clashes: &mut Vec<String>,
    is_plan: bool,
) -> Result<Rendered, String> {
    let mut reader = Reader {
        names,
        ctx: around.ctx,
        clashes,
        is_plan,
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
            _ => plain_template.push_str(source),
        }
    }
    let plain = render(&plain_template)?;
    if kept.is_empty() && !plain.contains("{{") {
        // In quotes, YAML makes a brace of `\x7b`.
        if !plain.contains('\\') {
            return Ok(Rendered::Plain(plain));
        }
        return Ok(Rendered::Marked(Marked {
            marks: Marks::for_text(&[&plain])?,
            text: plain,
            kept,
        }));
    }
    let marks = Marks::for_text(&[&plain_template, &plain])?;
    let mut marked = String::new();
    let mut count = 0;
    for (kind, source) in &pieces {
        match kind {
            Kind::Text => marked.push_str(source),
            Kind::Quoted => marked.push_str(&without_quotes(source, marks.brace)),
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

/// What a string of a document is.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Key,
    Text,
    /// It is rendered again when its step runs.
    Template,
}

type Change<'c> = dyn FnMut(&str, Role) -> Result<String, String> + 'c;

/// *document* with every string in it changed.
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
        result.insert(map_key(key, change)?, value);
    }
    Ok(Value::Dict(result))
}

fn map_key(key: &Value, change: &mut Change<'_>) -> Result<Value, String> {
    match key {
        Value::Str(text) => change(text, Role::Key).map(Value::Str),
        other => Ok(other.clone()),
    }
}

fn map_value(node: &Value, is_template: bool, change: &mut Change<'_>) -> Result<Value, String> {
    match node {
        Value::Str(text) if is_template => change(text, Role::Template).map(Value::Str),
        Value::Str(text) => change(text, Role::Text).map(Value::Str),
        Value::Dict(dict) => {
            let is_template = is_template && !is_reference(dict);
            map_fields(dict, |_, _| is_template, change)
        }
        Value::List(items) => items
            .iter()
            .map(|item| map_value(item, is_template, change))
            .collect::<Result<_, _>>()
            .map(Value::List),
        other => Ok(other.clone()),
    }
}

/// Whether a tool's `params` take *dict* for a `{from: <path>}`
/// (`core/tool.py::param_reference`).
fn is_reference(dict: &Dict) -> bool {
    get(dict, "from").is_some_and(|path| path.as_str().is_some())
        && dict.keys().all(|key| is_one_of(key, &REFERENCE_KEYS))
}

fn is_cel(effect: &Dict) -> bool {
    let provider = get(effect, "provider").and_then(Value::as_str);
    py_strip(provider.unwrap_or("")).to_lowercase() == "cel"
}

fn map_fields(
    dict: &Dict,
    is_template: impl Fn(&Value, &Value) -> bool,
    change: &mut Change<'_>,
) -> Result<Value, String> {
    let mut result = Dict::new();
    for (key, value) in dict {
        let mapped = map_value(value, is_template(key, value), change)?;
        result.insert(map_key(key, change)?, mapped);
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
    // What is rendered again depends on these two, and they can be tags.
    let mut kind = Dict::new();
    for name in ["type", "provider"] {
        if let Some(value) = get(effect, name) {
            let value = map_value(value, false, change)?;
            kind.insert(Value::Str(name.to_string()), value);
        }
    }
    let (is_use, is_tool) = (type_of(&kind) == "use", type_of(&kind) == "tool");
    let mut result = Dict::new();
    for (key, value) in effect {
        let mapped = match value {
            _ if kind.contains_key(key) => kind[key].clone(),
            _ if is_one_of(key, &EFFECT_LISTS) => map_effects(value, change)?,
            Value::Dict(condition) if is_one_of(key, &CONDITION_FIELDS) => {
                let is_template = |name: &Value, _: &Value| is_one_of(name, &CONDITION_TEMPLATES);
                map_fields(condition, is_template, change)?
            }
            Value::Dict(inputs) if is_one_of(key, &["inputs"]) => {
                let is_template = |_: &Value, one: &Value| is_use && one.as_str().is_some();
                map_fields(inputs, is_template, change)?
            }
            // A param can be called `from`. Those of `cel` and of a prompt are
            // never rendered.
            Value::Dict(params) if is_one_of(key, &["params"]) => {
                map_fields(params, |_, _| is_tool && !is_cel(&kind), change)?
            }
            Value::Dict(split) if is_one_of(key, &["split"]) => {
                map_fields(split, |name, _| is_one_of(name, &["merge"]), change)?
            }
            _ => map_value(value, is_one_of(key, &TEMPLATE_FIELDS), change)?,
        };
        result.insert(map_key(key, change)?, mapped);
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
    map_strings(document, &mut |text, role| {
        if role == Role::Key {
            return Ok(text.to_string());
        }
        Ok(match render(text, around, &names, clashes, true)? {
            Rendered::Plain(text) => text,
            Rendered::Marked(marked) => {
                let text = marked.with_marked_braces(|_| true);
                marked.unmarked(&text, role == Role::Template)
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
        let rendered = render(template, around, names, clashes, false)?;
        let text = match &rendered {
            Rendered::Plain(text) => electricity_yaml::clean_yaml_fences(text),
            Rendered::Marked(marked) => {
                let own = marked.own_values();
                let text = marked.with_marked_braces(|number| !own.contains(&number));
                electricity_yaml::clean_yaml_fences(&text)
            }
        };
        let document = electricity_yaml::load_yaml(&text);
        Ok((rendered, text, document))
    };
    let names = Names::of(inline_as_written(template).as_ref(), around.ctx);
    let (mut rendered, mut text, mut document) = attempt(&names)?;
    if let Ok(found) = &document {
        let found = match &rendered {
            Rendered::Plain(_) => Names::of(Some(found), around.ctx),
            Rendered::Marked(marked) => {
                let own = marked.marks.own;
                let read = map_strings(found, &mut |text, _| Ok(text.replace(own, "")))?;
                Names::of(Some(&read), around.ctx)
            }
        };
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
        Ok(document) => Ok(map_strings(&document, &mut |one, role| {
            Ok(marked.unmarked(one, role == Role::Template))
        })?),
    };
    Ok(ChildText {
        text: readable,
        document,
    })
}

/// The same as in Circuitry's `tests/core/test_child_templates.py`, where the
/// rest is as well; the engines are compared by `tests/state_paths.rs` of the
/// `electricity` crate and by the conformance cases.
#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(text: &str) -> Value {
        electricity_yaml::load_yaml(text).unwrap()
    }

    /// The first step of a plan with *step* alone.
    fn rendered(step: &str, around: &Value) -> Value {
        let around = Around {
            ctx: around,
            declared_prompts: &IndexMap::new(),
            effect_names: &BTreeSet::new(),
            escape: true,
        };
        let plan = yaml(&format!("effects:\n- {step}\n- {{type: yield, name: a}}"));
        let plan = render_child_document(&plan, &around, &mut Vec::new()).unwrap();
        at(&plan, &["effects"]).as_list().unwrap()[0].clone()
    }

    fn at<'v>(value: &'v Value, path: &[&str]) -> &'v Value {
        path.iter().fold(value, |value, key| {
            get(value.as_dict().unwrap(), key).unwrap()
        })
    }

    #[test]
    fn a_value_is_as_it_is_where_nothing_is_rendered() {
        let around = yaml("prime: {v: {value: '{{x}}'}}");
        let prompt = "{type: prompt, name: p, params: {stop: ['{{{prime.v.value}}}']}, \
                      split: {separator: '{{{prime.v.value}}}', merge: {template: '{{{prime.v.value}}}'}}}";
        let prompt = rendered(prompt, &around);
        assert_eq!(*at(&prompt, &["params"]), yaml("{stop: ['{{x}}']}"));
        assert_eq!(*at(&prompt, &["split", "separator"]), yaml("'{{x}}'"));
        let merge = at(&prompt, &["split", "merge", "template"])
            .as_str()
            .unwrap();
        assert_eq!(merge, as_template("{{", false) + "x}}");
    }

    #[test]
    fn a_step_of_a_plan_is_what_its_type_and_provider_render_to() {
        let around = yaml("prime: {v: {value: '{{x}}'}, kind: {value: use}, name: {value: cel}}");
        for (kind, field, is_quoted) in [
            ("type: '{{{prime.kind.value}}}'", "inputs", true),
            (
                "type: tool, provider: '{{{prime.name.value}}}'",
                "params",
                false,
            ),
        ] {
            let step = format!("{{{kind}, name: s, {field}: {{x: '{{{{{{prime.v.value}}}}}}'}}}}");
            let step = rendered(&step, &around);
            let read = at(&step, &[field, "x"]).as_str().unwrap();
            assert_eq!(read.starts_with("{{=<0% "), is_quoted, "{read}");
        }
    }

    #[test]
    fn the_length_of_a_value_adds_no_tags() {
        let template = "{{{prime.v.value}}} {{prime.a.value}} {{{prime.v.value}}}{{prime.v.value}}";
        for tag in ["{{#a}}", "{{=<% %>=}}", "{{prime.a.value}}", "{{{", "<0%{{"] {
            for times in [1, 1000] {
                let value = tag.repeat(times) + "x";
                let around = yaml(&format!("prime: {{v: {{value: '{value}'}}}}"));
                let step = format!("{{type: yield, name: b, template: '{template}'}}");
                let step = rendered(&step, &around);
                let tokens =
                    electricity_template::tokens(at(&step, &["template"]).as_str().unwrap());
                let is_tag = |token: &electricity_template::TokenKind| {
                    !matches!(token, electricity_template::TokenKind::Literal(_))
                };
                assert_eq!(
                    tokens.unwrap().into_iter().filter(is_tag).count(),
                    5,
                    "{tag}"
                );
            }
        }
    }
}
