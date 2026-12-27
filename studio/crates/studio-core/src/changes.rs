//! What is different between two moments of a list, so that the page gets only that.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use specta::Type;

/// Something in a list that keeps its key while it changes.
pub trait Keyed {
    fn key(&self) -> &str;
}

/// First what is `gone` is taken out. Then each of `put`, in order, takes the place of the one with
/// its key, or, if there is none, comes after the one that `after` names, or first without it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Changes<T> {
    pub gone: Vec<String>,
    pub put: Vec<Put<T>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Put<T> {
    pub after: Option<String>,
    pub item: T,
}

impl<T: Keyed + Clone + PartialEq> Changes<T> {
    pub fn between(old: &[T], new: &[T]) -> Self {
        let places: HashMap<&str, usize> =
            keys(old).enumerate().map(|(at, key)| (key, at)).collect();
        let staying: HashSet<&str> = keys(new).filter(|key| places.contains_key(key)).collect();
        // Which of the old ones keep their order: all of them, nearly always.
        let mut in_order = HashSet::new();
        let mut last = None;
        for key in keys(new).filter(|key| staying.contains(key)) {
            let place = Some(places[key]);
            if place > last {
                in_order.insert(key);
                last = place;
            }
        }
        let gone = keys(old).filter(|key| !in_order.contains(key));
        let mut put = Vec::new();
        let mut after = None;
        for item in new {
            let old = in_order
                .contains(item.key())
                .then(|| &old[places[item.key()]]);
            if old != Some(item) {
                put.push(Put {
                    after: after.map(str::to_string),
                    item: item.clone(),
                });
            }
            after = Some(item.key());
        }
        Changes {
            gone: gone.map(str::to_string).collect(),
            put,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.gone.is_empty() && self.put.is_empty()
    }

    /// Does to *list* what the page does with this.
    pub fn apply(&self, list: &mut Vec<T>) {
        list.retain(|item| !self.gone.iter().any(|key| key == item.key()));
        for Put { after, item } in &self.put {
            let find = |key: &str| list.iter().position(|item| item.key() == key);
            if let Some(at) = find(item.key()) {
                list[at] = item.clone();
                continue;
            }
            let after = after.as_deref().and_then(find);
            list.insert(after.map_or(0, |at| at + 1), item.clone());
        }
    }
}

fn keys<T: Keyed>(list: &[T]) -> impl Iterator<Item = &str> {
    list.iter().map(Keyed::key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    struct Item(&'static str, u32);

    impl Keyed for Item {
        fn key(&self) -> &str {
            self.0
        }
    }

    fn change(old: &[Item], new: &[Item]) -> Changes<Item> {
        let changes = Changes::between(old, new);
        let mut list = old.to_vec();
        changes.apply(&mut list);
        assert_eq!(list, new);
        changes
    }

    #[test]
    fn only_what_is_different_is_in_the_change() {
        let old = [Item("a", 1), Item("b", 1), Item("d", 1)];
        assert!(change(&old, &old).is_empty());
        let new = [Item("a", 1), Item("b", 2), Item("c", 1), Item("d", 1)];
        let changes = change(&old, &new);
        assert!(changes.gone.is_empty());
        let put: Vec<_> = changes.put.iter().map(|put| put.item.0).collect();
        assert_eq!(put, ["b", "c"]);
        assert_eq!(changes.put[1].after.as_deref(), Some("b"));
    }

    #[test]
    fn what_goes_and_what_moves_are_right_too() {
        let old = [Item("a", 1), Item("b", 1), Item("c", 1)];
        change(&old, &[]);
        change(&[], &old);
        change(&old, &[Item("c", 1), Item("a", 1), Item("b", 1)]);
        change(&old, &[Item("d", 1), Item("c", 2), Item("a", 1)]);
    }
}
