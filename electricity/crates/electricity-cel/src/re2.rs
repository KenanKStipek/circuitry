//! `matches()`: a pattern in the syntax of RE2, which CEL has and `cof` runs, for
//! the `regex` crate (DESIGN.md §7.3, issue #1264).
//!
//! The two read most patterns alike, and some of them not: RE2's `\w`, `\d`, `\s`
//! and `\b` are ASCII only, `{` can be a text of its own, `\Q...\E` is one, and
//! `[a&&b]` has two `&`. So [`translate`] reads a pattern as RE2 does and writes
//! each part in a form that means the same in every place: a text by the number of
//! each character, and a flag around the part that it is for. What RE2 refuses is
//! an error in RE2's words, also if `regex` could do it, such as `(?x)` or `a{1001}`.
//!
//! Only whether a text has a match counts, so groups have no numbers or names, and
//! the flag for lazy repetitions means nothing.

use std::sync::LazyLock;

use cel::common::types::{CelBool, CelString};
use cel::{Env, ExecutionError};

pub(crate) const MATCHES: &str = "matches";

/// Registers `matches(text, pattern)` and `text.matches(pattern)`.
pub fn register(env: &mut Env) {
    cel::add_overload!(env, fn matches: (CelString, CelString) -> Result<CelBool>, id = "matches")
        .expect("id not already declared");
    cel::add_member_overload!(env, fn matches: (CelString, CelString) -> Result<CelBool>)
        .expect("id not already declared");
}

fn matches(text: &CelString<'_>, pattern: &CelString<'_>) -> Result<CelBool, ExecutionError> {
    // Of bytes, because `\B` and `\C` of RE2 look into a character.
    translate(pattern.inner())
        .and_then(|translated| {
            regex::bytes::Regex::new(&translated).map_err(|error| match error {
                regex::Error::CompiledTooBig(_) => "pattern too large - compile failed".to_string(),
                _ => "expression nested too deeply".to_string(),
            })
        })
        .map(|compiled| CelBool::from(compiled.is_match(text.inner().as_bytes())))
        .map_err(|reason| {
            let pattern = crate::py_repr(pattern.inner());
            ExecutionError::function_error(
                MATCHES,
                format!("matches() can't read the pattern {pattern}: {reason}"),
            )
        })
}

/// RE2's limit for `{n}`, also for one repetition in another: `(a{100}){11}`.
const MOST_REPEATED: u32 = 1000;

#[derive(Clone, Copy, Default)]
struct Flags {
    any_case: bool,
    lines: bool,
    dot_takes_newline: bool,
}

/// What a repetition repeats.
struct Item {
    /// Where it begins in the translation.
    start: usize,
    repeated: bool,
    /// How often its innermost part is repeated.
    times: u32,
}

/// A group that is still open, or the whole pattern.
#[derive(Default)]
struct Group {
    /// Where it begins in the translation.
    start: usize,
    flags_before: Flags,
    last: Option<Item>,
    /// The largest [`Item::times`] in it.
    times: u32,
}

fn translate(pattern: &str) -> Result<String, String> {
    let mut reader = Reader {
        rest: pattern,
        flags: Flags::default(),
    };
    let mut out = String::new();
    let mut open: Vec<Group> = Vec::new();
    let mut group = Group::default();
    let mut after_repetition = false;
    while let Some(c) = reader.next() {
        let before = std::mem::take(&mut after_repetition);
        let start = out.len();
        match c {
            '(' => {
                let flags_before = reader.flags;
                if !reader.group()? {
                    continue; // Only flags, for what comes after them.
                }
                out.push_str("(?:");
                open.push(std::mem::replace(
                    &mut group,
                    Group {
                        start,
                        flags_before,
                        ..Group::default()
                    },
                ));
                continue;
            }
            '|' => {
                out.push('|');
                group.last = None;
                continue;
            }
            ')' => {
                let closed = match open.pop() {
                    Some(outer) => std::mem::replace(&mut group, outer),
                    None => return Err("unexpected )".to_string()),
                };
                out.push(')');
                reader.flags = closed.flags_before;
                group.put(closed.start, closed.times);
                continue;
            }
            '*' | '+' | '?' => {
                group.repeat(&mut out, before, (0, None), &c.to_string())?;
                reader.skip("?");
                after_repetition = true;
                continue;
            }
            '{' => {
                if let Some(range) = reader.repetition() {
                    let symbol = match range {
                        (least, None) => format!("{{{least},}}"),
                        (least, Some(most)) if least == most => format!("{{{least}}}"),
                        (least, Some(most)) => format!("{{{least},{most}}}"),
                    };
                    group.repeat(&mut out, before, range, &symbol)?;
                    reader.skip("?");
                    after_repetition = true;
                    continue;
                }
                reader.literal(c, &mut out);
            }
            '^' if reader.flags.lines => out.push_str("(?m:^)"),
            '$' if reader.flags.lines => out.push_str("(?m:$)"),
            '^' | '$' => out.push(c),
            '.' if reader.flags.dot_takes_newline => out.push_str("(?s:.)"),
            '.' => out.push('.'),
            '[' => {
                let class = reader.class()?;
                reader.in_any_case(&class, &mut out);
            }
            '\\' => match reader.rest.chars().next() {
                Some('Q') => {
                    reader.next();
                    while !reader.skip("\\E") {
                        let Some(c) = reader.next() else { break };
                        let start = out.len();
                        reader.literal(c, &mut out);
                        group.put(start, 1);
                    }
                    continue;
                }
                Some(anchor @ ('A' | 'z' | 'b' | 'B' | 'C')) => {
                    reader.next();
                    out.push_str(match anchor {
                        'A' => "\\A",
                        'z' => "\\z",
                        'b' => "(?-u:\\b)",
                        'B' => "(?-u:\\B)",
                        _ => "(?s-u:.)",
                    });
                }
                _ => match reader.class_escape()? {
                    Some(class) => reader.in_any_case(&format!("[{class}]"), &mut out),
                    None => {
                        let code = reader.escape()?;
                        reader.literal_code(code, &mut out);
                    }
                },
            },
            _ => reader.literal(c, &mut out),
        }
        group.put(start, 1);
    }
    if open.is_empty() {
        Ok(out)
    } else {
        Err("missing )".to_string())
    }
}

