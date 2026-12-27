//! `difflib.unified_diff`, ported -- what `diff_patch`'s `diff` mode returns.
//! Line indexes and *context* are signed, as in Python: a negative context
//! goes through the same arithmetic and slices there.

use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
enum Tag {
    Equal,
    Replace,
    Delete,
    Insert,
}

/// One opcode: a tag, then `i1, i2` in the old lines and `j1, j2` in the new.
#[derive(Clone, Copy)]
struct Opcode(Tag, i64, i64, i64, i64);

/// `"".join(difflib.unified_diff(a, b, fromfile=..., tofile=..., n=context))`.
pub(crate) fn unified_diff(
    a: &[String],
    b: &[String],
    fromfile: &str,
    tofile: &str,
    context: i64,
) -> String {
    let mut out = String::new();
    for group in grouped_opcodes(opcodes(a, b), context) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        if out.is_empty() {
            out = format!("--- {fromfile}\n+++ {tofile}\n");
        }
        let old = format_range(first.1, last.2);
        let new = format_range(first.3, last.4);
        out.push_str(&format!("@@ -{old} +{new} @@\n"));
        for Opcode(tag, i1, i2, j1, j2) in group {
            let mut push = |prefix: char, lines: &[String]| {
                for line in lines {
                    out.push(prefix);
                    out.push_str(line);
                }
            };
            if tag == Tag::Equal {
                push(' ', slice(a, i1, i2));
            }
            if matches!(tag, Tag::Replace | Tag::Delete) {
                push('-', slice(a, i1, i2));
            }
            if matches!(tag, Tag::Replace | Tag::Insert) {
                push('+', slice(b, j1, j2));
            }
        }
    }
    out
}

/// `lines[start:stop]`, a negative index counting from the end.
fn slice(lines: &[String], start: i64, stop: i64) -> &[String] {
    let len = lines.len() as i64;
    let index = |i: i64| if i < 0 { i + len } else { i }.clamp(0, len) as usize;
    lines.get(index(start)..index(stop)).unwrap_or_default()
}

/// `difflib._format_range_unified`.
fn format_range(start: i64, stop: i64) -> String {
    match stop - start {
        1 => format!("{}", start + 1),
        0 => format!("{start},0"),
        length => format!("{},{length}", start + 1),
    }
}

/// `SequenceMatcher.get_grouped_opcodes`.
fn grouped_opcodes(mut codes: Vec<Opcode>, n: i64) -> Vec<Vec<Opcode>> {
    if codes.is_empty() {
        codes.push(Opcode(Tag::Equal, 0, 1, 0, 1));
    }
    if let Some(Opcode(Tag::Equal, i1, i2, j1, j2)) = codes.first_mut() {
        *i1 = (*i1).max(i2.saturating_sub(n));
        *j1 = (*j1).max(j2.saturating_sub(n));
    }
    if let Some(Opcode(Tag::Equal, i1, i2, j1, j2)) = codes.last_mut() {
        *i2 = (*i2).min(i1.saturating_add(n));
        *j2 = (*j2).min(j1.saturating_add(n));
    }
    let mut groups = Vec::new();
    let mut group = Vec::new();
    for Opcode(tag, mut i1, i2, mut j1, j2) in codes {
        if tag == Tag::Equal && i2 - i1 > n.saturating_add(n) {
            let old_end = i2.min(i1.saturating_add(n));
            let new_end = j2.min(j1.saturating_add(n));
            group.push(Opcode(tag, i1, old_end, j1, new_end));
            groups.push(std::mem::take(&mut group));
            i1 = i1.max(i2.saturating_sub(n));
            j1 = j1.max(j2.saturating_sub(n));
        }
        group.push(Opcode(tag, i1, i2, j1, j2));
    }
    if !matches!(group[..], [] | [Opcode(Tag::Equal, ..)]) {
        groups.push(group);
    }
    groups
}

/// `SequenceMatcher.get_opcodes`.
fn opcodes(a: &[String], b: &[String]) -> Vec<Opcode> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    let end = (a.len(), b.len(), 0);
    for (block_i, block_j, size) in matching_blocks(a, b).into_iter().chain([end]) {
        let tag = match (i < block_i, j < block_j) {
            (true, true) => Some(Tag::Replace),
            (true, false) => Some(Tag::Delete),
            (false, true) => Some(Tag::Insert),
            (false, false) => None,
        };
        let op = |tag, i1: usize, i2: usize, j1: usize, j2: usize| {
            Opcode(tag, i1 as i64, i2 as i64, j1 as i64, j2 as i64)
        };
        out.extend(tag.map(|tag| op(tag, i, block_i, j, block_j)));
        (i, j) = (block_i + size, block_j + size);
        if size > 0 {
            out.push(op(Tag::Equal, block_i, i, block_j, j));
        }
    }
    out
}

/// `SequenceMatcher.get_matching_blocks`, without its closing sentinel.
fn matching_blocks(a: &[String], b: &[String]) -> Vec<(usize, usize, usize)> {
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (j, line) in b.iter().enumerate() {
        places.entry(line).or_default().push(j);
    }
    // `autojunk`: a line this common in a long text starts no match.
    if b.len() >= 200 {
        places.retain(|_, at| at.len() <= b.len() / 100 + 1);
    }
    let mut blocks = Vec::new();
    let mut queue = vec![(0..a.len(), 0..b.len())];
    while let Some((old, new)) = queue.pop() {
        let (i, j, size) = longest_match(a, b, &places, &old, &new);
        if size > 0 {
            blocks.push((i, j, size));
            if old.start < i && new.start < j {
                queue.push((old.start..i, new.start..j));
            }
            if i + size < old.end && j + size < new.end {
                queue.push((i + size..old.end, j + size..new.end));
            }
        }
    }
    blocks.sort_unstable();
    let mut merged: Vec<(usize, usize, usize)> = Vec::new();
    for (i, j, size) in blocks {
        match merged.last_mut() {
            Some(last) if last.0 + last.2 == i && last.1 + last.2 == j => last.2 += size,
            _ => merged.push((i, j, size)),
        }
    }
    merged
}

/// `SequenceMatcher.find_longest_match`.
fn longest_match(
    a: &[String],
    b: &[String],
    places: &HashMap<&str, Vec<usize>>,
    old: &Range<usize>,
    new: &Range<usize>,
) -> (usize, usize, usize) {
    let (mut best_i, mut best_j, mut size) = (old.start, new.start, 0);
    // The length of the match that ends at each line of *b*, one *a* line back.
    let mut lengths: HashMap<usize, usize> = HashMap::new();
    for i in old.clone() {
        let mut next = HashMap::new();
        for &j in places.get(a[i].as_str()).into_iter().flatten() {
            if !new.contains(&j) {
                continue;
            }
            let before = j.checked_sub(1).and_then(|j| lengths.get(&j));
            let k = before.copied().unwrap_or(0) + 1;
            next.insert(j, k);
            if k > size {
                (best_i, best_j, size) = (i + 1 - k, j + 1 - k, k);
            }
        }
        lengths = next;
    }
    while best_i > old.start && best_j > new.start && a[best_i - 1] == b[best_j - 1] {
        (best_i, best_j, size) = (best_i - 1, best_j - 1, size + 1);
    }
    while best_i + size < old.end && best_j + size < new.end && a[best_i + size] == b[best_j + size]
    {
        size += 1;
    }
    (best_i, best_j, size)
}
