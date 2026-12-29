//! Where everything in a document is: the composed tree with a start and
//! an end for every key, scalar, sequence and mapping, for a program that
//! shows a document (an editor, a drawing) rather than runs one.
//!
//! The same `saphyr-parser` events as [`crate::load_yaml`] reads, so the
//! two never disagree about what a text says. `load_yaml` itself knows
//! nothing of this module and does no more work for it.
//!
//! # Which characters a node covers
//!
//! A parser reports the end of a block mapping where the *next* token
//! starts, comments and blank lines later, and a block scalar's start at
//! its first line rather than at its `|`. Circuitry's own reader reports
//! other places again. So only the end of a scalar and the kind of a
//! collection come from the parser; the rest is read from the text, by
//! rules `core/positions.py` follows too, which is what makes both engines
//! name the same place:
//!
//! - A node starts at its own first character, after its anchor and tag.
//! - A plain or block scalar, and a block collection, end at their last
//!   character that isn't white space; a block scalar starts at its `|` or
//!   `>`.
//! - A flow collection and a quoted scalar include their closing sign.
//! - A value left out (`key:`) is an empty place right after the `:`, `-`,
//!   anchor or tag before it.
//! - An alias (`*name`) covers the place where it is *used*, and says so
//!   ([`Kind::Alias`]); what it stands for has its own place at the anchor.
//!
//! # A text that doesn't parse
//!
//! An editor's text is broken half of the time. [`compose_with_positions`]
//! then returns the tree as far as it was read, with the error and
//! [`Document::read_to`], the end of the last thing that was read: the text
//! up to there is a good prefix. The parser underneath can't resume after
//! an error, so nothing after it is in the tree.

use crate::compose::{
    Composer, container_tag, is_printable, pull, reject_non_printable, scalar_tag,
};
use crate::error::{Mark, YamlError};
use crate::scalar;
use crate::text_map::{self, TextMap};
use electricity_value::{Dict, Value};
use saphyr_parser::{Event, Marker, Parser, ScalarStyle, Span as ParserSpan, StrInput};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// One place in a file. `line` and `column` count from 0, `column` in
/// characters (Unicode code points, a leading byte-order mark not
/// counted); `offset` is in bytes of the text as it was given, `\r\n`
/// included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Position {
    pub line: usize,
    pub column: usize,
    pub offset: usize,
}

/// From `start` up to, not including, `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

/// How a scalar is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    SingleQuoted,
    DoubleQuoted,
    /// `|`
    Literal,
    /// `>`
    Folded,
}

/// A node and the characters it covers: `range` is in bytes of the
/// document's own [`Document::text`]; [`Document::span`] turns it into a
/// place in the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub range: Range<usize>,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Scalar {
        text: String,
        style: Style,
        /// The resolved tag, `tag:yaml.org,2002:int`.
        tag: String,
    },
    Sequence {
        items: Vec<Rc<Node>>,
        tag: String,
    },
    /// In the order they're written; a merge key (`<<`) is an ordinary pair
    /// here, [`Node::is_merge_key`].
    Mapping {
        pairs: Vec<(Rc<Node>, Rc<Node>)>,
        tag: String,
    },
    /// `*name`, used here. `target` is `None` only when the anchor was still
    /// open (an alias inside what it names).
    Alias {
        name: String,
        target: Option<Rc<Node>>,
    },
}

impl Node {
    /// The node itself, or what it stands for if it is an alias.
    pub fn resolved(&self) -> &Node {
        match &self.kind {
            Kind::Alias {
                target: Some(target),
                ..
            } => target,
            _ => self,
        }
    }

    pub fn is_alias(&self) -> bool {
        matches!(self.kind, Kind::Alias { .. })
    }

    /// `<<`, whose value's own pairs are read as if they were written here.
    pub fn is_merge_key(&self) -> bool {
        matches!(&self.kind, Kind::Scalar { tag, .. } if tag == scalar::TAG_MERGE)
    }

