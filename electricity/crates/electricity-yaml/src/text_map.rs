//! Where each character of a scalar's text is written in the file: past the
//! indentation of a block scalar, the folds of a long line, the escapes of a
//! quoted one. `core/positions.py`'s `TextMap` is the same algorithm.

use crate::positions::Style;
use std::ops::Range;

/// A stretch of a scalar's text and the characters it was read from. Inside
/// a run of the same length on both sides, one offset is the other plus a
/// constant; a run of different lengths is one escape, fold or line break.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    text: Range<usize>,
    source: Range<usize>,
}

/// From a scalar's text back to the document ([`crate::Document::text_map`]).
/// Offsets are in bytes, of the scalar's text and of
/// [`crate::Document::text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextMap {
    runs: Vec<Run>,
    /// Where an empty text is.
    empty: usize,
}

impl TextMap {
    /// The bytes of the document that *range* of the scalar's text was read
    /// from.
    pub fn source(&self, range: Range<usize>) -> Range<usize> {
        let start = self.start_of(range.start);
        if range.end <= range.start {
            return start..start;
        }
        let run = match self.runs.partition_point(|run| run.text.start < range.end) {
            0 => return start..start,
            after => &self.runs[after - 1],
        };
        let end = if run.text.end <= range.end || run.text.len() != run.source.len() {
            run.source.end
        } else {
            run.source.start + (range.end - run.text.start)
        };
        start..end.max(start)
    }

    fn start_of(&self, offset: usize) -> usize {
        match self.runs.partition_point(|run| run.text.start <= offset) {
            0 => self.runs.first().map_or(self.empty, |run| run.source.start),
            after => {
                let run = &self.runs[after - 1];
                if run.text.end <= offset {
                    run.source.end
                } else if run.text.len() == run.source.len() {
                    run.source.start + (offset - run.text.start)
                } else {
                    run.source.start
                }
            }
        }
    }
}

struct Aligner {
    runs: Vec<Run>,
    text: usize,
    /// The length of the scalar's own text, never passed.
    limit: usize,
}

impl Aligner {
    fn push(&mut self, length: usize, source: Range<usize>) {
        let text = self.text..(self.text + length).min(self.limit);
        self.text = text.end;
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.runs.last_mut() {
            if last.source.end == source.start
                && last.text.len() == last.source.len()
                && text.len() == source.len()
            {
                last.text.end = text.end;
                last.source.end = source.end;
                return;
            }
        }
        self.runs.push(Run { text, source });
    }
}

pub(crate) fn align(source: &str, range: &Range<usize>, text: &str, style: Style) -> TextMap {
    let mut aligner = Aligner {
        runs: Vec::new(),
        text: 0,
        limit: text.len(),
    };
    let empty = match style {
        Style::Literal | Style::Folded => {
            align_block(source, range, text, style, &mut aligner);
            range.end
        }
        Style::SingleQuoted | Style::DoubleQuoted => {
            let inside = range.start + 1..range.end.saturating_sub(1).max(range.start + 1);
            align_flow(source, inside.clone(), text, style, &mut aligner);
            inside.start
        }
        Style::Plain => {
            align_flow(source, range.clone(), text, style, &mut aligner);
            range.start
        }
    };
    TextMap {
        runs: aligner.runs,
        empty,
    }
}

fn align_flow(source: &str, range: Range<usize>, text: &str, style: Style, out: &mut Aligner) {
    let bytes = source.as_bytes();
    let mut at = range.start;
    // Past white space and line breaks, and how many breaks there were.
    let blank = |mut at: usize| {
        let mut breaks = 0;
        while at < range.end && matches!(bytes[at], b' ' | b'\t' | b'\n') {
            breaks += usize::from(bytes[at] == b'\n');
            at += 1;
        }
        (at, breaks)
    };
    while at < range.end {
        match bytes[at] {
            b'\'' if style == Style::SingleQuoted => {
                out.push(1, at..at + 2);
                at += 2;
            }
            b'\\' if style == Style::DoubleQuoted => {
                if bytes.get(at + 1) == Some(&b'\n') {
                    let (end, breaks) = blank(at + 1);
                    out.push(breaks - 1, at..end);
                    at = end;
                    continue;
                }
                let length = match bytes.get(at + 1) {
                    Some(b'x') => 4,
                    // JSON's `\ud83d\ude00`: two escapes, one character.
                    Some(b'u') if text[out.text..].starts_with(|c| c > '\u{ffff}') => 12,
                    Some(b'u') => 6,
                    Some(b'U') => 10,
                    _ => 2,
                };
                let decoded = text[out.text..].chars().next().map_or(0, char::len_utf8);
                out.push(decoded, at..(at + length).min(range.end));
                at += length;
            }
            b' ' | b'\t' | b'\n' => {
                let (end, breaks) = blank(at);
                match breaks {
                    0 => out.push(end - at, at..end),
                    1 => out.push(1, at..end),
                    _ => out.push(breaks - 1, at..end),
                }
                at = end;
            }
            _ => {
                let end = source[at..range.end]
                    .find(['\'', '\\', ' ', '\t', '\n'])
                    .map_or(range.end, |next| at + next.max(1));
                out.push(end - at, at..end);
                at = end;
            }
        }
    }
}

fn align_block(source: &str, range: &Range<usize>, text: &str, style: Style, out: &mut Aligner) {
    let Some(header) = source[range.clone()].find('\n') else {
        return;
    };
    // Each line's own start and end, the trailing blank ones included.
    let mut lines: Vec<Range<usize>> = Vec::new();
    let mut at = range.start + header + 1;
    while at <= source.len() {
        let end = source[at..].find('\n').map_or(source.len(), |end| at + end);
        if at >= range.end && !source[at..end].trim_matches(' ').is_empty() {
            break;
        }
        lines.push(at..end);
        at = end + 1;
    }
    let leading = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let filled = |line: &&str| !line.trim_matches([' ', '\t']).is_empty();
    let written = lines.iter().map(|line| &source[line.clone()]).find(filled);
    let indent = match (written, text.split('\n').find(filled)) {
        (Some(written), Some(read)) => leading(written).saturating_sub(leading(read)),
        _ => return,
    };
    for line in &mut lines {
        line.start += leading(&source[line.clone()]).min(indent);
    }
    let further_in = |line: &Range<usize>| source[line.clone()].starts_with([' ', '\t']);
    for (index, line) in lines.iter().enumerate() {
        if out.text >= text.len() {
            break;
        }
        out.push(line.len(), line.clone());
        let line_break = line.end..(line.end + 1).min(source.len());
        let next = lines[index + 1..].iter().find(|line| !line.is_empty());
        let folds = style == Style::Folded
            && !line.is_empty()
            && !further_in(line)
            && next.is_some_and(|next| !further_in(next));
        // A fold before blank lines is dropped, and each of those is a line
        // break; before a line of text it is a space.
        if !folds || lines.get(index + 1).is_some_and(|next| !next.is_empty()) {
            out.push(1, line_break);
        }
    }
}
