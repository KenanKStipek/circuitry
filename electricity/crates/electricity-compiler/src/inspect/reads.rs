//! What a document's templates and expressions read, and which step each
//! path means there (`docs/orchestration-reference.md`, "Referencing a
//! sibling within an iteration" and "Bare sibling references").

use super::outline::{Branch, Flat, Read, mode_of};
use super::place::At;
use crate::state_ns::NAMESPACES;
use electricity_bytecode::ConditionMode;
use electricity_cel::state_reads;
use electricity_template::{TokenKind, tags_with_places};
use electricity_value::pycompat::py_strip;
use electricity_yaml::Span;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// A string of the document that reads the state.
pub(super) struct Source<'d> {
    at: At<'d>,
    kind: Kind,
    /// Whether it is the condition of a `while`, which sees the loop's body.
    sees_body: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Template,
    Cel,
    /// The path itself, `{from: prime.fetch.value}`.
    Path,
}

/// The strings that read, by the field they are in.
pub(super) struct Written {
    /// How many more nodes are looked at: a few lines of aliases can ask for
    /// billions.
    budget: usize,
}

impl Default for Written {
    fn default() -> Self {
        Written {
            budget: electricity_yaml::MAX_NODES,
        }
    }
}

impl Written {
    pub fn of_step<'d>(&mut self, flat: &Flat<'d>) -> Vec<Source<'d>> {
        let mut found = Vec::new();
        for pair in flat.at.pairs() {
            let at = pair.value.clone();
            match pair.name() {
                "template" | "prompt" | "inline" | "params_json" | "label" | "message"
                | "prime_template" | "messages" | "data" | "assets" | "split" | "timeout_ms" => {
                    self.nested(at, &mut found, 0)
                }
                // Rendered for a `use` alone, and nothing deeper than a value.
                "inputs" if flat.step.kind == "use" => {
                    for input in at.pairs() {
                        if let Some(from) = input.value.get("from") {
                            push(&mut found, from.value, Kind::Path);
                        } else {
                            push(&mut found, input.value, Kind::Template);
                        }
                    }
                }
                "params" => {
                    let is_cel = flat
                        .tool
                        .as_ref()
                        .is_some_and(|tool| py_strip(&tool.name).to_lowercase() == "cel");
                    for param in at.pairs() {
                        if is_cel && param.name() == "expr" {
                            push(&mut found, param.value, Kind::Cel);
                        } else {
                            self.nested(param.value, &mut found, 0);
                        }
                    }
                }
                "expect" if at.is_mapping() => self.condition(&at, &mut found),
                "expect" => push(&mut found, at, Kind::Cel),
                name @ ("if" | "while") => {
                    let before = found.len();
                    self.condition(&at, &mut found);
                    for source in &mut found[before..] {
                        source.sees_body = name == "while";
                    }
                }
                "each" => {
                    if let Some(pair) = at.get("in") {
                        push(&mut found, pair.value, Kind::Path);
                    }
                }
                _ => {}
            }
        }
        found
    }

    /// The declared prompts, and what the document gives to its caller.
    pub fn of_document<'d>(&mut self, root: &At<'d>) -> Vec<Source<'d>> {
        let mut found = Vec::new();
        if let Some(prompts) = root.get("prompts") {
            self.nested(prompts.value, &mut found, 0);
        }
        let outputs = root.get("interface").and_then(|at| at.value.get("outputs"));
        for output in outputs.iter().flat_map(|outputs| outputs.value.pairs()) {
            let path = output.value.get("path").map(|pair| pair.value);
            push(&mut found, path.unwrap_or(output.value), Kind::Path);
        }
        found
    }

    fn condition<'d>(&mut self, at: &At<'d>, found: &mut Vec<Source<'d>>) {
        let fields: &[&str] = match mode_of(at) {
            ConditionMode::Cel => &["expr"],
            ConditionMode::Model => &["template"],
            ConditionMode::Decision => &["question", "state", "criteria"],
        };
        for field in fields {
            match at.get(field) {
                Some(pair) if *field == "expr" => push(found, pair.value, Kind::Cel),
                Some(pair) => self.nested(pair.value, found, 0),
                None => {}
            }
        }
    }

    /// Every string in *at*, a template each, and every `{from: <path>}`.
    fn nested<'d>(&mut self, at: At<'d>, found: &mut Vec<Source<'d>>, depth: usize) {
        if self.budget == 0 || depth > electricity_yaml::MAX_DEPTH {
            return;
        }
        self.budget -= 1;
        for pair in at.pairs() {
            if pair.name() == "from" && pair.value.text().is_some() {
                push(found, pair.value, Kind::Path);
            } else {
                self.nested(pair.value, found, depth + 1);
            }
        }
        for item in at.items() {
            self.nested(item, found, depth + 1);
        }
        push(found, at, Kind::Template);
    }
}

