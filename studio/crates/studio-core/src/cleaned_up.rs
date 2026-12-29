//! The `finally:`s of the documents that a document uses, around a step in one of them. The
//! document itself doesn't have them, so they are taken from what the engine loads on its way to
//! the step.

use std::cell::RefCell;
use std::rc::Rc;

use electricity_bytecode::{LeafKind, NodeKind, Op, Region};
use electricity_vm::Level;
use electricity_vm::rewind::{Child, ChildLoader};
use serde_json::Value as Json;

use crate::run_document::pass_index;

/// A step of a `finally:`.
#[derive(Debug, PartialEq)]
pub struct Cleanup {
    /// Its place in the state.
    pub path: String,
    /// The group in the used document at whose end it runs, or none for one that the document has
    /// itself.
    pub group: Option<String>,
    pub runs: Runs,
}

/// What it runs, as far as that is known where it never ran.
#[derive(Debug, PartialEq)]
pub enum Runs {
    Tool(String),
    /// Another document, or what a model writes.
    Unknown,
    /// Nothing to tell of, or nobody has looked.
    Nothing,
}

/// The documents that were loaded, the outer one first.
pub type Used = Rc<RefCell<Vec<Op>>>;

/// *load* that also puts what it gives into *used*.
pub fn noting(load: Rc<ChildLoader>, used: Used) -> Rc<ChildLoader> {
    Rc::new(move |op, name, node| {
        let child = load(op, name, node)?;
        used.borrow_mut().push(child.root.clone());
        Ok(Child {
            load: noting(child.load, used.clone()),
            ..child
        })
    })
}

/// The steps of each `finally:` that runs after the place of *cursor* in the *used* documents, in
/// the order in which they run.
pub fn in_used_documents(root: &Op, used: &[Op], cursor: &[Level], state: &Json) -> Vec<Cleanup> {
    let mut used = used.iter();
    let mut path = root.name.as_deref().unwrap_or("prime").to_string();
    let mut is_used = false;
    let mut groups: Vec<Vec<Cleanup>> = Vec::new();
    let mut step = root;
    // What the next level is in.
    let mut around = region_of(root);
    for level in cursor {
        around = match level {
            Level::Effect { at, .. } => {
                let mut list = around;
                if let Some(Region::TryFinally { body, finally }) = around {
                    list = Some(body);
                    if is_used {
                        let mut found = Vec::new();
                        steps_of(finally, &path, &path, state, &mut found);
                        groups.push(found);
                    }
                }
                let Some(next) = list.and_then(|list| ops_of(list).get(*at)) else {
                    break;
                };
                step = next;
                if let Some(name) = &step.name {
                    path = format!("{path}.{name}");
                }
                region_of(step)
            }
            Level::Branch { then } => match around {
                Some(Region::If { then_, .. }) if *then => Some(then_),
                Some(Region::If { else_, .. }) => else_.as_deref(),
                _ => None,
            },
            Level::Pass { pass, .. } => {
                if step.name.is_some() {
                    path = format!("{path}.iter_{pass}");
                }
                match around {
                    Some(Region::Loop { body, .. }) => Some(body),
                    _ => None,
                }
            }
            Level::Iteration {
                iteration,
                planning,
            } => match leaf_of(step) {
                Some(LeafKind::Reflector(reflector)) if *planning => {
                    path = format!("{path}.inner");
                    Some(&reflector.inner)
                }
                Some(LeafKind::Reflector(reflector)) => {
                    path = format!("{path}.{}.iter_{iteration}", reflector.generated_key);
                    None
                }
                _ => None,
            },
            Level::Child { .. } => {
                is_used = true;
                used.next().and_then(region_of)
            }
        };
    }
    groups.into_iter().rev().flatten().collect()
}

fn steps_of(region: &Region, path: &str, group: &str, state: &Json, found: &mut Vec<Cleanup>) {
    if let Region::TryFinally { body, finally } = region {
        steps_of(body, path, group, state, found);
        return steps_of(finally, path, group, state, found);
    }
    for op in ops_of(region).iter().filter(|op| op.enabled) {
        let mut at = path.to_string();
        if let Some(name) = &op.name {
            at = format!("{path}.{name}");
            found.push(Cleanup {
                path: at.clone(),
                group: Some(group.to_string()),
                runs: match leaf_of(op) {
                    Some(LeafKind::Tool(tool)) => Runs::Tool(tool.provider.clone()),
                    Some(LeafKind::Use(_) | LeafKind::Reflector(_)) => Runs::Unknown,
                    _ => Runs::Nothing,
                },
            });
        }
        match region_of(op) {
            Some(Region::If { then_, else_, .. }) => {
                for branch in [Some(then_), else_.as_ref()].into_iter().flatten() {
                    steps_of(branch, &at, group, state, found);
                }
            }
            Some(Region::Loop { body, .. }) => {
                let passes = at.split('.').try_fold(state, |at, part| at.get(part));
                let passes = passes.filter(|_| op.name.is_some());
                let passes = passes.and_then(Json::as_object).into_iter().flatten();
                if let Some(last) = passes.filter_map(|(name, _)| pass_index(name)).max() {
                    at = format!("{at}.iter_{last}");
                }
                steps_of(body, &at, group, state, found);
            }
            Some(group_of) => steps_of(group_of, &at, group, state, found),
            None => {}
        }
    }
}

fn region_of(op: &Op) -> Option<&Region> {
    match &op.kind {
        NodeKind::Control(region) => Some(region),
        NodeKind::Leaf(_) => None,
    }
}

fn leaf_of(op: &Op) -> Option<&LeafKind> {
    match &op.kind {
        NodeKind::Leaf(leaf) => Some(leaf),
        NodeKind::Control(_) => None,
    }
}

fn ops_of(region: &Region) -> &[Op] {
    match region {
        Region::Block { ops, .. } => ops,
        Region::Parallel { branches, .. } => branches,
        _ => &[],
    }
}
