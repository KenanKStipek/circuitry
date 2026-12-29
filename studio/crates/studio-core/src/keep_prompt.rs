//! Puts a prompt into a document, or another model, as the smallest edit of its text. Whatever the
//! edit is, the text is read again before it is handed out: it says exactly the new prompt then, and
//! nothing else in it is different. An edit that can't do that is refused with a sentence.

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use electricity_compiler::inspect::Format;
use electricity_value::{Dict, Value};
use electricity_yaml::{
    Document, Node, Style, compose_json_with_positions, compose_with_positions, load_yaml,
};

use crate::document::Fix;

const SHARED: &str = "This text can't be changed here by itself: another place in the document \
                      uses it too (an anchor, an alias or a merge key). Change it in the document";

/// Where a step's prompt is in the document.
#[derive(Debug, Clone, PartialEq)]
pub enum Prompt {
    /// In the document. `place` is its path there, `effects[0].template`.
    Text { place: String, text: String },
    /// In a file, named beside the document.
    File { place: String, file: String },
    /// In a file that the run finds itself (`{file: {from: ...}}`).
    FileOfTheRun,
}

/// A document's text, read with the place of everything in it.
struct Read<'t> {
    /// As it is given.
    text: &'t str,
    /// Its places count in a text of its own, in which each line ends with one `\n`.
    document: Document,
    said: Value,
    is_json: bool,
}

impl<'t> Read<'t> {
    fn of(text: &'t str, path: &Path) -> Result<Self, String> {
        let is_json = match Format::of(path) {
            Some(Format::Toon) => return Err("A TOON document can't be changed here".to_string()),
            format => format == Some(Format::Json),
        };
        let document = match is_json {
            true => compose_json_with_positions(text),
            false => compose_with_positions(text),
        };
        let said = match is_json {
            true => electricity_json::loads(text).map_err(|error| error.to_string()),
            false => load_yaml(text).map_err(|error| error.cof_message()),
        };
        Ok(Read {
            text,
            document,
            said: said.map_err(|error| format!("The document can't be read: {error}"))?,
            is_json,
        })
    }

    /// How its lines end.
    fn newline(&self) -> &'static str {
        if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        }
    }

    /// The node at *place*, `effects[1].then[0].template`, if it is written there itself.
    fn node(&self, place: &str) -> Result<Rc<Node>, String> {
        let gone = || format!("The document has no {place}");
        let mut node = self.document.root.clone().ok_or_else(gone)?;
        for part in parts(place) {
            if node.is_alias() {
                return Err(SHARED.to_string());
            }
            let next = match part {
                Part::At(nth) => node.items().get(nth).cloned(),
                Part::Named(name) => value(&node, name),
            };
            node = match next {
                Some(next) => next,
                None if node.pairs().iter().any(|(key, _)| key.is_merge_key()) => {
                    return Err(SHARED.to_string());
                }
                None => return Err(gone()),
            };
        }
        if node.is_alias() {
            return Err(SHARED.to_string());
        }
        Ok(node)
    }
}

enum Part<'a> {
    Named(&'a str),
    At(usize),
}

fn parts(place: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    for segment in place.split('.') {
        let (name, rest) = segment.split_once('[').unwrap_or((segment, ""));
        if !name.is_empty() {
            parts.push(Part::Named(name));
        }
        let numbers = rest
            .split('[')
            .filter_map(|nth| nth.trim_end_matches(']').parse().ok());
        parts.extend(numbers.map(Part::At));
    }
    parts
}

fn value(node: &Node, name: &str) -> Option<Rc<Node>> {
    let mut pairs = node.pairs().iter();
    let (_, value) = pairs.find(|(key, _)| key.text() == Some(name))?;
    Some(Rc::clone(value))
}

/// The value at *place* in what a document says.
fn said_at<'v>(value: &'v mut Value, place: &str) -> Option<&'v mut Value> {
    parts(place)
        .into_iter()
        .try_fold(value, |value, part| match part {
            Part::At(nth) => value.as_list_mut()?.get_mut(nth),
            Part::Named(name) => value.as_dict_mut()?.get_mut(&Value::from(name)),
        })
}