    /// The text of a scalar, whatever its type; `None` for a collection.
    pub fn text(&self) -> Option<&str> {
        match &self.resolved().kind {
            Kind::Scalar { text, .. } => Some(text),
            _ => None,
        }
    }

    /// This mapping's pairs, or none.
    pub fn pairs(&self) -> &[(Rc<Node>, Rc<Node>)] {
        match &self.resolved().kind {
            Kind::Mapping { pairs, .. } => pairs,
            _ => &[],
        }
    }

    /// This sequence's items, or none.
    pub fn items(&self) -> &[Rc<Node>] {
        match &self.resolved().kind {
            Kind::Sequence { items, .. } => items,
            _ => &[],
        }
    }
}

/// A composed document and its places.
#[derive(Debug, Clone)]
pub struct Document {
    /// `None` for an empty text, or one that breaks before its first node.
    pub root: Option<Rc<Node>>,
    /// Why the tree stops where it does. Only what the *parser* objects to:
    /// a duplicate key or an unknown tag parses, and [`crate::load_yaml`]
    /// reports it.
    pub error: Option<YamlError>,
    text: String,
    lines: Lines,
    read_to: usize,
}

impl Document {
    /// The text every [`Node::range`] is in: the text as given, with each
    /// line break as one `\n` and without a byte-order mark, which is what
    /// both engines read.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The end of the last thing that was read: the whole text, or for a
    /// broken one as far as it was good.
    pub fn read_to(&self) -> Position {
        self.position(self.read_to)
    }

    /// The place in the file of a byte of [`Self::text`].
    pub fn position(&self, offset: usize) -> Position {
        self.lines.position(&self.text, offset)
    }

    pub fn span(&self, range: &Range<usize>) -> Span {
        Span {
            start: self.position(range.start),
            end: self.position(range.end),
        }
    }

    /// The place of an error's own mark.
    pub fn position_of_mark(&self, mark: Mark) -> Position {
        self.position(self.lines.offset(&self.text, mark))
    }

    /// Where each character of a scalar's text is written: for a place
    /// inside a template. An alias has no text of its own here, only at its
    /// anchor (`None`), and neither has a collection.
    pub fn text_map(&self, node: &Node) -> Option<TextMap> {
        let Kind::Scalar { text, style, .. } = &node.kind else {
            return None;
        };
        Some(text_map::align(&self.text, &node.range, text, *style))
    }

    /// The value the tree holds, so far as it was read: a repeated key keeps
    /// its last value, and a scalar whose tag has no value is its own text.
    /// [`crate::load_yaml`] is what a run reads; this is for a text that
    /// `load_yaml` refuses.
    pub fn value(&self) -> Value {
        self.root
            .as_deref()
            .map_or(Value::None, |root| self.value_of(root))
    }

    /// [`Self::value`], of one node.
    pub fn value_of(&self, node: &Node) -> Value {
        value_of(node, 0, &mut { crate::MAX_NODES })
    }
}

fn value_of(node: &Node, depth: usize, budget: &mut usize) -> Value {
    if *budget == 0 || depth > crate::MAX_DEPTH {
        return Value::None;
    }
    *budget -= 1;
    match &node.kind {
        Kind::Scalar { text, tag, .. } => {
            crate::compose::resolve_scalar_value(text, tag, Mark { line: 0, column: 0 })
                .unwrap_or_else(|_| Value::Str(text.clone()))
        }
        Kind::Sequence { items, .. } => Value::List(
            items
                .iter()
                .map(|item| value_of(item, depth + 1, budget))
                .collect(),
        ),
        Kind::Mapping { pairs, .. } => {
            let mut dict = Dict::new();
            merge_into(&mut dict, pairs, depth, budget);
            Value::Dict(dict)
        }
        Kind::Alias { target, .. } => target
            .as_deref()
            .map_or(Value::None, |target| value_of(target, depth + 1, budget)),
    }
}

