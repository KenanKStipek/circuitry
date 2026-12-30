//! What a terminal sends while somebody types, as the keys of a drawn form
//! (`ask/keys.py`).
//!
//! [`Keys`] takes the bytes as they come, in pieces of any size, and does no input
//! itself. `tests/ask/keys.json` holds both engines to the same keys.

use crate::drawn::Key;

/// More characters than this at once weren't typed one by one.
const TYPED_AT_ONCE: usize = 16;
const PASTE_ENDS: &str = "\x1b[201~";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    Key(Key),
    // For whoever has the terminal, not for the form.
    /// Ctrl-Z
    Pause,
    /// The colour of the background, which was asked for.
    Background(String),
}

#[derive(Debug, Default)]
pub struct Keys {
    /// The beginning of a character.
    bytes: Vec<u8>,
    /// The beginning of a sequence.
    left: String,
    /// What was pasted so far, if its end hasn't come yet.
    pasted: Option<String>,
}

impl Keys {
    pub fn take(&mut self, read: &[u8]) -> Vec<Sent> {
        let mut text = std::mem::take(&mut self.left);
        text += &self.decoded(read);
        let mut keys = Vec::new();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            rest = match self.pasted.take() {
                Some(pasted) => self.paste_on(pasted, rest, &mut keys),
                None => self.next(rest, &mut keys),
            };
        }
        keys
    }

    /// An escape that nothing has followed for a moment is a key of its own.
    pub fn nothing_follows(&mut self) -> Vec<Sent> {
        if self.pasted.is_some() {
            return Vec::new();
        }
        match std::mem::take(&mut self.left).as_str() {
            "\x1b" | "\x1b\x1b" => vec![Sent::Key(Key::Esc)],
            _ => Vec::new(),
        }
    }

    fn decoded(&mut self, read: &[u8]) -> String {
        let mut bytes = std::mem::take(&mut self.bytes);
        bytes.extend(read);
        let mut text = String::new();
        let mut rest = bytes.as_slice();
        loop {
            let err = match std::str::from_utf8(rest) {
                Ok(valid) => return text + valid,
                Err(err) => err,
            };
            let (valid, wrong) = rest.split_at(err.valid_up_to());
            text += &String::from_utf8_lossy(valid);
            match err.error_len() {
                Some(count) => {
                    text.push(char::REPLACEMENT_CHARACTER);
                    rest = &wrong[count..];
                }
                None => {
                    self.bytes = wrong.to_vec();
                    return text;
                }
            }
        }
    }

    fn paste_on<'t>(&mut self, mut pasted: String, text: &'t str, keys: &mut Vec<Sent>) -> &'t str {
        let before = pasted.len();
        pasted += text;
        // Its end can come in pieces, too.
        let mut from = before.saturating_sub(PASTE_ENDS.len());
        while !pasted.is_char_boundary(from) {
            from -= 1;
        }
        let Some(end) = pasted[from..].find(PASTE_ENDS).map(|at| from + at) else {
            self.pasted = Some(pasted);
            return "";
        };
        pasted.truncate(end);
        keys.push(Sent::Key(Key::Paste(pasted)));
        &text[end + PASTE_ENDS.len() - before..]
    }

    /// The first keys of *text*, and what is left of it.
    fn next<'t>(&mut self, text: &'t str, keys: &mut Vec<Sent>) -> &'t str {
        let Some(after) = text.strip_prefix('\x1b') else {
            return typed(text, keys);
        };
        if let Some((sequence, rest)) = sequence_in(after) {
            if (sequence.params, sequence.last) == ("200", '~') {
                self.pasted = Some(String::new());
            } else {
                keys.extend(key_of(&sequence));
            }
            return rest;
        }
        if let Some((told, rest)) = told_in(after) {
            let color = told.strip_prefix("11;");
            keys.extend(color.map(|color| Sent::Background(color.to_string())));
            return rest;
        }
        if has_only_begun(after) {
            self.left = text.to_string();
            return "";
        }
        let mut chars = after.chars();
        match chars.next() {
            Some('\x1b') => {
                keys.push(Sent::Key(Key::Esc));
                after
            }
            // Alt with a key that can mean nothing here.
            next => {
                keys.extend(next.and_then(with_alt));
                chars.as_str()
            }
        }
    }
}

struct Sequence<'t> {
    params: &'t str,
    last: char,
    is_alt: bool,
}

fn is_param(c: char) -> bool {
    ('0'..='?').contains(&c)
}

fn is_between(c: char) -> bool {
    (' '..='/').contains(&c)
}

/// Of what comes after an escape, if it is all there.
fn sequence_in(after: &str) -> Option<(Sequence<'_>, &str)> {
    let start = after.strip_prefix('\x1b');
    let is_alt = start.is_some();
    let start = start.unwrap_or(after);
    let (params, rest, first) = match start.strip_prefix('[') {
        Some(inside) => {
            let rest = inside.trim_start_matches(is_param);
            let params = &inside[..inside.len() - rest.len()];
            (params, rest.trim_start_matches(is_between), '@')
        }
        None => ("", start.strip_prefix('O')?, ' '),
    };
    let last = rest.chars().next().filter(|c| (first..='~').contains(c))?;
    let sequence = Sequence {
        params,
        last,
        is_alt,
    };
    Some((sequence, &rest[1..]))
}