/// The same, only to look at.
pub fn at_place<'v>(value: &'v Value, place: &str) -> Option<&'v Value> {
    let mut parts = parts(place).into_iter();
    parts.try_fold(value, |value, part| match part {
        Part::At(nth) => value.as_list()?.get(nth),
        Part::Named(name) => value.as_dict()?.get(&Value::from(name)),
    })
}

/// The prompt of the step at *step*, its `document_path`, as it is written.
pub fn prompt_of(text: &str, path: &Path, step: &str) -> Result<Prompt, String> {
    let read = Read::of(text, path)?;
    let node = read.node(step)?;
    let node = node.resolved();
    let place = match value(node, "template") {
        Some(_) => format!("{step}.template"),
        None => {
            let messages = value(node, "messages").ok_or("This step has no prompt")?;
            let role = |item: &Rc<Node>| {
                let role = value(item.resolved(), "role")?;
                role.resolved().text().map(str::to_string)
            };
            let messages = messages.resolved();
            let mut items = messages.items().iter();
            // The others say how to answer, this one what is asked.
            let nth = items.rposition(|item| role(item).as_deref() == Some("user"));
            let nth = nth.ok_or("This step has no message from a user")?;
            format!("{step}.messages[{nth}].content")
        }
    };
    let mut said = read.said.clone();
    let said = said_at(&mut said, &place).ok_or("This step has no prompt")?;
    if let Some(text) = said.as_str() {
        let text = text.to_string();
        return Ok(Prompt::Text { place, text });
    }
    match said.as_dict().and_then(|it| it.get(&Value::from("file"))) {
        Some(Value::Str(file)) => Ok(Prompt::File {
            place,
            file: file.to_string(),
        }),
        Some(_) => Ok(Prompt::FileOfTheRun),
        None => Err("This step has no prompt".to_string()),
    }
}

/// The number of the first line of the text at *place*.
pub fn line_of(text: &str, path: &Path, place: &str) -> Option<u32> {
    let read = Read::of(text, path).ok()?;
    let node = read.node(place).ok()?;
    let start = read.document.span(&node.range).start.line;
    // A block begins below its sign.
    let is_block = matches!(style(&node), Some(Style::Literal | Style::Folded));
    u32::try_from(start + 1 + usize::from(is_block)).ok()
}

/// The edit that makes the value at *place* the text *new*.
pub fn put(text: &str, path: &Path, place: &str, new: &str) -> Result<Fix, String> {
    let read = Read::of(text, path)?;
    let node = read.node(place)?;
    let mut wanted = read.said.clone();
    *said_at(&mut wanted, place).ok_or(SHARED)? = Value::from(new);
    let own = read.document.text();
    let range = match style(&node) {
        // After a text that keeps its last lines (`|+`), they are a part of it.
        Some(Style::Literal | Style::Folded) if header(own, &node).contains('+') => {
            let rest = &own[node.range.end..];
            let blank = rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
            let blank = rest[..blank].rfind('\n').unwrap_or(0);
            node.range.start..node.range.end + blank
        }
        _ => node.range.clone(),
    };
    let writer = Writer::of(&read, &node, new);
    let candidates = writer.candidates().into_iter();
    first_that_says(
        &read,
        path,
        &wanted,
        candidates.map(|new| (range.clone(), new)),
    )
}

/// What the step at *step* itself says of its adapter and of its model.
pub fn own_model(text: &str, path: &Path, step: &str) -> (Option<String>, Option<String>) {
    let read = Read::of(text, path);
    let node = read.as_ref().ok().and_then(|read| read.node(step).ok());
    let said = |name: &str| {
        let value = value(node.as_ref()?.resolved(), name)?;
        value.resolved().text().map(str::to_string)
    };
    match said("provider") {
        Some(provider) if provider.contains(':') => {
            let (provider, model) = provider.split_once(':').unwrap_or_default();
            (Some(provider.to_string()), Some(model.to_string()))
        }
        provider => (provider, said("model")),
    }
}

