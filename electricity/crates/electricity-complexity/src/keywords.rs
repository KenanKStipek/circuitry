//! `_match_keywords`/`_keyword_pattern` (`core/complexity.py:636-667`): the
//! `keywords` signal's whole-word, case-insensitive phrase matching.
//!
//! The reference searches for `\b<stem>(?:e|es|s|ed|ing|ion|ions)?\b`, the
//! stem escaped. That is a text with one of eight endings between two word
//! boundaries, so this looks for exactly that. Every prompt is scored against
//! the whole table, and compiling a pattern for each keyword took far longer
//! than reading the prompt.

use crate::{ScoreError, as_number};
use electricity_pyre::is_py_word_char;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};

/// Inflections a keyword is allowed to appear in (`core/complexity.py:636`,
/// `_KEYWORD_SUFFIXES`), and none.
const SUFFIXES: [&str; 8] = ["", "e", "es", "s", "ed", "ing", "ion", "ions"];

/// `_keyword_pattern`'s own stem (`core/complexity.py:639-642`): drops
/// a trailing `e` when the code-point length exceeds 3.
fn keyword_stem(phrase: &str) -> String {
    let lowered = phrase.to_lowercase();
    let stripped = py_strip(&lowered);
    let mut chars: Vec<char> = stripped.chars().collect();
    if chars.len() > 3 && chars.last() == Some(&'e') {
        chars.pop();
    }
    chars.into_iter().collect()
}

/// `\b` at *at* in *text*: a word character on one side of it only.
fn is_boundary(text: &str, at: usize) -> bool {
    let before = text[..at].chars().next_back();
    let after = text[at..].chars().next();
    before.is_some_and(is_py_word_char) != after.is_some_and(is_py_word_char)
}