fn merge_into(dict: &mut Dict, pairs: &[(Rc<Node>, Rc<Node>)], depth: usize, budget: &mut usize) {
    for (key, value) in pairs {
        if key.is_merge_key() {
            // The first of several merged mappings wins.
            for source in std::iter::once(value.as_ref())
                .chain(value.items().iter().rev().map(AsRef::as_ref))
                .take(if *budget == 0 { 0 } else { usize::MAX })
            {
                *budget = budget.saturating_sub(1);
                if depth < crate::MAX_DEPTH {
                    merge_into(dict, source.pairs(), depth + 1, budget);
                }
            }
        }
    }
    for (key, value) in pairs {
        if key.is_merge_key() {
            continue;
        }
        let key = value_of(key, depth + 1, budget);
        if !matches!(key, Value::List(_) | Value::Dict(_)) {
            let value = value_of(value, depth + 1, budget);
            dict.insert(key, value);
        }
    }
}

/// *text*, composed, with the place of every node. Never fails: a text that
/// doesn't parse gives what was read of it (the module's own docs).
pub fn compose_with_positions(text: &str) -> Document {
    compose(text, false)
}

/// [`compose_with_positions`] for a JSON text: the same tree, but what a
/// string or a number says is read by JSON's rules, not by YAML's.
pub fn compose_json_with_positions(text: &str) -> Document {
    compose(text, true)
}

fn compose(text: &str, is_json: bool) -> Document {
    let (text, lines) = Lines::read(text);
    let parsed = if is_json {
        Cow::Owned(json_as_yaml(&text))
    } else {
        Cow::Borrowed(text.as_str())
    };
    let mut reader = Reader {
        text: &parsed,
        json: is_json.then_some(text.as_str()),
        composer: Composer::new(&parsed),
        parser: Parser::new_from_str(&parsed),
        last_event_end: Marker::new(0, 1, 0),
        event_before: Marker::new(0, 1, 0),
        cursor: 0,
        anchors: HashMap::new(),
        error: None,
    };
    let root = match reject_non_printable(&parsed) {
        Ok(()) => reader.document(),
        Err(err) => {
            reader.error = Some(err);
            None
        }
    };
    let (error, cursor) = (reader.error, reader.cursor);
    let read_to = if error.is_none() { text.len() } else { cursor };
    Document {
        root,
        error,
        lines,
        read_to,
        text,
    }
}

/// *json* with a stand-in, as long in bytes and in characters, for each thing
/// a JSON string may hold and a YAML text may not: half of a surrogate pair
/// (`"\ud83d\ude00"` is one character) and a character that doesn't print.
/// [`Reader::json`] has what the string says.
fn json_as_yaml(json: &str) -> String {
    let mut yaml = String::with_capacity(json.len());
    let mut chars = json.char_indices();
    while let Some((at, ch)) = chars.next() {
        if ch == '\\' {
            yaml.push(ch);
            let digits = json[at + 1..].strip_prefix('u').and_then(|u| u.get(..4));
            let code = digits.and_then(|digits| u32::from_str_radix(digits, 16).ok());
            if code.is_some_and(|code| (0xd800..=0xdfff).contains(&code)) {
                yaml.push_str("ufffd");
                chars.nth(4);
            } else if let Some((_, escaped)) = chars.next() {
                yaml.push(escaped);
            }
        } else if ch == '\t' {
            // YAML has none after a colon.
            yaml.push(' ');
        } else if ch < ' ' || is_printable(ch) {
            yaml.push(ch);
        } else {
            yaml.push(match ch.len_utf8() {
                1 => '?',
                2 => '\u{a0}',
                _ => '\u{fffd}',
            });
        }
    }
    yaml
}

/// Where a node stands in the collection around it, which says what sign
/// comes before it.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Root,
    Item { flow: bool },
    Key { flow: bool },
    Value,
}

