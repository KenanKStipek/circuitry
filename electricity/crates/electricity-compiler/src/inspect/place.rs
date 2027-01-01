//! Walking a document's nodes by key, through aliases and merge keys, with
//! the path and the place of each.

use super::{Fix, fix};
use crate::finding::Finding;
use electricity_value::Value;
use electricity_yaml::{Document, Node, Span};
use std::ops::Range;
use std::rc::Rc;

/// A node, the path that leads to it and where it is.
#[derive(Clone)]
pub(super) struct At<'d> {
    document: &'d Document,
    /// Never an alias itself.
    node: Option<&'d Node>,
    /// The node's own characters, or those of the alias or merge key it was
    /// reached through: the place where it is used.
    pub range: Range<usize>,
    pub through_alias: bool,
    /// `effects[1].then[0]`.
    pub path: String,
}

/// A key of a mapping and its value.
pub(super) struct Pair<'d> {
    pub key: At<'d>,
    pub value: At<'d>,
}

impl Pair<'_> {
    pub fn name(&self) -> &str {
        self.key.text().unwrap_or_default()
    }
}

/// The most mappings that `<<` brings into one: a few lines of aliases can
/// ask for billions.
const MAX_MERGED: usize = 1000;
/// How deep merged mappings are followed into their own `<<`.
const MAX_MERGE_DEPTH: usize = 64;

impl<'d> At<'d> {
    pub fn root(document: &'d Document) -> Self {
        let root = document.root.as_deref();
        At {
            document,
            node: root.map(Node::resolved),
            range: root.map_or(0..0, |node| node.range.clone()),
            through_alias: false,
            path: String::new(),
        }
    }

    pub fn span(&self) -> Span {
        self.document.span(&self.range)
    }