/// What the terminal tells of itself, and what comes after that.
fn told_in(after: &str) -> Option<(&str, &str)> {
    let inside = after.strip_prefix(']')?;
    let end = inside.find(['\x07', '\x1b'])?;
    let (told, rest) = inside.split_at(end);
    let rest = rest.strip_prefix('\x07');
    let rest = rest.or_else(|| inside[end..].strip_prefix("\x1b\\"));
    rest.map(|rest| (told, rest))
}

fn has_only_begun(after: &str) -> bool {
    if let Some(inside) = after.strip_prefix(']') {
        let inside = inside.strip_suffix('\x1b').unwrap_or(inside);
        return !inside.contains(['\x07', '\x1b']);
    }
    let start = after.strip_prefix('\x1b').unwrap_or(after);
    let is_begun = |inside: &str| {
        let rest = inside.trim_start_matches(is_param);
        rest.trim_start_matches(is_between).is_empty()
    };
    start.is_empty() || start == "O" || start.strip_prefix('[').is_some_and(is_begun)
}

fn typed<'t>(text: &'t str, keys: &mut Vec<Sent>) -> &'t str {
    let is_control = |c: char| c < ' ' || c == '\x7f';
    let end = text.find(is_control).unwrap_or(text.len());
    if end == 0 {
        let mut chars = text.chars();
        keys.extend(chars.next().and_then(of_control));
        return chars.as_str();
    }
    let (typed, rest) = text.split_at(end);
    if typed.chars().count() > TYPED_AT_ONCE {
        keys.push(Sent::Key(Key::Paste(typed.to_string())));
    } else {
        keys.extend(typed.chars().map(|c| Sent::Key(Key::Text(c.to_string()))));
    }
    rest
}

fn of_control(c: char) -> Option<Sent> {
    let key = match c {
        '\r' => Key::Enter,
        '\n' => Key::NewLine,
        '\t' => Key::Tab,
        '\x7f' | '\x08' => Key::Backspace,
        '\x01' => Key::Home,
        '\x02' => Key::Left,
        '\x04' => Key::Delete,
        '\x05' => Key::End,
        '\x06' => Key::Right,
        '\x07' => Key::Editor,
        '\x0e' => Key::Down,
        '\x10' => Key::Up,
        '\x15' => Key::DeleteLine,
        '\x17' => Key::DeleteWord,
        '\x1a' => return Some(Sent::Pause),
        _ => return None,
    };
    Some(Sent::Key(key))
}

fn with_alt(c: char) -> Option<Sent> {
    let key = match c {
        '\r' | '\n' => Key::NewLine,
        '\x7f' | '\x08' => Key::DeleteWord,
        'b' => Key::WordLeft,
        'f' => Key::WordRight,
        _ => return None,
    };
    Some(Sent::Key(key))
}

fn key_of(sequence: &Sequence<'_>) -> Option<Sent> {
    let mut params = sequence.params.split(';');
    let first = params.next().unwrap_or_default();
    let more: Vec<&str> = params.collect();
    // Some tell more of a key behind a colon.
    let modifier = match more.first() {
        Some(modifier) => modifier.split(':').next().unwrap_or_default(),
        None if sequence.is_alt => "3",
        None => "",
    };
    let key = match (modifier, sequence.last) {
        (_, 'u') => return of_code(first.split(':').next().unwrap_or_default(), modifier),
        (_, '~') if first == "27" && more.len() == 2 => return of_code(more[1], modifier),
        (_, '~') => match first {
            "1" | "7" => Key::Home,
            "4" | "8" => Key::End,
            "3" => Key::Delete,
            "5" => Key::PageUp,
            "6" => Key::PageDown,
            _ => return None,
        },
        // Arrows with a modifier: 3 is alt, 5 is ctrl.
        ("3", 'A') => Key::AltUp,
        ("3", 'B') => Key::AltDown,
        ("3" | "5", 'C') => Key::WordRight,
        ("3" | "5", 'D') => Key::WordLeft,
        (_, 'A') => Key::Up,
        (_, 'B') => Key::Down,
        (_, 'C') => Key::Right,
        (_, 'D') => Key::Left,
        (_, 'H') => Key::Home,
        (_, 'F') => Key::End,
        (_, 'Z') => Key::BackTab,
        _ => return None,
    };
    Some(Sent::Key(key))
}

/// Of the terminals that send the character of a key, and what is held with it.
fn of_code(code: &str, modifier: &str) -> Option<Sent> {
    let c = code.parse().ok().filter(|code| *code != 0);
    let c = c.and_then(char::from_u32)?;
    let is_alone = matches!(modifier, "" | "1");
    let key = match c {
        '\x1b' => Key::Esc,
        '\r' if is_alone => Key::Enter,
        '\r' => Key::NewLine,
        '\t' if is_alone => Key::Tab,
        '\t' => Key::BackTab,
        'a'..='z' if modifier == "5" => return of_control(char::from(c as u8 - b'a' + 1)),
        _ if modifier == "3" => return with_alt(c),
        _ if c < ' ' || c == '\x7f' => return of_control(c),
        _ if is_alone || modifier == "2" => Key::Text(c.to_string()),
        _ => return None,
    };
    Some(Sent::Key(key))
}