struct Reader<'t> {
    text: &'t str,
    /// The text itself, if it is JSON and `text` is its [`json_as_yaml`].
    json: Option<&'t str>,
    composer: Composer<'t>,
    parser: Parser<'t, StrInput<'t>>,
    last_event_end: Marker,
    /// `last_event_end` before the event now being read.
    event_before: Marker,
    /// The end of the last node read.
    cursor: usize,
    anchors: HashMap<usize, Rc<Node>>,
    error: Option<YamlError>,
}

impl<'t> Reader<'t> {
    /// The next event, or `None` once the parser has refused the text (the
    /// reason is in `self.error`).
    fn next(&mut self) -> Option<(Event<'t>, ParserSpan)> {
        if self.error.is_some() {
            return None;
        }
        self.event_before = self.last_event_end;
        match pull(&mut self.parser, &mut self.last_event_end) {
            Ok(pair) => Some(pair),
            Err(err) => {
                self.error = Some(self.composer.fixup_scalar_error(err));
                None
            }
        }
    }

    fn document(&mut self) -> Option<Rc<Node>> {
        self.next()?;
        let (event, span) = self.next()?;
        let Event::DocumentStart(explicit) = event else {
            return None;
        };
        if explicit {
            self.cursor = self.composer.byte_offset(span.end);
        }
        let (event, span) = self.next()?;
        let root = self.node(event, span, Slot::Root, 1);
        if self.error.is_none() {
            self.next();
            if let Some((Event::DocumentStart(_), span)) = self.next() {
                self.error = Some(YamlError::MultipleDocuments {
                    mark: span.start.into(),
                });
            }
        }
        Some(root)
    }

    fn node(&mut self, event: Event<'t>, span: ParserSpan, slot: Slot, depth: usize) -> Rc<Node> {
        let (anchor, has_tag) = match &event {
            Event::Scalar(_, _, anchor, tag)
            | Event::SequenceStart(anchor, tag)
            | Event::MappingStart(anchor, tag) => (*anchor, tag.is_some()),
            _ => (0, false),
        };
        let (before, start) = node_start(self.text, self.cursor, slot, anchor != 0 || has_tag);
        let node = match event {
            Event::Scalar(text, style, _, tag) => {
                let mut tag = scalar_tag(&text, style, tag.as_deref());
                let mut text = self.composer.fix_block_scalar_eof(
                    text.into_owned(),
                    style,
                    span,
                    self.event_before,
                );
                let style = match style {
                    ScalarStyle::Plain => Style::Plain,
                    ScalarStyle::SingleQuoted => Style::SingleQuoted,
                    ScalarStyle::DoubleQuoted => Style::DoubleQuoted,
                    ScalarStyle::Literal => Style::Literal,
                    ScalarStyle::Folded => Style::Folded,
                };
                let end = self.composer.byte_offset(span.end);
                let range = scalar_range(self.text, before, start, end, &text, style);
                self.cursor = range.end;
                let json = self.json.map(|json| &json[range.clone()]);
                match &json.map(electricity_json::loads) {
                    Some(Ok(Value::Str(read))) => text.clone_from(read),
                    Some(Ok(Value::Int(_))) => tag = scalar::TAG_INT.to_string(),
                    Some(Ok(Value::Float(_))) => tag = scalar::TAG_FLOAT.to_string(),
                    _ => {}
                }
                Node {
                    range,
                    kind: Kind::Scalar { text, style, tag },
                }
            }
            Event::Alias(id) => {
                let end = word_end(self.text, start + 1);
                self.cursor = end;
                Node {
                    range: start..end,
                    kind: Kind::Alias {
                        name: self.text[start + 1..end].to_string(),
                        target: self.anchors.get(&id).cloned(),
                    },
                }
            }
            Event::SequenceStart(_, tag) => {
                let tag = container_tag(tag.as_deref(), scalar::TAG_SEQ);
                let flow = !span.is_empty();
                let mut items = Vec::new();
                self.open(start, flow, span, depth);
                while let Some((event, span)) = self.next() {
                    if matches!(event, Event::SequenceEnd) {
                        self.close(flow);
                        break;
                    }
                    items.push(self.node(event, span, Slot::Item { flow }, depth + 1));
                }
                Node {
                    range: start..self.cursor.max(start),
                    kind: Kind::Sequence { items, tag },
                }
            }
            Event::MappingStart(_, tag) => {
                let tag = container_tag(tag.as_deref(), scalar::TAG_MAP);
                // The one pair in `[? a : b]` starts with a sign, but not with this one.
                let flow = !span.is_empty() && self.text[start..].starts_with('{');
                let mut pairs = Vec::new();
                self.open(start, flow, span, depth);
                while let Some((event, span)) = self.next() {
                    if matches!(event, Event::MappingEnd) {
                        self.close(flow);
                        break;
                    }
                    let key = self.node(event, span, Slot::Key { flow }, depth + 1);
                    let value = match self.next() {
                        Some((event, span)) => self.node(event, span, Slot::Value, depth + 1),
                        // The text broke after this key: it is there, its
                        // value isn't.
                        None => Rc::new(Node {
                            range: self.cursor..self.cursor,
                            kind: Kind::Scalar {
                                text: String::new(),
                                style: Style::Plain,
                                tag: scalar::TAG_NULL.to_string(),
                            },
                        }),
                    };
                    pairs.push((key, value));
                }
                Node {
                    range: start..self.cursor.max(start),
                    kind: Kind::Mapping { pairs, tag },
                }
            }
            _ => unreachable!("only a node's own event starts a node"),
        };
        let node = Rc::new(node);
        if anchor != 0 {
            self.anchors.insert(anchor, Rc::clone(&node));
        }
        node
    }