/// The edit that sets the key *name* of the step at *step* to *new*. A key that isn't there is put
/// before its prompt.
pub fn set_key(text: &str, path: &Path, step: &str, name: &str, new: &str) -> Result<Fix, String> {
    let read = Read::of(text, path)?;
    let node = read.node(step)?;
    if value(&node, name).is_some() {
        return put(text, path, &format!("{step}.{name}"), new);
    }
    let mut pairs = node.pairs().iter();
    let before = pairs.find(|(key, _)| matches!(key.text(), Some("template" | "messages")));
    let (key, _) = before.or(node.pairs().first()).ok_or(SHARED)?;
    let mut wanted = read.said.clone();
    let said = said_at(&mut wanted, step).and_then(Value::as_dict_mut);
    let said = said.ok_or(SHARED)?;
    let mut with = Dict::new();
    for (old, value) in std::mem::take(said).iter() {
        if old.as_str() == key.text() {
            with.insert(Value::from(name), Value::from(new));
        }
        with.insert(old.clone(), value.clone());
    }
    *said = with;
    let own = read.document.text();
    let at = key.range.start;
    let quoted = double_quoted(new);
    let name = match read.is_json {
        true => double_quoted(name),
        false => name.to_string(),
    };
    let next = String::from("\n") + &" ".repeat(indent_of(own, at));
    let candidates = [
        format!("{name}: {new}{next}"),
        format!("{name}: {quoted}{next}"),
        format!("{name}: {new}, "),
        format!("{name}: {quoted}, "),
    ];
    // In JSON, and in braces, only a comma ends a value.
    let candidates = candidates.into_iter().map(|new| (at..at, new));
    first_that_says(&read, path, &wanted, candidates)
}

/// *text* with *edit* made in it.
pub fn applied(text: &str, edit: &Fix) -> String {
    let (start, end) = (edit.span.start.offset, edit.span.end.offset);
    let (start, end) = (start as usize, end as usize);
    format!("{}{}{}", &text[..start], edit.text, &text[end..])
}

/// The first edit after which the document says what is *wanted*, without what stays the same.
fn first_that_says(
    read: &Read,
    path: &Path,
    wanted: &Value,
    edits: impl Iterator<Item = (Range<usize>, String)>,
) -> Result<Fix, String> {
    let own = read.document.text();
    // As it is written, for `1`, `1.0` and `true` are the same number.
    let wanted = wanted.py_repr();
    for (range, new) in edits {
        let (start, end) = around_the_same(&own[range.clone()], &new);
        let place = range.start + start..range.end - end;
        let edit = Fix {
            span: read.document.span(&place).into(),
            text: new[start..new.len() - end].replace('\n', read.newline()),
        };
        let whole = applied(read.text, &edit);
        if Read::of(&whole, path).is_ok_and(|read| read.said.py_repr() == wanted) {
            return Ok(edit);
        }
    }
    Err(SHARED.to_string())
}

/// How many bytes at the start, and at the end, are the same.
fn around_the_same(old: &str, new: &str) -> (usize, usize) {
    let same = |pairs: &mut dyn Iterator<Item = (char, char)>| {
        let same = pairs.take_while(|(old, new)| old == new);
        same.map(|(old, _)| old.len_utf8()).sum::<usize>()
    };
    let start = same(&mut old.chars().zip(new.chars()));
    let (old, new) = (&old[start..], &new[start..]);
    let end = same(&mut old.chars().rev().zip(new.chars().rev()));
    (start, end)
}

fn style(node: &Node) -> Option<Style> {
    match &node.kind {
        electricity_yaml::Kind::Scalar { style, .. } => Some(*style),
        _ => None,
    }
}

/// The first line of a block: `|-  # why`.
fn header<'t>(own: &'t str, node: &Node) -> &'t str {
    let block = &own[node.range.clone()];
    block.split(['\r', '\n']).next().unwrap_or_default()
}

/// How far the thing at *at* is from the start of its line, in characters.
fn indent_of(own: &str, at: usize) -> usize {
    let line = own[..at].rfind('\n').map_or(0, |end| end + 1);
    own[line..at].trim_start_matches('\u{feff}').chars().count()
}

struct Writer<'a> {
    new: &'a str,
    is_json: bool,
    old: Option<Style>,
    /// What comes after `|` in the first line, but for the signs: a comment.
    comment: &'a str,
    /// Where the key stands that the text belongs to.
    key: usize,
    /// Of the lines that are there, or else two more than the key.
    indent: usize,
    /// `key:` with nothing after it.
    is_empty: bool,
}