impl Group {
    fn put(&mut self, start: usize, times: u32) {
        let times = times.max(1);
        self.times = self.times.max(times);
        self.last = Some(Item {
            start,
            repeated: false,
            times,
        });
    }

    /// Repeats the last item, which is at the end of *out*. *range* is the least
    /// and the most of a `{...}`.
    fn repeat(
        &mut self,
        out: &mut String,
        after_repetition: bool,
        range: (u32, Option<u32>),
        symbol: &str,
    ) -> Result<(), String> {
        if after_repetition {
            return Err("bad repetition operator".to_string());
        }
        let (least, most) = range;
        if least.max(most.unwrap_or(0)) > MOST_REPEATED || most.is_some_and(|most| most < least) {
            return Err("invalid repetition size".to_string());
        }
        let Some(last) = &mut self.last else {
            return Err("no argument for repetition operator".to_string());
        };
        last.times = last.times.saturating_mul(most.unwrap_or(least).max(1));
        if last.times > MOST_REPEATED {
            return Err("invalid repetition size".to_string());
        }
        self.times = self.times.max(last.times);
        if last.repeated {
            // Flags were between them: `a*(?i)*`.
            out.insert_str(last.start, "(?:");
            out.push(')');
        }
        last.repeated = true;
        out.push_str(symbol);
        Ok(())
    }
}

struct Reader<'a> {
    rest: &'a str,
    flags: Flags,
}