    fn open(&mut self, start: usize, flow: bool, span: ParserSpan, depth: usize) {
        self.cursor = if flow { start + 1 } else { start };
        if depth > crate::MAX_DEPTH {
            self.error = Some(YamlError::NestingTooDeep {
                mark: span.start.into(),
            });
        }
    }

    fn close(&mut self, flow: bool) {
        if flow {
            let mut at = skip_blank(self.text, self.cursor);
            if self.text[at..].starts_with(',') {
                at = skip_blank(self.text, at + 1);
            }
            // The `]` or `}`.
            self.cursor = (at + 1).min(self.text.len());
        }
    }
}

/// Past white space, line breaks and comments.
fn skip_blank(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = from;
    while let Some(byte) = bytes.get(at) {
        match byte {
            b' ' | b'\t' | b'\n' => at += 1,
            b'#' if at == 0 || matches!(bytes[at - 1], b' ' | b'\t' | b'\n') => {
                at = text[at..].find('\n').map_or(text.len(), |end| at + end);
            }
            _ => break,
        }
    }
    at
}

/// The end of an alias, an anchor or a tag that starts before *from*.
fn word_end(text: &str, from: usize) -> usize {
    text[from..]
        .find([' ', '\t', '\n', ',', '[', ']', '{', '}'])
        .map_or(text.len(), |end| from + end)
}