impl<'a> Writer<'a> {
    fn of(read: &'a Read<'_>, node: &Node, new: &'a str) -> Self {
        let own = read.document.text();
        let old = style(node);
        let is_block = matches!(old, Some(Style::Literal | Style::Folded));
        let first = if is_block { header(own, node) } else { "" };
        let signs = |c: char| matches!(c, '|' | '>' | '+' | '-') || c.is_ascii_digit();
        let lines = own[node.range.clone()].lines().skip(1);
        let mut lines = lines.filter(|line| !line.trim().is_empty());
        let of_line = |line: &str| line.len() - line.trim_start_matches(' ').len();
        let line = own[..node.range.start].rfind('\n').map_or(0, |end| end + 1);
        let start = own[line..node.range.start].trim_start_matches('\u{feff}');
        // The signs of a list are a part of where the key stands: `- name: a`.
        let key = start.len() - start.trim_start_matches([' ', '-']).len();
        let there = lines.next().map(of_line).filter(|_| is_block);
        Writer {
            new,
            is_json: read.is_json,
            old,
            comment: first.trim_start_matches(signs),
            // The first line can be deeper than the others, where a number says so.
            indent: match first.contains(|c: char| c.is_ascii_digit()) {
                true => key + 2,
                false => there.unwrap_or(key + 2),
            },
            key,
            is_empty: node.range.is_empty(),
        }
    }

    fn candidates(&self) -> Vec<String> {
        let double = double_quoted(self.new);
        if self.is_json {
            return vec![double];
        }
        let plain = self.new.to_string();
        let single = format!("'{}'", self.new.replace('\'', "''"));
        let mut all = Vec::new();
        let is_one_line = !self.new.contains(['\n', '\r']);
        let is_block = matches!(self.old, Some(Style::Literal | Style::Folded));
        if is_block || !is_one_line {
            all.push(self.block(false));
            all.push(self.block(true));
            // The last line of the document may have no end.
            all.push(self.block(false) + "\n");
            all.push(self.block(true) + "\n");
        }
        if is_one_line {
            all.extend(match self.old {
                Some(Style::DoubleQuoted) => vec![double.clone(), single],
                Some(Style::SingleQuoted) => vec![single, double.clone()],
                _ => vec![plain, single, double.clone()],
            });
        }
        all.push(double);
        if self.is_empty {
            all.iter_mut().for_each(|text| text.insert(0, ' '));
        }
        all
    }

    /// The text as it is, line by line, after `|`.
    fn block(&self, says_its_indent: bool) -> String {
        let body = self.new.trim_end_matches('\n');
        let after = self.new.len() - body.len();
        let end = match after {
            0 => "-",
            1 => "",
            _ => "+",
        };
        let number = match says_its_indent {
            true => (self.indent - self.key).to_string(),
            false => String::new(),
        };
        let mut text = format!("|{number}{end}{}", self.comment);
        for line in body.split('\n') {
            text.push('\n');
            if !line.is_empty() {
                text += &" ".repeat(self.indent);
                text += line;
            }
        }
        (1..after).for_each(|_| text.push('\n'));
        text
    }
}