impl Reader<'_> {
    fn next(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn skip(&mut self, text: &str) -> bool {
        let rest = self.rest.strip_prefix(text);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn in_any_case(&self, part: &str, out: &mut String) {
        if self.flags.any_case {
            out.push_str("(?i:");
            out.push_str(part);
            out.push(')');
        } else {
            out.push_str(part);
        }
    }

    fn literal(&self, c: char, out: &mut String) {
        self.literal_code(c as u32, out);
    }

    fn literal_code(&self, code: u32, out: &mut String) {
        self.in_any_case(&format!("[{}]", range(code, code)), out);
    }

    /// What follows a `(`. False if that is only flags: `(?i)`.
    fn group(&mut self) -> Result<bool, String> {
        if !self.skip("?") {
            return Ok(true);
        }
        let bad = || "invalid perl operator".to_string();
        // RE2 names a lookbehind as what it is, if something comes after it.
        let looks_behind =
            self.rest.len() > 2 && (self.rest.starts_with("<=") || self.rest.starts_with("<!"));
        if looks_behind || self.rest == "<" || self.rest == "P<" {
            return Err(bad());
        }
        if self.skip("P<") || self.skip("<") {
            static NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
                regex::Regex::new(r"^[\p{L}\p{Mn}\p{Mc}\p{Nd}\p{Nl}\p{Pc}]+$").expect("a pattern")
            });
            return match self.rest.split_once('>') {
                Some((name, rest)) if NAME.is_match(name) => {
                    self.rest = rest;
                    Ok(true)
                }
                _ => Err("invalid named capture group".to_string()),
            };
        }
        let mut flags = self.flags;
        let mut on = true;
        let mut named = false;
        loop {
            match self.next().ok_or_else(bad)? {
                'i' => flags.any_case = on,
                'm' => flags.lines = on,
                's' => flags.dot_takes_newline = on,
                'U' => {}
                '-' if on => {
                    on = false;
                    named = false;
                    continue;
                }
                end @ (':' | ')') if on || named => {
                    self.flags = flags;
                    return Ok(end == ':');
                }
                _ => return Err(bad()),
            }
            named = true;
        }
    }

    /// The least and the most of `{2}`, `{2,}` or `{2,3}`, whose `{` was read.
    /// Everything else after a `{` is text.
    fn repetition(&mut self) -> Option<(u32, Option<u32>)> {
        let number = |text: &str| {
            let is_one = !text.is_empty()
                && text.len() <= 9
                && text.bytes().all(|b| b.is_ascii_digit())
                && (text == "0" || !text.starts_with('0'));
            is_one.then(|| text.parse::<u32>().ok()).flatten()
        };
        // Two numbers of nine digits are the longest.
        let end = self.rest.bytes().take(20).position(|b| b == b'}')?;
        let (inside, rest) = (&self.rest[..end], &self.rest[end + 1..]);
        let range = match inside.split_once(',') {
            None => (number(inside)?, Some(number(inside)?)),
            Some((least, "")) => (number(least)?, None),
            Some((least, most)) => (number(least)?, Some(number(most)?)),
        };
        self.rest = rest;
        Some(range)
    }

    /// A `[...]` whose `[` was read.
    fn class(&mut self) -> Result<String, String> {
        let mut out = String::from("[");
        if self.skip("^") {
            out.push('^');
        }
        let mut first = true;
        while first || !self.rest.starts_with(']') {
            first = false;
            if self.rest.is_empty() {
                return Err("missing ]".to_string());
            }
            if let Some(name) = self.posix_name() {
                const NAMES: &[&str] = &[
                    "alnum", "alpha", "ascii", "blank", "cntrl", "digit", "graph", "lower",
                    "print", "punct", "space", "upper", "word", "xdigit",
                ];
                if !NAMES.contains(&name.strip_prefix('^').unwrap_or(name)) {
                    return Err("invalid character class range".to_string());
                }
                out.push_str(&format!("[:{name}:]"));
                continue;
            }
            if let Some(escaped) = self.rest.strip_prefix('\\') {
                let whole = self.rest;
                self.rest = escaped;
                if let Some(class) = self.class_escape()? {
                    out.push_str(&class);
                    continue;
                }
                self.rest = whole;
            }
            let from = self.class_character()?;
            let mut to = from;
            if self.rest.starts_with('-') && !self.rest.starts_with("-]") && self.rest.len() > 1 {
                self.next();
                to = self.class_character()?;
                if to < from {
                    return Err("invalid character class range".to_string());
                }
            }
            out.push_str(&range(from, to));
        }
        self.next();
        out.push(']');
        Ok(out)
    }

    /// The name in a `[:name:]`.
    fn posix_name(&mut self) -> Option<&str> {
        let (name, rest) = self.rest.strip_prefix("[:")?.split_once(":]")?;
        self.rest = rest;
        Some(name)
    }

    fn class_character(&mut self) -> Result<u32, String> {
        match self.next() {
            Some('\\') => self.escape(),
            Some(c) => Ok(c as u32),
            None => Err("missing ]".to_string()),
        }
    }

    /// The characters of `\d` and the like, in a form for a `[...]`, if that is
    /// what follows a `\`.
    fn class_escape(&mut self) -> Result<Option<String>, String> {
        let class = match self.rest.chars().next() {
            Some('d') => "0-9",
            Some('D') => "[^0-9]",
            Some('s') => "\\t\\n\\f\\r\\x20",
            Some('S') => "[^\\t\\n\\f\\r\\x20]",
            Some('w') => "0-9A-Za-z_",
            Some('W') => "[^0-9A-Za-z_]",
            Some('p' | 'P') => return self.unicode_class().map(Some),
            _ => return Ok(None),
        };
        self.next();
        Ok(Some(class.to_string()))
    }

    /// `\pL`, `\p{Greek}`, `\p{^Greek}` or `\P...`, whose `\` was read.
    fn unicode_class(&mut self) -> Result<String, String> {
        let bad = || "invalid character class range".to_string();
        let mut negated = self.next() == Some('P');
        let all = self.rest;
        let mut name = match self.next() {
            Some('{') => {
                let (name, rest) = self.rest.split_once('}').ok_or_else(bad)?;
                self.rest = rest;
                name
            }
            Some(c) => &all[..c.len_utf8()],
            None => return Err(bad()),
        };
        if let Some(of) = name.strip_prefix('^') {
            negated = !negated;
            name = of;
        }
        let class = match name {
            "Any" => "\\x{0}-\\x{10FFFF}".to_string(),
            // Without those that have no meaning yet.
            "C" => "\\p{Cc}\\p{Cf}\\p{Co}".to_string(),
            // Half characters, which no text has.
            "Cs" => NOTHING.to_string(),
            "L" | "Ll" | "Lm" | "Lo" | "Lt" | "Lu" | "M" | "Mc" | "Me" | "Mn" | "N" | "Nd"
            | "Nl" | "No" | "P" | "Pc" | "Pd" | "Pe" | "Pf" | "Pi" | "Po" | "Ps" | "S" | "Sc"
            | "Sk" | "Sm" | "So" | "Z" | "Zl" | "Zp" | "Zs" | "Cc" | "Cf" | "Co" => {
                format!("\\p{{gc={name}}}")
            }
            _ if is_script(name) => format!("\\p{{sc={name}}}"),
            _ => return Err(bad()),
        };
        Ok(if negated {
            format!("[^{class}]")
        } else {
            class
        })
    }

    /// The number of the character that is written after a `\`.
    fn escape(&mut self) -> Result<u32, String> {
        let c = self.next().ok_or("trailing \\")?;
        let bad = || "invalid escape sequence".to_string();
        let octal = |c: &char| ('0'..='7').contains(c);
        Ok(match c {
            'a' => 7,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'v' => 11,
            '0'..='7' => {
                let more: String = self.rest.chars().take(2).take_while(octal).collect();
                if c != '0' && more.is_empty() {
                    return Err(bad());
                }
                self.rest = &self.rest[more.len()..];
                u32::from_str_radix(&format!("{c}{more}"), 8).map_err(|_| bad())?
            }
            'x' => {
                let digits = if self.skip("{") {
                    let (digits, rest) = self.rest.split_once('}').ok_or_else(bad)?;
                    self.rest = rest;
                    digits
                } else {
                    let digits = self.rest.get(..2).ok_or_else(bad)?;
                    self.rest = &self.rest[2..];
                    digits
                };
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(bad());
                }
                let digits = digits.trim_start_matches('0');
                let code = u32::from_str_radix(&format!("0{digits}"), 16).map_err(|_| bad())?;
                if code > char::MAX as u32 {
                    return Err(bad());
                }
                code
            }
            _ if c.is_ascii() && !c.is_ascii_alphanumeric() => c as u32,
            _ => return Err(bad()),
        })
    }
}