    /// The text of a scalar.
    pub fn text(&self) -> Option<&'d str> {
        self.node?.text()
    }

    pub fn value(&self) -> Value {
        self.node
            .map_or(Value::None, |node| self.document.value_of(node))
    }

    pub fn is_mapping(&self) -> bool {
        matches!(
            self.node.map(|n| &n.kind),
            Some(electricity_yaml::Kind::Mapping { .. })
        )
    }

    pub fn is_sequence(&self) -> bool {
        matches!(
            self.node.map(|n| &n.kind),
            Some(electricity_yaml::Kind::Sequence { .. })
        )
    }

    /// Where the bytes *range* of this scalar's text are written.
    pub fn span_within(&self) -> impl Fn(Range<usize>) -> Span + use<'d> {
        let map = match self.node {
            Some(node) if !self.through_alias => self.document.text_map(node),
            _ => None,
        };
        let (document, own) = (self.document, self.range.clone());
        move |range| match &map {
            Some(map) => document.span(&map.source(range)),
            None => document.span(&own),
        }
    }

    /// *new* in place of the bytes *range* of this scalar's text, if they are
    /// written in the file as they are read, at this place alone.
    pub fn edit(&self, range: Range<usize>, new: String) -> Option<Fix> {
        let written = self.written_at(range)?;
        Some(Fix {
            span: self.document.span(&written),
            text: new,
        })
    }

    /// Where in the document those bytes are, under the same condition.
    pub fn written_at(&self, range: Range<usize>) -> Option<Range<usize>> {
        if self.through_alias || range.is_empty() {
            return None;
        }
        let read = self.text()?.get(range.clone())?;
        let written = self.document.text_map(self.node?)?.source(range);
        (self.document.text().get(written.clone())? == read).then_some(written)
    }

    /// The whole text that this node is in.
    pub fn source(&self) -> &'d str {
        self.document.text()
    }

    pub fn span_of(&self, range: Range<usize>) -> Span {
        self.document.span(&range)
    }

    /// Where the first key that is written in this mapping itself begins.
    pub fn first_own_key(&self) -> Option<usize> {
        let (key, _) = self.node?.pairs().first()?;
        Some(key.range.start)
    }

    fn child(&self, node: &'d Node, path: String) -> At<'d> {
        let range = if self.through_alias {
            self.range.clone()
        } else {
            node.range.clone()
        };
        At {
            document: self.document,
            node: Some(node.resolved()),
            range,
            through_alias: self.through_alias || node.is_alias(),
            path,
        }
    }

    pub fn items(&self) -> Vec<At<'d>> {
        let items = self.node.map_or(&[][..], Node::items);
        let numbered = items.iter().enumerate();
        numbered
            .map(|(index, item)| self.child(item, format!("{}[{index}]", self.path)))
            .collect()
    }

    /// The pairs a reader of this mapping sees: its own in the order they are
    /// written, the last of a repeated key, then those a `<<` brings in.
    pub fn pairs(&self) -> Vec<Pair<'d>> {
        let mut pairs = Vec::new();
        self.collect_pairs(&mut pairs, 0, &mut { MAX_MERGED });
        pairs
    }

    fn collect_pairs(&self, found: &mut Vec<Pair<'d>>, depth: usize, budget: &mut usize) {
        let own: &'d [(Rc<Node>, Rc<Node>)] = self.node.map_or(&[], Node::pairs);
        let known = found.len();
        for (key, value) in own.iter().filter(|(key, _)| !key.is_merge_key()) {
            let Some(name) = key.text() else { continue };
            let pair = Pair {
                key: self.child(key, String::new()),
                value: self.child(value, format!("{}{}", self.path, segment(name, &self.path))),
            };
            match found.iter().position(|other| other.name() == name) {
                Some(index) if index < known => {}
                Some(index) => found[index] = pair,
                None => found.push(pair),
            }
        }
        if depth == MAX_MERGE_DEPTH {
            return;
        }
        for (key, value) in own.iter().filter(|(key, _)| key.is_merge_key()) {
            let sources = std::iter::once(value).chain(value.items());
            for source in sources {
                if *budget == 0 {
                    return;
                }
                *budget -= 1;
                let mut merged = self.child(source, self.path.clone());
                if !self.through_alias {
                    merged.range = key.range.start..value.range.end;
                    merged.through_alias = true;
                }
                merged.collect_pairs(found, depth + 1, budget);
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<Pair<'d>> {
        // The common case, without a look at every other pair.
        let own = self.node?.pairs();
        let plain = !own.iter().any(|(key, _)| key.is_merge_key());
        if plain {
            let (key, value) = own.iter().rev().find(|(key, _)| key.text() == Some(name))?;
            return Some(Pair {
                key: self.child(key, String::new()),
                value: self.child(value, format!("{}{}", self.path, segment(name, &self.path))),
            });
        }
        self.pairs().into_iter().find(|pair| pair.name() == name)
    }
}

/// How a key is added to a path, as the checks' own sentences spell it.
fn segment(name: &str, path: &str) -> String {
    let mut chars = name.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    match (plain, path) {
        (true, "") => name.to_string(),
        (true, _) => format!(".{name}"),
        _ => format!("['{}']", name.replace('\\', "\\\\").replace('\'', "\\'")),
    }
}

/// Where a check's own path leads, as far as the document goes, the place to
/// show (that of the finding's key there, or of the node itself) and the edit
/// that puts it right. The document as a whole has no place.
pub(super) fn problem_place(
    root: &At<'_>,
    found: &Finding,
    document: &Value,
) -> (String, Option<Span>, Option<Fix>) {
    let mut at = root.clone();
    let mut rest = found.path.strip_prefix("prime.").unwrap_or(&found.path);
    while let Some((next, after)) = step_into(&at, rest) {
        at = next;
        rest = after;
    }
    let correction = found.fix.as_ref();
    if let Some(pair) = found.key.as_deref().and_then(|key| at.get(key)) {
        let (key, value) = (&pair.key, &pair.value);
        let fix = correction.and_then(|fix| fix::of_pair(&at, key, value, fix, document));
        return (value.path.clone(), Some(key.span()), fix);
    }
    let span = (!at.path.is_empty()).then(|| at.span());
    // Not on what is around the place, if that isn't there.
    let correction = correction.filter(|_| rest.is_empty() && found.key.is_none());
    let fix = correction.and_then(|fix| fix::of_value(&at, fix, document));
    (at.path, span, fix)
}

/// The child of *at* that *rest* starts with, and what is left of *rest*.
fn step_into<'d, 'p>(at: &At<'d>, rest: &'p str) -> Option<(At<'d>, &'p str)> {
    let ends_here = |after: &str| after.is_empty() || after.starts_with(['.', '[']);
    if at.is_sequence() {
        let (index, after) = rest.strip_prefix('[')?.split_once(']')?;
        let item = at.items().into_iter().nth(index.parse().ok()?)?;
        return Some((item, after));
    }
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    if rest.is_empty() {
        return None;
    }
    let pairs = at.pairs();
    let matching = pairs.into_iter().filter_map(|pair| {
        let name = pair.name();
        let after = [
            name.to_string(),
            format!("['{}']", name.replace('\\', "\\\\").replace('\'', "\\'")),
            format!("[{name}]"),
        ]
        .iter()
        .find_map(|spelled| rest.strip_prefix(spelled.as_str()).filter(|r| ends_here(r)))?;
        Some((pair.value, after))
    });
    // A key may have a dot of its own: the longest wins.
    let longest = matching.min_by_key(|(_, after)| after.len());
    longest.or_else(|| {
        // The checks say `effects` for a document that writes `steps`.
        let after = rest.strip_prefix("effects").filter(|r| ends_here(r))?;
        Some((at.get("steps")?.value, after))
    })
}
