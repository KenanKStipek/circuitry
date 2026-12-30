//! Texts in the cells of a terminal: how wide they are, and where they are cut
//! (`ask/cells.py`).
//!
//! What a person sees as one character is one *cluster*, whatever it is made of: a
//! letter with its accents, an emoji with its skin tone, a flag. A width or a room can
//! be less than nothing here: then nothing fits.

use crate::cell_table::{NONE, TWO};
use crate::texts::one_line_as_it_is;
use std::ops::Range;

const JOINER: char = '\u{200d}';
const AS_EMOJI: char = '\u{fe0f}';

fn is_in(table: &[(u32, u32)], ch: char) -> bool {
    let code = u32::from(ch);
    let after = table.partition_point(|(first, _)| *first <= code);
    after > 0 && code <= table[after - 1].1
}

fn is_flag_half(ch: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&ch)
}

/// Whether *ch* belongs to the *cluster* before it.
fn goes_on(cluster: &str, ch: char) -> bool {
    let is_break = |ch: char| matches!(ch, '\n' | '\t');
    let mut chars = cluster.chars();
    let (first, last) = (chars.next(), cluster.chars().next_back());
    if first.is_some_and(is_break) || is_break(ch) {
        return false;
    }
    if chars.next().is_none() && first.is_some_and(is_flag_half) && is_flag_half(ch) {
        return true;
    }
    let is_tone = ('\u{1f3fb}'..='\u{1f3ff}').contains(&ch);
    last == Some(JOINER) || is_tone || is_in(NONE, ch)
}

pub fn clusters(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = 0;
    for (at, ch) in text.char_indices() {
        if at > start && !goes_on(&text[start..at], ch) {
            found.push(&text[start..at]);
            start = at;
        }
    }
    if start < text.len() {
        found.push(&text[start..]);
    }
    found
}

fn cells_of(cluster: &str) -> i64 {
    if cluster.is_ascii() {
        return 1;
    }
    let mut chars = cluster.chars();
    let first = chars.next().unwrap_or(' ');
    if is_in(TWO, first) || cluster.contains(AS_EMOJI) || is_flag_half(first) {
        return 2;
    }
    i64::from(chars.next().is_some() || !is_in(NONE, first))
}

pub fn width(text: &str) -> i64 {
    match text.is_ascii() {
        true => text.len() as i64,
        false => clusters(text).into_iter().map(cells_of).sum(),
    }
}

/// The beginning of *text* in at most *most* cells, with … if that isn't all.
pub fn cut(text: &str, most: i64) -> String {
    if width(text) <= most {
        return text.to_string();
    }
    if most <= 0 {
        return String::new();
    }
    let kept = fitting(clusters(text).into_iter(), most - 1);
    format!("{}…", &text[..kept])
}

/// The end of *text*, as [`cut`].
pub fn cut_before(text: &str, most: i64) -> String {
    if width(text) <= most {
        return text.to_string();
    }
    if most <= 0 {
        return String::new();
    }
    format!("…{}", last_in(text, most - 1))
}

/// As much of the end of *text* as there is room for.
pub(crate) fn last_in(text: &str, most: i64) -> &str {
    &text[text.len() - fitting(clusters(text).into_iter().rev(), most)..]
}

/// As much of the beginning of *text* as there is room for.
pub(crate) fn first_in(text: &str, most: i64) -> &str {
    &text[..fitting(clusters(text).into_iter(), most)]
}

/// How many bytes the *parts* have that fit into *most* cells.
fn fitting<'a>(parts: impl Iterator<Item = &'a str>, most: i64) -> usize {
    let (mut kept, mut used) = (0, 0);
    for cluster in parts {
        used += cells_of(cluster);
        if used > most {
            break;
        }
        kept += cluster.len();
    }
    kept
}

/// Where each line of *text* begins and ends, in characters, if none is wider than
/// *most*. A space at the end of one may stand out.
pub(crate) fn rows(text: &str, most: i64) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut start = 0;
    for paragraph in text.split('\n') {
        let (mut at, mut used) = (start, 0);
        // Behind the last space of this line, and what is used up to there.
        let mut space: Option<(usize, i64)> = None;
        for cluster in clusters(paragraph) {
            let cells = cells_of(cluster);
            if cluster == " " {
                (at, used) = (at + 1, used + 1);
                space = Some((at, used));
                continue;
            }
            if used + cells > most && at > start {
                let (end, before) = space.take().unwrap_or((at, used));
                found.push(start..end);
                (start, used) = (end, used - before);
            }
            (at, used) = (at + cluster.chars().count(), used + cells);
        }
        found.push(start..at);
        start = at + 1;
    }
    found
}

pub fn wrapped(text: &str, most: i64) -> Vec<String> {
    let text = text.replace('\t', "    ");
    let mut rest = text.chars();
    let mut at = 0;
    let line = |row: Range<usize>| {
        // Between two paragraphs is their line break.
        for _ in at..row.start {
            rest.next();
        }
        at = row.end;
        let line: String = rest.by_ref().take(row.len()).collect();
        one_line_as_it_is(&line).trim_end_matches(' ').to_string()
    };
    rows(&text, most).into_iter().map(line).collect()
}