/// A class that no character is in, in a form for a `[...]`.
const NOTHING: &str = "[a&&b]";

/// *from* to *to* in a form for a `[...]`, without the numbers in between that are
/// only half a character, which no text has.
fn range(from: u32, to: u32) -> String {
    let from = if char::from_u32(from).is_none() {
        0xE000
    } else {
        from
    };
    let to = if char::from_u32(to).is_none() {
        0xD7FF
    } else {
        to
    };
    if from > to {
        return NOTHING.to_string();
    }
    format!("\\x{{{from:X}}}-\\x{{{to:X}}}")
}

/// Whether *name* is a script by its long name, as RE2 has them: `Old_Italic`, and
/// not `Ital`, `old_italic` or `Alphabetic`.
fn is_script(name: &str) -> bool {
    /// Those whose long name is as short as a short one.
    const SHORT: &[&str] = &[
        "Ahom", "Cham", "Han", "Kawi", "Lao", "Lisu", "Miao", "Modi", "Mro", "Newa", "Nko", "Thai",
        "Toto", "Vai", "Yi",
    ];
    let mut words = name.split('_');
    words.all(|word| {
        word.starts_with(|c: char| c.is_ascii_uppercase())
            && (word == "SignWriting" || word[1..].bytes().all(|b| b.is_ascii_lowercase()))
    }) && (name.len() > 4 || SHORT.contains(&name))
        && regex::Regex::new(&format!("\\p{{sc={name}}}")).is_ok()
}

#[cfg(test)]
mod tests {
    use super::translate;

    /// The words are what RE2 1.1.20251105 says of each.
    #[test]
    fn a_group_that_re2_refuses_has_its_words() {
        for (pattern, reason) in [
            ("(?<=a)b", "invalid perl operator"),
            ("(?<!a)b", "invalid perl operator"),
            ("(?<=)", "invalid perl operator"),
            ("(?<=", "invalid named capture group"),
            ("(?<!", "invalid named capture group"),
            ("(?<", "invalid perl operator"),
            ("(?P<", "invalid perl operator"),
            ("(?<a", "invalid named capture group"),
            ("(?P<a", "invalid named capture group"),
            ("(?<a)b", "invalid named capture group"),
            ("(?P<=a)b", "invalid named capture group"),
            ("(?=a)", "invalid perl operator"),
            ("(?!a)", "invalid perl operator"),
        ] {
            assert_eq!(translate(pattern), Err(reason.to_string()), "{pattern}");
        }
        assert!(translate("(?<a>b)").is_ok());
    }
}
