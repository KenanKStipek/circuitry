//! Python's `int(text)` and `float(text)`: how an input of a run, or an
//! answer to an `ask` step, becomes a number.

use crate::IntValue;
use crate::pycompat::py_strip;

/// The zeros of the scripts whose digits `int()` reads (`unicodedata`'s `Nd`,
/// CPython 3.11). The nine other digits follow each zero.
const ZEROS: [u32; 66] = [
    0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66,
    0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
    0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0, 0xff10,
    0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0, 0x11650,
    0x116c0, 0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50, 0x11da0, 0x16a60, 0x16ac0, 0x16b50,
    0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e950, 0x1fbf0,
];

/// `int()` refuses a longer text (`sys.int_info.default_max_str_digits`).
const MAX_INT_DIGITS: usize = 4300;

fn ascii_digit(ch: char) -> char {
    let code = ch as u32;
    let found = ZEROS[..ZEROS.partition_point(|zero| *zero <= code)].last();
    found
        .and_then(|zero| char::from_digit(code - zero, 10))
        .unwrap_or(ch)
}

/// The text of a number as Rust reads it: without the space around it, its
/// digits in ASCII, and without `_`, which has to stand between two digits
/// (PEP 515).
fn plain(raw: &str) -> Option<String> {
    let chars: Vec<char> = py_strip(raw).chars().map(ascii_digit).collect();
    let digit = |at: usize| chars.get(at).is_some_and(char::is_ascii_digit);
    let mut plain = String::with_capacity(chars.len());
    for (at, ch) in chars.iter().enumerate() {
        if *ch != '_' {
            plain.push(*ch);
        } else if at == 0 || !digit(at - 1) || !digit(at + 1) {
            return None;
        }
    }
    Some(plain)
}

/// Python's `int(raw)`; `None` where it raises `ValueError`.
pub fn py_int_of_text(raw: &str) -> Option<IntValue> {
    let plain = plain(raw)?;
    let (sign, digits) = match plain.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", plain.strip_prefix('+').unwrap_or(&plain)),
    };
    let all_digits = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    if !all_digits || digits.len() > MAX_INT_DIGITS {
        return None;
    }
    IntValue::parse_decimal(&format!("{sign}{digits}"))
}

/// Python's `float(raw)`; `None` where it raises `ValueError`. Rust reads the
/// same grammar, `inf`, `infinity` and `nan` included.
pub fn py_float_of_text(raw: &str) -> Option<f64> {
    plain(raw)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_of_other_scripts_are_numbers() {
        assert_eq!(
            py_int_of_text(" \u{661}\u{662}_\u{663} "),
            py_int_of_text("123")
        );
        assert_eq!(py_int_of_text("\u{1fbf9}"), py_int_of_text("9"));
        assert_eq!(py_float_of_text("\u{967}.\u{96b}"), Some(1.5));
        // Superscripts are digits to `str.isdigit()`, but not to `int()`.
        assert_eq!(py_int_of_text("1\u{b2}"), None);
    }

    #[test]
    fn an_underscore_stands_between_two_digits() {
        for wrong in ["_1", "1_", "1__0", "-_1"] {
            assert_eq!(py_int_of_text(wrong), None, "{wrong}");
        }
        assert_eq!(py_int_of_text("+1_0"), py_int_of_text("10"));
        assert_eq!(py_float_of_text("1_0e1"), Some(100.0));
        assert_eq!(py_float_of_text("1_.5"), None);
    }

    #[test]
    fn a_whole_number_has_at_most_4300_digits() {
        assert!(py_int_of_text(&"9".repeat(4300)).is_some());
        assert_eq!(py_int_of_text(&"9".repeat(4301)), None);
    }
}