/// `(before, start)`: the end of the signs, anchor and tag before a node,
/// where one that was left out is, and the node's own first character.
fn node_start(text: &str, cursor: usize, slot: Slot, has_properties: bool) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut before = cursor;
    let mut start = skip_blank(text, cursor);
    let sign = |wanted: u8, before: &mut usize, start: &mut usize| {
        if bytes.get(*start) == Some(&wanted) {
            *before = *start + 1;
            *start = skip_blank(text, *before);
        }
    };
    match slot {
        Slot::Root => {}
        Slot::Item { flow: false } => sign(b'-', &mut before, &mut start),
        Slot::Item { flow: true } => sign(b',', &mut before, &mut start),
        Slot::Key { flow } => {
            if flow {
                sign(b',', &mut before, &mut start);
            }
            // `? key`; a plain key may start with a `?` of its own.
            if matches!(bytes.get(start + 1), Some(b' ' | b'\t' | b'\n') | None) {
                sign(b'?', &mut before, &mut start);
            }
        }
        Slot::Value => sign(b':', &mut before, &mut start),
    }
    if has_properties {
        while let Some(b'&' | b'!') = bytes.get(start) {
            before = if text[start..].starts_with("!<") {
                text[start..]
                    .find('>')
                    .map_or(text.len(), |end| start + end + 1)
            } else {
                word_end(text, start + 1)
            };
            start = skip_blank(text, before);
        }
    }
    (before, start)
}

/// Past the closing quote of the scalar that starts at *start*: the parser's
/// own end counts the white space after it.
fn quote_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let quote = bytes[start];
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        if byte == quote {
            if quote == b'"' || bytes.get(at + 1) != Some(&quote) {
                return at + 1;
            }
            at += 1;
        } else if byte == b'\\' && quote == b'"' {
            at += 1;
        }
        at += 1;
    }
    text.len()
}

fn scalar_range(
    text: &str,
    before: usize,
    start: usize,
    parser_end: usize,
    decoded: &str,
    style: Style,
) -> Range<usize> {
    let trimmed = |start: usize, end: usize| {
        let end = end.max(start);
        start..start + text[start..end].trim_end_matches([' ', '\t', '\n']).len()
    };
    match style {
        Style::Plain if decoded.is_empty() => before..before,
        Style::Plain => trimmed(start, parser_end),
        Style::SingleQuoted | Style::DoubleQuoted => start..quote_end(text, start),
        Style::Literal | Style::Folded => {
            let header_end = text[start..]
                .find('\n')
                .map_or(text.len(), |end| start + end);
            if decoded.trim_matches('\n').is_empty() {
                trimmed(start, header_end)
            } else {
                trimmed(start, parser_end.max(header_end))
            }
        }
    }
}

/// Where the lines start, in the text that is read and in the text as given.
#[derive(Debug, Clone)]
struct Lines {
    read: Vec<usize>,
    given: Vec<usize>,
}

impl Lines {
    /// *given* as both engines read it (`load.rs`'s own universal newlines,
    /// no byte-order mark), and the lines of both.
    fn read(given: &str) -> (String, Lines) {
        let body = given.strip_prefix('\u{feff}').unwrap_or(given);
        let mark = given.len() - body.len();
        let mut lines = Lines {
            read: vec![0],
            given: vec![mark],
        };
        let mut text = String::with_capacity(body.len());
        let bytes = body.as_bytes();
        let (mut copied, mut at) = (0, 0);
        while let Some(next) = body[at..].find(['\n', '\r']) {
            let end = at + next;
            at = end + 1;
            if bytes[end] == b'\r' && bytes.get(at) == Some(&b'\n') {
                at += 1;
            }
            text.push_str(&body[copied..end]);
            text.push('\n');
            copied = at;
            lines.read.push(text.len());
            lines.given.push(mark + at);
        }
        text.push_str(&body[copied..]);
        (text, lines)
    }

    fn position(&self, text: &str, offset: usize) -> Position {
        let line = self.read.partition_point(|start| *start <= offset) - 1;
        let start = self.read[line];
        Position {
            line,
            column: text[start..offset].chars().count(),
            offset: self.given[line] + (offset - start),
        }
    }

    /// The byte a mark points at, or the end of its line or of the text.
    fn offset(&self, text: &str, mark: Mark) -> usize {
        let Some(&start) = self.read.get(mark.line) else {
            return text.len();
        };
        let line = &text[start..];
        let line = &line[..line.find('\n').unwrap_or(line.len())];
        line.char_indices()
            .nth(mark.column)
            .map_or(start + line.len(), |(at, _)| start + at)
    }
}