fn push<'d>(found: &mut Vec<Source<'d>>, at: At<'d>, kind: Kind) {
    let can_read = |text: &str| kind != Kind::Template || text.contains("{{");
    if at.text().is_some_and(can_read) {
        found.push(Source {
            at,
            kind,
            sees_body: false,
        });
    }
}

/// The steps a name can mean in one place: those of a list, by name. The
/// steps in an `if` or a loop without a name count as the list's own.
type Names = Rc<HashMap<String, usize>>;

/// The step around a list, and the list for one whose lists don't see each
/// other (`then` and `else`).
type List = (Option<usize>, Option<Branch>);

/// Which steps can be read from where.
pub(super) struct Scopes<'a, 'd> {
    steps: &'a [Flat<'d>],
    children: HashMap<Option<usize>, Vec<usize>>,
    names: RefCell<HashMap<List, Names>>,
}

impl<'a, 'd> Scopes<'a, 'd> {
    pub fn new(steps: &'a [Flat<'d>]) -> Self {
        let mut children: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for (index, flat) in steps.iter().enumerate() {
            children.entry(flat.parent).or_default().push(index);
        }
        Scopes {
            steps,
            children,
            names: RefCell::default(),
        }
    }

    /// What *sources* read, seen from the step *from*, or from the document.
    pub fn resolve(&self, from: Option<usize>, sources: Vec<Source<'d>>) -> Vec<Read> {
        let mut found = Vec::new();
        for source in sources {
            let Some(text) = source.at.text() else {
                continue;
            };
            let place = source.at.span_within();
            let mut add = |path: &str, step: Option<usize>, span: Span| {
                found.push(Read {
                    path: path.to_string(),
                    step: step.map(|step| self.steps[step].step.document_path.clone()),
                    document_path: source.at.path.clone(),
                    span,
                });
            };
            let inside = from.filter(|_| source.sees_body);
            match source.kind {
                Kind::Template => {
                    let mut sections = 0usize;
                    for (tag, range) in tags_with_places(text) {
                        let in_section = sections > 0;
                        let (key, is_partial) = match &tag {
                            TokenKind::Section(key) | TokenKind::InvertedSection(key) => {
                                sections += 1;
                                (key, false)
                            }
                            TokenKind::Variable(key) | TokenKind::NoEscape(key) => (key, false),
                            TokenKind::Partial(key) => (key, true),
                            TokenKind::End(_) => {
                                sections = sections.saturating_sub(1);
                                continue;
                            }
                            TokenKind::Literal(_) | TokenKind::SetDelimiter(_) => continue,
                        };
                        if is_partial {
                            // A prompt of the document's own, or a step.
                            let path = format!("prime.{key}");
                            if let Some(Some(step)) = self.meaning(&path, from, inside) {
                                add(&path, Some(step), place(range));
                            }
                        } else if let Some(step) = self.meaning(key, from, inside) {
                            add(key, step, place(range));
                        } else if !in_section {
                            // Inside a section it may be a key of its item.
                            let bare = self.lookup(key, from, inside, false);
                            if bare.is_some() {
                                add(key, bare, place(range));
                            }
                        }
                    }
                }
                Kind::Cel => {
                    for (path, range) in state_reads(text).unwrap_or_default() {
                        let path = path.strip_prefix("state.").unwrap_or(&path);
                        if let Some(step) = self.meaning(path, from, inside) {
                            add(path, step, place(range));
                        }
                    }
                }
                Kind::Path => {
                    let path = py_strip(text);
                    let start = text.find(path).unwrap_or(0);
                    if let Some(step) = self.meaning(path, from, inside) {
                        add(path, step, place(start..start + path.len()));
                    }
                }
            }
        }
        found
    }

    /// The step that a path from one of the state's own roots, or from a
    /// loop's value, means: `None` if it starts at neither.
    fn meaning(
        &self,
        path: &str,
        from: Option<usize>,
        inside: Option<usize>,
    ) -> Option<Option<usize>> {
        let (root, rest) = path.split_once('.').unwrap_or((path, ""));
        // A loop's value wins over everything.
        let around = std::iter::successors(from, |step| self.steps[*step].parent).skip(1);
        for step in inside.into_iter().chain(around) {
            let flat = &self.steps[step];
            if flat.is_loop() && (root == "iter" || flat.binding.as_deref() == Some(root)) {
                return Some(Some(step));
            }
        }
        if root == "prime" {
            return Some(self.lookup(rest, from, inside, true));
        }
        NAMESPACES.contains(&root).then_some(None)
    }

    /// The step *path* names, from the innermost list of steps outwards.
    /// `prime.<name>` (*rooted*) sees the lists of the loops and branches
    /// around it and the document's own, a bare name every list.
    fn lookup(
        &self,
        path: &str,
        from: Option<usize>,
        inside: Option<usize>,
        rooted: bool,
    ) -> Option<usize> {
        let mut segments = path.split('.').peekable();
        let first = segments.next()?;
        let mut lists: Vec<List> = inside.map(|step| (Some(step), None)).into_iter().collect();
        let mut current = from;
        while let Some(step) = current {
            let flat = &self.steps[step];
            let around = flat.parent.map(|parent| &self.steps[parent].step.kind);
            let kind = around.map(String::as_str);
            let overlays = matches!(kind, None | Some("if" | "loop"));
            if overlays || !rooted {
                let branch = (kind == Some("if")).then_some(flat.step.branch);
                lists.push((flat.parent, branch));
            }
            current = flat.parent;
        }
        lists.push((None, None));
        let mut step = lists
            .into_iter()
            .find_map(|list| self.names(list).get(first).copied())?;
        // As far down as the path goes: `prime.triage.fix.value`.
        while let Some(mut segment) = segments.next() {
            if self.steps[step].is_loop() {
                let is_pass = matches!(segment, "last" | "prev") || segment.starts_with("iter_");
                match segments.next() {
                    Some(name) if is_pass => segment = name,
                    _ => break,
                }
            }
            match self.names((Some(step), None)).get(segment) {
                Some(child) => step = *child,
                None => break,
            }
        }
        Some(step)
    }

    fn names(&self, list: List) -> Names {
        if let Some(names) = self.names.borrow().get(&list) {
            return Rc::clone(names);
        }
        let mut names = HashMap::new();
        let mut pending: Vec<usize> = self.children_of(list.0).rev().collect();
        pending.retain(|step| {
            list.1
                .is_none_or(|branch| self.steps[*step].step.branch == branch)
        });
        while let Some(step) = pending.pop() {
            let flat = &self.steps[step];
            match flat.name() {
                // Two steps with one name are an error; the first is meant.
                Some(name) => {
                    names.entry(name.to_string()).or_insert(step);
                }
                None if matches!(flat.step.kind.as_str(), "if" | "loop") => {
                    pending.extend(self.children_of(Some(step)).rev());
                }
                None => {}
            }
        }
        let names = Rc::new(names);
        self.names.borrow_mut().insert(list, Rc::clone(&names));
        names
    }

    fn children_of(&self, step: Option<usize>) -> impl DoubleEndedIterator<Item = usize> + '_ {
        let children = self.children.get(&step).map_or(&[][..], Vec::as_slice);
        children.iter().copied()
    }
}