fn double_quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            '\n' => quoted += "\\n",
            '\r' => quoted += "\\r",
            '\t' => quoted += "\\t",
            _ if c.is_control()
                || matches!(
                    c,
                    '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
                ) =>
            {
                quoted += &format!("\\u{:04x}", c as u32);
            }
            _ => quoted.push(c),
        }
    }
    quoted + "\""
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every way to write the prompt of the step `it`: what stands before it, the prompt, and what
    /// stands after it.
    const SHAPES: [(&str, &str, &str); 20] = [
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "|\n      Old.\n      {{prime.a.value}}\n",
            "  - {type: yield, name: z, template: end}\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "|-  # why\n      Old.\n",
            "\n    # A comment.\n    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "|+\n      Old.\n\n\n",
            "    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "|2\n        Deeper first.\n      Old.\n",
            "    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            ">\n      Folded\n      into one.\n\n      Two.\n",
            "    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            ">-\n      Folded.\n",
            "\n\n    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "Plain text",
            "   # said once\n    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "Plain text\n      on two lines",
            "\n    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "'It''s quoted'",
            "\n    model: b\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "\"Quoted\\ntwice\"",
            "\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "\"Quoted\\\n      over lines\"",
            "",
        ),
        (
            "effects: [{type: prompt, name: it, template: ",
            "Old one",
            ", model: b}, {type: yield, name: z, template: end}]\n",
        ),
        (
            "effects:\n  - {type: prompt, template: ",
            "\"{{input.a}}, old\"",
            ", name: it}\n",
        ),
        (
            "effects:\n- template: ",
            "|\n    Old.\n",
            "  name: it\n  type: prompt\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    messages:\n      - {role: system, content: Be short.}\n      - role: user\n        content: ",
            "|\n          Old.\n",
            "\n# The end.\n",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "|\n      Old, without an end",
            "",
        ),
        (
            "effects:\n  - type: prompt\n    name: it\n    template: ",
            "''",
            "\n    model: b\n",
        ),
        (
            "effects:\n      -   type: prompt\n          name: it\n          template: ",
            "|\n                   Far in.\n",
            "          model: b\n",
        ),
        (
            "{\"effects\": [{\"type\": \"prompt\", \"name\": \"it\", \"template\": ",
            "\"Old\\n\\u00e4\"",
            ", \"model\": \"b\"}]}\n",
        ),
        (
            "\u{feff}# ä\neffects:\n  - type: prompt\n    name: it\n    template: ",
            "!!str 12",
            "\n    model: b\n",
        ),
    ];

    /// Such a text as a person or a model writes, and worse.
    const PIECES: [&str; 32] = [
        "a",
        "Reply with {{prime.a.value}}",
        " ",
        "  ",
        "\n",
        "\n",
        "\n\n",
        "\t",
        "# no comment",
        " # x",
        ": ",
        "key: value",
        "- item",
        "'",
        "\"",
        "\\",
        "{{{x}}}",
        "ä€",
        "😀",
        "|",
        ">",
        "%",
        "@",
        "`",
        "yes",
        "12",
        "null",
        "---",
        "...",
        "\u{2028}",
        "\u{85}",
        "\r",
    ];

    fn path(before: &str) -> &'static Path {
        Path::new(if before.starts_with('{') {
            "a.json"
        } else {
            "a.yml"
        })
    }

    /// Puts *new* there, and says how the prompt is written now. Nothing around it may be different.
    fn kept(shape: (&str, &str, &str), new: &str) -> String {
        let (before, old, after) = shape;
        let text = format!("{before}{old}{after}");
        let Prompt::Text { place, .. } = prompt_of(&text, path(before), "effects[0]").unwrap()
        else {
            panic!("no text in {text}");
        };
        let edit = put(&text, path(before), &place, new);
        let edit = edit.unwrap_or_else(|error| panic!("{error}: {new:?} in\n{text}"));
        let whole = applied(&text, &edit);
        let Prompt::Text { text: now, .. } = prompt_of(&whole, path(before), "effects[0]").unwrap()
        else {
            panic!("no text in {whole}");
        };
        assert_eq!(now, new, "{whole}");
        let inside = whole
            .strip_prefix(before)
            .and_then(|rest| rest.strip_suffix(after));
        inside
            .unwrap_or_else(|| panic!("more changed than {old:?}:\n{whole}"))
            .to_string()
    }

    #[test]
    fn any_text_can_stand_in_any_shape_and_nothing_else_changes() {
        // A number of its own for each time, and always the same ones.
        let mut seed = 1107_u64;
        let mut next = |below: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % below
        };
        for round in 0..4000 {
            let new: String = (0..next(9)).map(|_| PIECES[next(PIECES.len())]).collect();
            let (before, old, after) = SHAPES[round % SHAPES.len()];
            let windows = |text: &str| text.replace('\n', "\r\n");
            if round % 3 == 0 && !before.starts_with('{') {
                kept((&windows(before), &windows(old), &windows(after)), &new);
            } else {
                kept((before, old, after), &new);
            }
        }
    }

    #[test]
    fn a_prompt_stays_as_it_was_written() {
        let two = "First: # one.\n\n  {{prime.a.value}}\n";
        assert_eq!(
            kept(SHAPES[0], two),
            "|\n      First: # one.\n\n        {{prime.a.value}}\n"
        );
        assert_eq!(
            kept(SHAPES[1], "New.\nMore."),
            "|-  # why\n      New.\n      More.\n"
        );
        assert_eq!(kept(SHAPES[8], "It's new"), "'It''s new'");
        assert_eq!(kept(SHAPES[9], "It's new"), "\"It's new\"");
        assert_eq!(kept(SHAPES[7], "New"), "New");
        assert_eq!(kept(SHAPES[7], "New: this"), "'New: this'");
        assert_eq!(kept(SHAPES[7], "One\nTwo"), "|-\n      One\n      Two");
        assert_eq!(kept(SHAPES[11], "One, two"), "'One, two'");
        assert_eq!(
            kept(SHAPES[17], "One\nTwo\n"),
            "|\n                   One\n                   Two\n"
        );
    }

    #[test]
    fn an_edit_is_only_what_is_different() {
        let text = "effects:\n  - type: prompt\n    name: it\n    template: |\n      One\n      Two\n      Three\n";
        let edit = put(
            text,
            Path::new("a.yml"),
            "effects[0].template",
            "One\n2wo\nThree\n",
        )
        .unwrap();
        assert_eq!(
            (
                edit.text.as_str(),
                edit.span.start.line,
                edit.span.start.column
            ),
            ("2", 5, 6)
        );
        assert_eq!(edit.span.end.column, 7);
    }

    #[test]
    fn a_prompt_that_something_else_uses_is_refused() {
        let anchor = "effects:\n  - {type: prompt, name: a, template: &t Hello}\n  - {type: prompt, name: b, template: *t}\n";
        let merged = "x: &x {template: Hello}\neffects:\n  - {<<: *x, type: prompt, name: a}\n";
        let step = "one: &s {type: prompt, name: a, template: Hello}\neffects:\n  - *s\n";
        for (text, place) in [
            (anchor, "effects[0].template"),
            (anchor, "effects[1].template"),
            (merged, "effects[0].template"),
            (step, "effects[0].template"),
        ] {
            assert_eq!(
                put(text, Path::new("a.yml"), place, "New"),
                Err(SHARED.to_string()),
                "{text}"
            );
        }
        let toon = put("", Path::new("a.toon"), "effects[0].template", "New");
        assert_eq!(toon.unwrap_err(), "A TOON document can't be changed here");
    }

    #[test]
    fn a_prompt_from_a_file_names_it() {
        let of = |template: &str| {
            let text = format!("effects:\n  - {{type: prompt, name: a, template: {template}}}\n");
            prompt_of(&text, Path::new("a.yml"), "effects[0]")
        };
        let file = Prompt::File {
            place: "effects[0].template".to_string(),
            file: "prompts/a.md".to_string(),
        };
        assert_eq!(of("{file: prompts/a.md}"), Ok(file));
        assert_eq!(
            of("{file: {from: prime.x.value}, within: /a}"),
            Ok(Prompt::FileOfTheRun)
        );
        // For a try, its text stands in the document.
        let text = "effects:\n  - type: prompt\n    name: a\n    template: {file: a.md}\n";
        let edit = put(
            text,
            Path::new("a.yml"),
            "effects[0].template",
            "One\nTwo\n",
        )
        .unwrap();
        assert!(
            applied(text, &edit).ends_with("template: |\n      One\n      Two\n"),
            "{edit:?}"
        );
    }

    #[test]
    fn a_model_is_set_where_it_is_or_before_the_prompt() {
        let set = |text: &str, file: &str, name: &str, new: &str| {
            let edit = set_key(text, Path::new(file), "effects[0]", name, new).unwrap();
            applied(text, &edit)
        };
        let block = "effects:\r\n  - type: prompt\r\n    name: a\r\n    template: Hello # hi\r\n    model: old # why\r\n";
        assert_eq!(
            set(block, "a.yml", "model", "qwen4:8b"),
            block.replace("old", "qwen4:8b")
        );
        let with = set(block, "a.yml", "provider", "ollama");
        assert_eq!(
            with,
            block.replace("    template", "    provider: ollama\r\n    template")
        );
        let braces = "effects: [{type: prompt, name: a, template: Hello}]";
        assert_eq!(
            set(braces, "a.yml", "model", "12"),
            braces.replace("template", "model: \"12\", template")
        );
        let first = "effects:\n  - template: Hello\n    type: prompt\n    name: a\n";
        assert_eq!(
            set(first, "a.yml", "model", "x"),
            first.replace("template: Hello", "model: x\n    template: Hello")
        );
        let json = r#"{"effects": [{"type": "prompt", "name": "a", "template": "Hello"}]}"#;
        assert_eq!(
            set(json, "a.json", "model", "x"),
            json.replace("\"template", "\"model\": \"x\", \"template")
        );
    }
}