/// Whether *stem* stands in *text* as a word, in one of its inflections.
fn has_word(text: &str, stem: &str) -> bool {
    let mut from = 0;
    while let Some(found) = text[from..].find(stem) {
        let start = from + found;
        let end = start + stem.len();
        if is_boundary(text, start)
            && SUFFIXES.iter().any(|suffix| {
                text[end..].starts_with(suffix) && is_boundary(text, end + suffix.len())
            })
        {
            return true;
        }
        // The next one may begin inside this one.
        from = start + stem.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// `_match_keywords` (`core/complexity.py:646`): whole-word,
/// case-insensitive phrase matches against *haystack* (already the raw,
/// unlowered text -- this function lowercases it itself, via
/// `str::to_lowercase`), sorted by `(phrase, weight)`.
///
/// *table*'s keys that are not non-blank strings, and weights that are
/// not positive numbers, are skipped (`core/complexity.py`'s own filter) --
/// a non-string key can only arrive through direct library use, since
/// config resolution already strips and validates every configured
/// keyword key.
pub fn match_keywords(haystack: &str, table: &Dict) -> Result<Vec<(String, f64)>, ScoreError> {
    if haystack.is_empty() || table.is_empty() {
        return Ok(Vec::new());
    }
    let lowered = haystack.to_lowercase();
    let mut matches: Vec<(String, f64)> = Vec::new();
    for (phrase_value, weight_value) in table {
        let Value::Str(phrase) = phrase_value else {
            continue;
        };
        if py_strip(phrase).is_empty() {
            continue;
        }
        // `weight = _as_number(raw_weight)` runs before the stem search
        // in Python (`core/complexity.py:661-663`), so a weight that
        // can't convert (an `OverflowError`-raising huge int) fails the
        // same way whether or not the haystack happens to contain this
        // phrase's stem.
        //
        // `weight is None or weight <= 0: continue` -- written as the
        // same double negative Python uses, not as `w > 0.0`: a `NaN`
        // weight fails `<= 0` (any comparison with `NaN` is `False`),
        // so Python's own check *keeps* a `NaN` weight rather than
        // skipping it, where `w > 0.0` would wrongly skip it too
        // (`NaN > 0.0` is also `False`).
        let weight = match as_number(weight_value)? {
            None => continue,
            Some(w) if w <= 0.0 => continue,
            Some(w) => w,
        };
        if has_word(&lowered, &keyword_stem(phrase)) {
            matches.push((phrase.clone(), weight));
        }
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.partial_cmp(&b.1).unwrap()));
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::IntValue;

    #[test]
    fn a_word_is_found_where_it_begins_inside_a_miss() {
        assert!(!has_word("xa-a", "a-a"));
        assert!(has_word("xa-a-a", "a-a"));
        assert!(!has_word("ééa", "éa"));
        assert!(has_word("ééa éas", "éa"));
    }

    /// What the reference finds in texts that begin and end words in awkward
    /// places (`generate_complexity_corpus.py`).
    #[test]
    fn the_reference_finds_the_same_words() {
        let corpus = include_str!("../tests/golden/complexity_corpus.json");
        let corpus = electricity_json::loads(corpus).unwrap();
        let cases = corpus.as_dict().unwrap().get(&Value::from("keyword_words"));
        let Some(Value::List(cases)) = cases else {
            panic!("the corpus has no keyword_words");
        };
        assert!(cases.len() >= 400);
        for case in cases {
            let Value::List(case) = case else { panic!() };
            let [Value::Str(text), Value::List(phrases), Value::List(found)] = &case[..] else {
                panic!("not a text, its phrases and those that are found: {case:?}")
            };
            let table: Dict = phrases
                .iter()
                .map(|p| (p.clone(), Value::from(1.0)))
                .collect();
            let matches = match_keywords(text, &table).unwrap();
            let matches: Vec<_> = matches.into_iter().map(|(p, _)| Value::Str(p)).collect();
            assert_eq!(&matches, found, "in {text:?}");
        }
    }

    #[test]
    fn a_large_text_is_read_once_for_each_keyword() {
        let haystack = "a".repeat(1024 * 1024);
        let table = sample_table();
        assert_eq!(match_keywords(&haystack, &table).unwrap(), vec![]);
    }

    #[test]
    fn an_overflowing_weight_errors_even_when_the_stem_is_absent() {
        // Python computes `_as_number(raw_weight)` before searching the
        // haystack (`core/complexity.py:661-663`), so an overflowing
        // weight raises regardless of whether this phrase's stem even
        // occurs in the haystack -- the fast-path substring check must
        // not run first.
        let mut table = Dict::new();
        table.insert(
            Value::Str("nowhere".to_string()),
            Value::Int(IntValue::parse_decimal(&"1".repeat(400)).unwrap()),
        );
        let err = match_keywords("this haystack has none of that stem", &table).unwrap_err();
        assert_eq!(err.py_class, crate::PyExc::OverflowError);
    }

    #[test]
    fn a_nan_weight_is_kept_not_skipped() {
        let mut table = Dict::new();
        table.insert(Value::Str("critique".to_string()), Value::from(f64::NAN));
        let matches = match_keywords("please critique this", &table).unwrap();
        assert_eq!(matches.len(), 1);
        assert!(matches[0].1.is_nan());
    }

    #[test]
    fn stem_drops_trailing_e_only_past_three_characters() {
        assert_eq!(keyword_stem("rewrite"), "rewrit");
        assert_eq!(keyword_stem(" Tree "), "tre");
        assert_eq!(keyword_stem("we"), "we");
        assert_eq!(keyword_stem("the"), "the");
    }

    #[test]
    fn empty_haystack_or_table_disables_the_signal() {
        assert_eq!(match_keywords("", &sample_table()).unwrap(), vec![]);
        assert_eq!(
            match_keywords("analyze this", &Dict::new()).unwrap(),
            vec![]
        );
    }

    fn sample_table() -> Dict {
        let mut table = Dict::new();
        table.insert(Value::Str("analyze".to_string()), Value::from(0.15));
        table
    }
}
