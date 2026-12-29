//! Offline JSON Schema (Draft 7) validation against Circuitry's own schemas
//! (`DESIGN.md` §4 step 3, §7.3).
//!
//! The schema files under `schema/` are synced byte for byte from
//! `src/circuitry/schema/` by `../../scripts/generate_schema_copy.py`
//! (`--check` in CI) rather than hand-ported into a Rust-native schema
//! builder, so this crate stays self-contained and the moment the two
//! schemas drift, that check fails loudly instead of silently producing a
//! different accept/reject verdict than `cof check`. Validation never
//! fetches a remote `$ref` (none of Circuitry's schemas have one; every
//! `$ref` is a local `#/$defs/...` anchor) and the `jsonschema` crate
//! already uses `fancy-regex` for the `pattern` keyword internally, the
//! same engine Circuitry's own JSON Schema validation and `regex` tool use
//! (§7.3) -- nothing further is added for either.
//!
//! [`orchestration_errors`]' own primary path is the exception to
//! everything below about the `jsonschema` crate's own text (issue #528):
//! whenever its own engine (ported from `engine`/`python_message`, built
//! for prompt schemas by issue #498, with draft-07 semantics added) can
//! stand as sole authority for the bundled orchestration schema and
//! agrees with the crate on accept/reject, its *message* text matches
//! `core.document_check.schema_errors`'s own (Python `jsonschema`) wording
//! exactly, in the same order `sorted(iter_errors(orch), key=str)` would
//! put them in -- see [`orchestration_errors`]' own doc comment. Only the
//! crate-fallback path -- [`profile_errors`] always, [`orchestration_errors`]
//! whenever the engine can't stand as authority or disagrees with it --
//! keeps every rule the rest of this module doc describes.
//!
//! Message *text* from the underlying `jsonschema` crate is not required to
//! match Circuitry's own (Python) `jsonschema` text word for word -- only to
//! fail at the same instance path, with a non-empty message (`DESIGN.md`
//! §1, §12: the third-party-library carve-out). What *is* matched exactly is
//! Circuitry's own location format: `core.document_check`'s
//! `_describe_schema_error` (orchestration documents, dotted/bracketed
//! `json_path`-style, e.g. `effects[0].each`) and `cli.profiles`'
//! `_validate_profile_schema` (profile documents, `/`-joined raw path
//! segments, e.g. `effects/summarize/model`), and -- also exactly -- the
//! `"{location}: {message}"` wrapping format itself
//! ([`SchemaError::describe`]), the "dynamic-wrapped" format `DESIGN.md` §1
//! names as needing to match word for word (distinct from the `{message}`
//! text it wraps, which is the carved-out part). One piece of
//! `_describe_schema_error`'s own output is applied here too, because it
//! transforms that third-party message text rather than changing the
//! wrapping format: the `repr(err.instance)` -> `"value"` substitution
//! ([`substitute_value_prefix`]) -- `jsonschema` 0.26 starts its own
//! `type`/`enum`/`anyOf`/`oneOf` messages with `self.instance` rendered as
//! JSON (`error.rs`'s `Display` impl in that crate) exactly where Python's
//! message starts with `repr(err.instance)`, so the same prefix-replace
//! applies even though the two renderings are spelled differently. The
//! best-matching `oneOf`/`anyOf` sub-error suffix is **not** replicated on
//! this (crate-fallback) path, and has no known-gap workaround short of
//! re-validating every branch by hand: `jsonschema` 0.26's
//! `ValidationErrorKind::OneOfNotValid`/`AnyOf` carry no sub-error list to
//! pick from (`error.rs` in that crate). `DESIGN.md` §4 step 2.2 and
//! `docs/spec/runtime-semantics.md`'s "deepest `oneOf` sub-error appended"
//! line describe Circuitry's own compile-time pipeline, which this
//! crate's caller (not this crate) is responsible for keeping accurate
//! against that gap on this path -- [`orchestration_errors`]' own primary
//! (engine) path produces this suffix itself instead (its own
//! `best_match`, issue #528).
//!
//! Two pieces of wrapping *text* this crate deliberately does not produce,
//! because they belong to callers this crate doesn't have (and doesn't
//! depend on): the `"Orchestration validation failed:\n  - ..."` prefix
//! `DESIGN.md` §4 step 2 gives the compiler's structural-checks gate, and
//! the `"Profile {name!r} at {path} failed schema validation:"` header
//! plus its `"  - {location}: {message}"` lines `cli.profiles`'
//! `_validate_profile_schema` writes (`DESIGN.md` §6.11). Both callers are
//! meant to build that text themselves from [`SchemaError`]'s `location`
//! and `message` (or [`SchemaError::describe`] for the per-line part) --
//! the compiler (`DESIGN.md` §4 step 2, milestone M0-G) and
//! profile loading (`DESIGN.md` §6.11, milestone M1-J1) respectively,
//! neither of which exists yet. A byte-exact header also can't be produced
//! from this crate's output alone even once a caller exists: Python sorts
//! profile errors by `str(err)` (`cli/profiles.py`), which is third-party
//! `jsonschema` text this crate never has to match, so the *line order* of
//! a multi-error profile failure is not reproducible from `SchemaError`
//! data regardless of which crate assembles the header.
//!
//! `pattern` validation also gets two narrow, deliberate adjustments so
//! `fancy-regex` agrees with Python's `re` on the exact cases Circuitry's
//! own schemas exercise ([`normalize_pattern_schema`]): `$` is rewritten to
//! match just before a single trailing `\n` too (Python `re`'s default,
//! `fancy-regex`'s is not), and `\d` is rewritten to the Unicode decimal
//! digit class (Python `re`'s Unicode-aware default; the `jsonschema` crate
//! itself rewrites a bare `\d` to ASCII `[0-9]` as part of its ECMA-262
//! translation, `ecma.rs`). Only the schema's own `"pattern"` keyword value
//! is rewritten -- not a `"pattern"` string that happens to appear inside
//! `enum`/`const`/`default`/`examples` *data*, which is walked but left
//! untouched as opaque instance data, never a sub-schema.
//!
//! Nothing else about `fancy-regex` vs Python `re` is adjusted: `\D`, `\w`,
//! `\W`, `\s`, `\S`, `\b`, `\B`, a `$` that isn't the pattern's last
//! character, inline flags, and `patternProperties` keys all differ between
//! the two engines in ways this crate does not correct, and both engines
//! *support* every one of these constructs -- they just disagree on what it
//! means, a materially different, more dangerous gap than a construct one
//! engine lacks entirely, because it fails silently (both sides accept a
//! pattern, but disagree on some inputs) rather than loudly. None of
//! Circuitry's bundled schemas uses any of them today; the unit test
//! `bundled_schema_patterns_use_only_corrected_constructs` fails the build
//! the moment one does, so a future schema edit can't silently start
//! disagreeing between engines even though `generate_schema_copy.py --check`
//! would still pass.

use std::sync::OnceLock;

use jsonschema::paths::{LazyLocation, Location};
use jsonschema::primitive_type::PrimitiveType;
use jsonschema::{Keyword, ValidationError};
use serde_json::{Map, Number, Value};

mod engine;
mod python_message;

/// The marker key `electricity-compiler`'s `schema_instance.rs` wraps a
/// `Date`/`DateTime`/`Bytes`/`NaN`/`Infinity` value's text under,
/// standing in for a Python value with no `serde_json::Value` shape of
/// its own -- defined here, not there, because [`type_keyword_factory`]
/// (this crate's own override of the `"type"` keyword, registered on
/// [`orchestration_validator`]) needs to recognize it at validation time,
/// and [`json_path_from_pointer`] needs to decode [`NON_STRING_KEY_PREFIX`]
/// back into Python's own `json_path` rendering for a non-string `Dict`
/// key. See `electricity-compiler`'s own module docs for why a dedicated
/// marker is needed at all.
pub const NON_JSON_SCALAR_MARKER: &str = "$circuitry_non_json_scalar";

/// Set (to `true`) on a [`non_json_scalar`] marker that stands in for a
/// Python value `jsonschema`'s own `"number"` type keyword would still
/// accept -- `NaN`, `Infinity` and `-Infinity` all three (Python's own
/// `isinstance(x, float)` is `True` for every one of them; see
/// `schema_instance.rs`'s own `float_to_json_number`) -- never set for a
/// `Date`/`DateTime`/`Bytes` marker, which no JSON Schema `"type"` should
/// ever accept.
pub const NON_JSON_SCALAR_NUMBER_LIKE: &str = "$circuitry_non_json_scalar_number_like";

/// Prefixes a non-string `Dict` key's stand-in string (a NUL byte, which
/// cannot appear in a YAML/JSON *text* key any real document writes,
/// followed by the key's own `repr()`-style text) so a `"properties"`/
/// `"required"` check against a real (string) property name behaves
/// exactly as Python's own `dict.get`/`in` would against a key that
/// compares unequal to every string.
pub const NON_STRING_KEY_PREFIX: &str = "\u{0}non_string_key:";

/// Builds the marker [`NON_JSON_SCALAR_MARKER`] stands for -- see its own
/// doc comment and [`NON_JSON_SCALAR_NUMBER_LIKE`]'s.
pub fn non_json_scalar(label: &str, number_like: bool) -> Value {
    let mut map = Map::with_capacity(2);
    map.insert(
        NON_JSON_SCALAR_MARKER.to_string(),
        Value::String(label.to_string()),
    );
    if number_like {
        map.insert(NON_JSON_SCALAR_NUMBER_LIKE.to_string(), Value::Bool(true));
    }
    Value::Object(map)
}

/// `Some(number_like)` iff *instance* is a [`non_json_scalar`] marker;
/// `None` for an ordinary value, including a real document object that
/// merely happens to carry [`NON_JSON_SCALAR_MARKER`] as one property
/// name among others of its own -- a marker object only ever carries
/// exactly that key alone, or that key plus exactly
/// [`NON_JSON_SCALAR_NUMBER_LIKE`] and nothing else, so both the size
/// and the second key's own name (not just its count) are checked.
fn scalar_marker_number_like(instance: &Value) -> Option<bool> {
    let map = instance.as_object()?;
    if !map.contains_key(NON_JSON_SCALAR_MARKER) {
        return None;
    }
    match map.len() {
        1 => Some(false),
        2 if map.contains_key(NON_JSON_SCALAR_NUMBER_LIKE) => Some(
            map.get(NON_JSON_SCALAR_NUMBER_LIKE)
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
        _ => None,
    }
}

/// Builds [`NON_STRING_KEY_PREFIX`]'s marker for a `Dict` key whose own
/// `repr()`-style text is *repr_text*.
pub fn non_string_key_marker(repr_text: &str) -> String {
    format!("{NON_STRING_KEY_PREFIX}{repr_text}")
}

/// `true` iff *key* is [`non_string_key_marker`]'s stand-in for a `Dict`
/// key that wasn't a string.
pub fn is_non_string_key_marker(key: &str) -> bool {
    key.starts_with(NON_STRING_KEY_PREFIX)
}

/// Overrides the built-in `"type"` keyword (registered by name --
/// `compiler.rs`'s own keyword dispatch checks a caller-registered
/// factory before the standard definitions, so this *replaces* rather
/// than supplements it) so a [`non_json_scalar`] marker is checked
/// against Python's own `isinstance` verdict instead of whichever
/// `serde_json::Value` variant the marker happens to use: it fails
/// every declared type except -- for a number-like marker (`NaN`/
/// `Infinity`/`-Infinity`) -- `"number"` itself (which the marker's own
/// JSON-object shape would otherwise always fail, same as it would
/// otherwise always *pass* `"object"` -- Python's `isinstance(value,
/// dict)` is `False` for every one of these values either way).
/// Reimplements ordinary `"type"` semantics for every non-marker value
/// instead of delegating to it, since the override replaces the
/// built-in keyword wholesale rather than running alongside it -- both
/// `jsonschema`'s own `type_.rs` validators that back it are
/// `pub(crate)`, not reachable from here.
struct TypeValidator {
    types: Vec<PrimitiveType>,
    location: Location,
}

impl Keyword for TypeValidator {
    fn validate<'i>(
        &self,
        instance: &'i Value,
        location: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(instance) {
            Ok(())
        } else {
            let wanted = self
                .types
                .iter()
                .map(PrimitiveType::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            Err(ValidationError::custom(
                self.location.clone(),
                location.into(),
                instance,
                format!("{instance} is not of type {wanted}"),
            ))
        }
    }

    fn is_valid(&self, instance: &Value) -> bool {
        match scalar_marker_number_like(instance) {
            Some(number_like) => number_like && self.types.contains(&PrimitiveType::Number),
            None => self
                .types
                .iter()
                .any(|t| primitive_type_matches(*t, instance)),
        }
    }
}

/// `jsonschema::keywords::type_::is_integer`, reimplemented here since
/// that one is `pub(crate)` in the `jsonschema` crate: a `Number` with
/// no fractional part, `u64`/`i64`-representable or not.
fn is_integer_number(n: &Number) -> bool {
    n.is_u64() || n.is_i64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
}

fn primitive_type_matches(declared: PrimitiveType, instance: &Value) -> bool {
    match declared {
        PrimitiveType::Null => instance.is_null(),
        PrimitiveType::Boolean => instance.is_boolean(),
        PrimitiveType::Object => instance.is_object(),
        PrimitiveType::Array => instance.is_array(),
        PrimitiveType::String => instance.is_string(),
        PrimitiveType::Number => instance.is_number(),
        PrimitiveType::Integer => matches!(instance, Value::Number(n) if is_integer_number(n)),
    }
}

// `ValidationOptions::with_keyword`'s own factory signature (jsonschema
// 0.26), not ours to shrink -- `Err` is only ever reached if a future
// draft starts rejecting "type"'s own value shape, which the bundled
// schema never does.
#[allow(clippy::result_large_err)]
fn type_keyword_factory<'a>(
    _parent: &'a Map<String, Value>,
    value: &'a Value,
    path: Location,
) -> Result<Box<dyn Keyword>, ValidationError<'a>> {
    let types: Vec<PrimitiveType> = match value {
        Value::String(s) => PrimitiveType::try_from(s.as_str()).into_iter().collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(|v| v.as_str())
            .filter_map(|s| PrimitiveType::try_from(s).ok())
            .collect(),
        _ => Vec::new(),
    };
    Ok(Box::new(TypeValidator {
        types,
        location: path,
    }))
}

/// One schema violation: Circuitry's own location format (exact), plus the
/// underlying `jsonschema` crate's own message (not required to match
/// Circuitry's Python message text -- see the crate docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    pub location: String,
    pub message: String,
    pub rule: SchemaRule,
    /// What keeps a value from being each of the alternatives it may be, by
    /// place and message.
    pub alternatives: Vec<SchemaError>,
}

/// The kind of keyword a document broke.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaRule {
    /// `additionalProperties`: the keys there is no place for, as they are
    /// written (`None` for one that is no text), and those there is one for.
    AdditionalProperties {
        unexpected: Vec<Option<String>>,
        known: Vec<String>,
    },
    /// The key that isn't there.
    Required(String),
    Type,
    /// The value, if it is a text, and the texts that are allowed.
    Enum {
        value: Option<String>,
        allowed: Vec<String>,
    },
    /// `oneOf`, where each alternative is some keys that have to be there,
    /// with the keys that are there.
    ExclusiveKeys {
        present: Vec<String>,
        ways: Vec<Vec<String>>,
    },
    Other,
}

impl SchemaRule {
    /// The fallback's: without what only the engine knows.
    fn of_crate(kind: &jsonschema::error::ValidationErrorKind) -> Self {
        use jsonschema::error::ValidationErrorKind as Kind;
        match kind {
            Kind::AdditionalProperties { unexpected } => Self::AdditionalProperties {
                unexpected: unexpected.iter().cloned().map(Some).collect(),
                known: Vec::new(),
            },
            Kind::Required { property } => {
                Self::Required(property.as_str().unwrap_or_default().to_string())
            }
            Kind::Type { .. } => Self::Type,
            Kind::Enum { .. } => Self::Enum {
                value: None,
                allowed: Vec::new(),
            },
            _ => Self::Other,
        }
    }

    fn of_engine(violation: &engine::Violation<'_>) -> Self {
        match &violation.kind {
            engine::Kind::AdditionalPropertiesPlain { unexpected }
            | engine::Kind::AdditionalPropertiesPatterned { unexpected } => {
                // `unexpected` is sorted for the message, not as it is written.
                let keys = violation.local_instance.as_dict().map(|dict| dict.keys());
                let written = keys.into_iter().flatten();
                Self::AdditionalProperties {
                    unexpected: written
                        .filter(|key| unexpected.contains(key))
                        .map(|key| key.as_str().map(str::to_string))
                        .collect(),
                    known: violation.known_keys(),
                }
            }
            engine::Kind::Required { property } => Self::Required(property.to_string()),
            engine::Kind::Type => Self::Type,
            engine::Kind::Enum => Self::Enum {
                value: violation.local_instance.as_str().map(str::to_string),
                allowed: violation.allowed_texts(),
            },
            engine::Kind::OneOfNotValid { .. } | engine::Kind::OneOfMultipleValid { .. } => {
                match violation.ways_of_only_keys() {
                    Some(ways) => Self::ExclusiveKeys {
                        present: engine::texts(
                            violation
                                .local_instance
                                .as_dict()
                                .into_iter()
                                .flat_map(|dict| dict.keys()),
                        ),
                        ways,
                    },
                    None => Self::Other,
                }
            }
            _ => Self::Other,
        }
    }
}

impl SchemaError {
    /// Circuitry's own "dynamic-wrapped" format, matched word for word
    /// (`DESIGN.md` §1): `"{location}: {message}"`. `message` itself is the
    /// underlying `jsonschema` crate's own text -- not required to match
    /// Circuitry's Python `jsonschema` text (see the crate docs).
    pub fn describe(&self) -> String {
        format!("{}: {}", self.location, self.message)
    }
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.describe())
    }
}

fn load_schema(json_text: &str) -> Value {
    let schema = serde_json::from_str(json_text).expect("bundled schema file is valid JSON");
    normalize_pattern_schema(schema)
}

/// Rewrites every `"pattern"` keyword's value in `schema` so `fancy-regex`
/// agrees with Python `re` on the two narrow cases Circuitry's own
/// `NamePattern` exercises -- see the crate docs' `pattern` section. Applied
/// only to the in-memory schema used to build the [`jsonschema::Validator`];
/// the bundled schema *files* stay byte-identical to Circuitry's own copies
/// (`generate_schema_copy.py` checks that).
fn normalize_pattern_schema(mut schema: Value) -> Value {
    normalize_pattern_schema_in_place(&mut schema);
    schema
}

/// Keys whose value is literal instance *data* (an `enum` member list, a
/// `const`/`default` value, `examples`), never a sub-schema -- walked no
/// further, so a `"pattern"` key that happens to appear inside one of
/// these (as ordinary JSON data, not the schema keyword) is never mistaken
/// for a regex to rewrite.
const SCHEMA_DATA_KEYS: [&str; 4] = ["enum", "const", "default", "examples"];

fn normalize_pattern_schema_in_place(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(pattern)) = map.get_mut("pattern") {
                *pattern = align_pattern_with_python_re(pattern);
            }
            for (key, child) in map.iter_mut() {
                if SCHEMA_DATA_KEYS.contains(&key.as_str()) {
                    continue;
                }
                normalize_pattern_schema_in_place(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_pattern_schema_in_place(item);
            }
        }
        _ => {}
    }
}

/// `\d` -> the Unicode decimal-digit class, then a trailing unescaped `$`
/// -> "optionally followed by `\n`, then end": Python `re`'s own defaults
/// for a `str` pattern, neither of which `fancy-regex`/the `jsonschema`
/// crate's ECMA-262 translation (`ecma.rs`) applies.
fn align_pattern_with_python_re(pattern: &str) -> String {
    rewrite_trailing_dollar(&rewrite_digit_class(pattern))
}

/// Every unescaped `\d` token -> `\p{Nd}` (Unicode decimal digit, Python
/// `re`'s default for a `str` pattern). The `jsonschema` crate itself
/// rewrites a bare `\d` to ASCII-only `[0-9]` as part of its ECMA-262
/// translation (`ecma.rs`), which is why this has to happen before the
/// pattern reaches it rather than by any crate option.
fn rewrite_digit_class(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            if chars[i + 1] == 'd' {
                out.push_str("\\p{Nd}");
            } else {
                out.push(chars[i]);
                out.push(chars[i + 1]);
            }
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// A trailing, unescaped `$` -> `\n?$`: Python `re`'s `$` matches just
/// before a single trailing `\n` as well as at the true end of the string;
/// `fancy-regex`'s does not. Leaves an escaped `\$` (a literal dollar sign)
/// alone.
fn rewrite_trailing_dollar(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    if chars.last() != Some(&'$') {
        return pattern.to_string();
    }
    let mut preceding_backslashes = 0;
    let mut i = chars.len() - 1;
    while i > 0 && chars[i - 1] == '\\' {
        preceding_backslashes += 1;
        i -= 1;
    }
    if preceding_backslashes % 2 == 1 {
        return pattern.to_string();
    }
    let mut out: String = chars[..chars.len() - 1].iter().collect();
    out.push_str("\\n?$");
    out
}

/// Every `pattern` keyword value and every `patternProperties` key in
/// `schema`, collected the same way [`normalize_pattern_schema_in_place`]
/// walks it (skipping [`SCHEMA_DATA_KEYS`]) -- used only by the guard test
/// that keeps a future schema edit from silently using a regex construct
/// `align_pattern_with_python_re` doesn't correct.
#[cfg(test)]
fn collect_patterns_for_guard(value: &Value, patterns: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(pattern)) = map.get("pattern") {
                patterns.push(pattern.clone());
            }
            if let Some(Value::Object(pattern_properties)) = map.get("patternProperties") {
                patterns.extend(pattern_properties.keys().cloned());
            }
            for (key, child) in map {
                if SCHEMA_DATA_KEYS.contains(&key.as_str()) {
                    continue;
                }
                collect_patterns_for_guard(child, patterns);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_patterns_for_guard(item, patterns);
            }
        }
        _ => {}
    }
}

/// `None` when `pattern` uses only constructs
/// [`align_pattern_with_python_re`] corrects (or needs no correction for);
/// otherwise names the uncorrected Python-`re`-vs-`fancy-regex` divergence
/// it found -- `\D`/`\w`/`\W`/`\s`/`\S`/`\b`/`\B` (`ecma.rs` in the
/// `jsonschema` crate rewrites these to fixed ASCII/odd sets, Python's own
/// are Unicode-aware), a `$` that isn't the pattern's last character (only
/// a trailing `$` is rewritten), or an inline flag group like `(?i)`
/// (`fancy-regex` and Python `re` support different flag letters).
#[cfg(test)]
fn uncorrected_regex_divergence(pattern: &str) -> Option<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            let escaped = chars[i + 1];
            if matches!(escaped, 'D' | 'w' | 'W' | 's' | 'S' | 'b' | 'B') {
                return Some(format!("\\{escaped}"));
            }
            i += 2;
            continue;
        }
        if chars[i] == '$' && i != chars.len() - 1 {
            return Some("$ that is not the pattern's last character".to_string());
        }
        if chars[i] == '('
            && i + 2 < chars.len()
            && chars[i + 1] == '?'
            && matches!(chars[i + 2], 'i' | 'm' | 's' | 'x' | 'a' | 'L' | 'u')
        {
            return Some("an inline flag group".to_string());
        }
        i += 1;
    }
    None
}

/// `schema/tool-params.json`: every tool that comes with Circuitry, and what a
/// step can give it.
pub const TOOL_PARAMS: &str = include_str!("../schema/tool-params.json");

fn orchestration_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| load_schema(include_str!("../schema/orchestration.schema.json")))
}

/// The engine's own copy of the bundled orchestration schema, as
/// `electricity_value::Value` -- unlike [`orchestration_schema`], never
/// run through [`normalize_pattern_schema`]: the engine's own
/// `pattern`/`patternProperties` matching ([`engine::pattern_is_match`])
/// already translates Python `re` through `electricity-pyre` itself, so
/// pre-mangling the schema's own pattern text here would both be
/// redundant and leak the mangled text into a message (exactly the bug
/// issue #528 reports against the `jsonschema` crate's own ECMA
/// translation).
fn orchestration_schema_engine() -> &'static electricity_value::Value {
    static SCHEMA: OnceLock<electricity_value::Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let raw: Value = serde_json::from_str(include_str!("../schema/orchestration.schema.json"))
            .expect("bundled schema file is valid JSON");
        python_message::json_to_value(&raw)
    })
}

fn profile_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| load_schema(include_str!("../schema/profile.schema.json")))
}

/// The `"properties"` key names of `$defs.<def_name>` in the bundled
/// `orchestration.schema.json`, or `None` if `def_name` isn't defined
/// there -- generic schema introspection for a caller that needs to
/// know a schema definition's own key set without re-parsing the file
/// itself (`core.document_check`'s per-effect-type known-key table is
/// Circuitry's own business logic, built from this).
pub fn orchestration_def_properties(def_name: &str) -> Option<std::collections::BTreeSet<String>> {
    let defs = orchestration_schema().get("$defs")?.as_object()?;
    let properties = defs.get(def_name)?.get("properties")?.as_object()?;
    Some(properties.keys().cloned().collect())
}

/// The top-level `"properties"` key names of the bundled
/// `orchestration.schema.json`.
pub fn orchestration_top_level_properties() -> std::collections::BTreeSet<String> {
    orchestration_schema()
        .get("properties")
        .and_then(Value::as_object)
        .map(|props| props.keys().cloned().collect())
        .unwrap_or_default()
}

fn orchestration_validator() -> &'static jsonschema::Validator {
    static VALIDATOR: OnceLock<jsonschema::Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        jsonschema::draft7::options()
            .should_validate_formats(false)
            .with_keyword("type", type_keyword_factory)
            .build(orchestration_schema())
            .expect("bundled orchestration.schema.json compiles as Draft 7")
    })
}

fn profile_validator() -> &'static jsonschema::Validator {
    static VALIDATOR: OnceLock<jsonschema::Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        jsonschema::draft7::options()
            .should_validate_formats(false)
            .with_keyword("type", type_keyword_factory)
            .build(profile_schema())
            .expect("bundled profile.schema.json compiles as Draft 7")
    })
}

/// [`orchestration_errors`]'s own `jsonschema`-crate fallback path --
/// used whenever [`orchestration_errors_engine`] can't stand as sole
/// authority (an unsupported keyword) or disagrees with this path on
/// accept/reject (`orchestration_errors`'s own safety net). Message
/// text here is the crate's own, not Python's -- `orchestration_errors`
/// only reaches this path when [`orchestration_errors_engine`] itself
/// couldn't produce Circuitry's own wording either, so there is no
/// worse-than-today regression, only the pre-existing, documented
/// crate-text gap this module's own docs already name.
fn orchestration_errors_crate(schema_instance: &Value) -> Vec<SchemaError> {
    let mut errors: Vec<(Vec<engine::PathSegment>, SchemaError)> = orchestration_validator()
        .iter_errors(schema_instance)
        .filter(|err| !is_spurious_marker_error(err))
        .map(|err| {
            let path = cel_path_segments(err.instance_path.as_str());
            let schema_error = SchemaError {
                location: orchestration_location(schema_instance, err.instance_path.as_str()),
                message: substitute_value_prefix(&err.instance, err.to_string()),
                rule: SchemaRule::of_crate(&err.kind),
                alternatives: Vec::new(),
            };
            (path, schema_error)
        })
        .collect();
    // `core.document_check.schema_errors` sorts by `(path, message)`,
    // not the crate's own iteration order (issue #778's own step 5) --
    // the path compared element by element (`engine::compare_paths`),
    // not as one rendered string (which would put `effects[10]` before
    // `effects[2]`).
    errors.sort_by(|a, b| {
        engine::compare_paths(&a.0, &b.0).then_with(|| a.1.message.cmp(&b.1.message))
    });
    errors.into_iter().map(|(_, error)| error).collect()
}

/// Every schema violation in `document` against Circuitry's
/// `schema/orchestration.schema.json`, in Circuitry's own (Python
/// `jsonschema`) wording and order -- empty when it conforms. Mirrors
/// `core.document_check.schema_errors`'s accept/reject verdict and, for
/// each violation, its `_describe_schema_error`-computed text exactly,
/// through [`orchestration_errors_engine`] whenever that path can stand
/// as sole authority and agrees with [`orchestration_errors_crate`] on
/// accept/reject; *schema_instance* (the document, marker-converted the
/// same way [`profile_errors`] needs) is still required on every call,
/// as the fallback this never stops needing.
pub fn orchestration_errors(
    document: &electricity_value::Value,
    schema_instance: &Value,
) -> Vec<SchemaError> {
    let crate_errors = orchestration_errors_crate(schema_instance);
    match orchestration_errors_engine(document) {
        Some(engine_errors) if engine_errors.is_empty() == crate_errors.is_empty() => engine_errors,
        _ => crate_errors,
    }
}

/// [`orchestration_errors`]'s own primary path: every violation of
/// *document* (the original, marker-free value -- no `schema_instance`
/// conversion needed, since [`engine::evaluate`] already understands a
/// `Date`/`DateTime`/`Bytes`/non-string key natively) against the
/// bundled orchestration schema, *in Circuitry's own (Python
/// `jsonschema`) wording and order* -- `None` when the engine can't
/// stand as sole authority at all (an unsupported keyword somewhere in
/// the schema; never true for the bundled schema today, but this still
/// checks it every call rather than assuming it, the same authority
/// gate [`validate_prompt_schema`] applies). [`orchestration_errors`]
/// itself is what still checks this path's own *verdict* (empty or not)
/// against [`orchestration_errors_crate`]'s before trusting its text.
fn orchestration_errors_engine(document: &electricity_value::Value) -> Option<Vec<SchemaError>> {
    let schema = orchestration_schema_engine();
    engine::clear_pattern_cache();
    engine::clear_fully_supported_cache();
    engine::take_recursion_exceeded();
    engine::take_python_exception();
    let fully_supported =
        engine::with_draft7_mode(|| engine::schema_is_fully_supported(schema, schema));
    if !fully_supported {
        return None;
    }
    let mut violations = Vec::new();
    engine::with_draft7_mode(|| {
        engine::evaluate(schema, document, schema, &[], &[], &mut violations);
    });
    if engine::take_recursion_exceeded() || engine::take_python_exception().is_some() {
        return None;
    }
    // Issue #778's own step 5: `core/document_check.py::schema_errors`
    // now sorts by `(path, message)` -- each violation's own displayed
    // `SchemaError.location`/`.message` -- rather than `sorted(
    // validator.iter_errors(orch), key=str)`'s own `str(err)` order.
    //
    // Still under `with_draft7_mode`: [`engine::render`] (a `contains`
    // violation's own message) and [`engine::best_match`] read
    // [`engine::draft7_mode_active`] too, so leaving this scope before
    // they run would silently render every message as if the schema
    // were 2020-12 again (caught directly: a draft-07 `contains`
    // failure rendered 2020-12's text until this moved).
    Some(engine::with_draft7_mode(|| describe_all(&violations)))
}

/// Each of *violations* described, by place and message. The path is compared
/// element by element (`engine::compare_paths`), not as one rendered string --
/// see `orchestration_errors_crate`'s own comment.
fn describe_all(violations: &[engine::Violation<'_>]) -> Vec<SchemaError> {
    let mut errors: Vec<(&[engine::PathSegment], SchemaError)> = violations
        .iter()
        .map(|violation| {
            let raw_message = engine::render(violation);
            (
                violation.path.as_slice(),
                describe_schema_error_engine(violation, &raw_message),
            )
        })
        .collect();
    errors.sort_by(|a, b| {
        engine::compare_paths(a.0, b.0).then_with(|| a.1.message.cmp(&b.1.message))
    });
    errors.into_iter().map(|(_, error)| error).collect()
}

/// One [`engine::Violation`] rendered as Circuitry's own
/// `core.document_check._describe_schema_error` would: the message
/// (with its own `repr(err.instance)` -> `"value"` substitution and
/// `best_match`-chosen context suffix) and location
/// ([`orchestration_errors_engine`]'s own `(location, message)` sort
/// uses both directly, matching `core.document_check.schema_errors`'s
/// own `(path, message)` order -- issue #778's own step 5). *raw_
/// message* is [`engine::render`]'s own output for *violation*,
/// already computed by the caller.
fn describe_schema_error_engine<'a>(
    violation: &engine::Violation<'a>,
    raw_message: &str,
) -> SchemaError {
    let mut message = raw_message.to_string();
    let instance_repr = violation.local_instance.py_repr();
    if matches!(
        violation.local_instance,
        electricity_value::Value::Dict(_) | electricity_value::Value::List(_)
    ) {
        if let Some(rest) = message.strip_prefix(instance_repr.as_str()) {
            message = format!("value{rest}");
        }
    }
    if let Some(context) = violation_context(violation) {
        if let Some(sub) = engine::best_match(context) {
            let sub_message = engine::render(sub);
            if sub_message != raw_message {
                message = format!("{message} ({sub_message})");
            }
        }
    }
    let location = location_from_path(&violation.path);
    SchemaError {
        location,
        message,
        rule: SchemaRule::of_engine(violation),
        alternatives: violation_context(violation).map_or_else(Vec::new, describe_all),
    }
}

fn violation_context<'a, 'b>(
    violation: &'b engine::Violation<'a>,
) -> Option<&'b [engine::Violation<'a>]> {
    match &violation.kind {
        engine::Kind::AnyOfNotValid { context } | engine::Kind::OneOfNotValid { context } => {
            Some(context)
        }
        _ => None,
    }
}

/// Circuitry's own location format directly from an [`engine::Violation`]'s
/// own `path` -- Python's `json_path` minus its leading `\$` and (if
/// present) the next `.`, or `"top level"` for the document root.
/// Unlike [`json_path_from_pointer`] (needed only by the `jsonschema`-
/// crate path, whose own `instance_path` is a flattened JSON-Pointer
/// *string* with no `Key`-vs-`Index` distinction of its own), this never
/// needs to consult *document* at all: [`engine::PathSegment`] already
/// carries that distinction.
fn location_from_path(path: &[engine::PathSegment]) -> String {
    let mut out = String::new();
    for segment in path {
        match segment {
            engine::PathSegment::Index(i) => {
                out.push('[');
                out.push_str(&i.to_string());
                out.push(']');
            }
            engine::PathSegment::Key(name) if is_json_path_compatible_property(name) => {
                out.push('.');
                out.push_str(name);
            }
            engine::PathSegment::Key(name) => {
                out.push_str("['");
                out.push_str(&name.replace('\\', "\\\\").replace('\'', "\\'"));
                out.push_str("']");
            }
            // `_Error.json_path`: `isinstance(elem, int)` is `True` for a
            // Python `bool` too (it's an `int` subclass), so a YAML `on:`/
            // `yes:`/`1:` key (a `Bool`/`Int` once PyYAML's implicit
            // resolver reads it) renders `[True]`/`[1]`, not the quoted,
            // escaped text a string key gets.
            engine::PathSegment::NonStringKey(v) => {
                out.push('[');
                out.push_str(&v.py_str());
                out.push(']');
            }
        }
    }
    let after_dot = out.strip_prefix('.').unwrap_or(&out);
    if after_dot.is_empty() {
        "top level".to_string()
    } else {
        after_dot.to_string()
    }
}

/// `true` iff *err* is one of the object-shape keywords (`required`,
/// `additionalProperties`, `maxProperties`, `minProperties`,
/// `propertyNames`, `unevaluatedProperties`) firing against a
/// [`non_json_scalar`] marker standing in for a `Date`/`DateTime`/`Bytes`/
/// `NaN`/`Infinity` value -- a marker is a real `serde_json::Value::Object`
/// (so these validators, which the `jsonschema` crate runs unconditionally
/// against any JSON object instance, see it as one), but Python's own
/// `jsonschema` validators for every one of these keywords return
/// immediately for a non-`dict` instance (`validator.is_type(instance,
/// "object")` is `False` for a `date`/`bytes`/`float`), so Python never
/// raises any of them for a value these keywords were never meant to see.
/// The overridden `"type"` keyword ([`type_keyword_factory`]) already
/// reports the one error a marker *should* produce at this position (or
/// none, at a position a number-like marker's `"number"` type legitimately
/// reaches); every other keyword's own verdict (`enum`, `const`, `oneOf`,
/// `anyOf`, ...) still runs unfiltered, since none of those are gated on
/// the instance being an object the way these are.
fn is_spurious_marker_error(err: &ValidationError<'_>) -> bool {
    use jsonschema::error::ValidationErrorKind;
    if scalar_marker_number_like(&err.instance).is_none() {
        return false;
    }
    matches!(
        err.kind,
        ValidationErrorKind::AdditionalProperties { .. }
            | ValidationErrorKind::Required { .. }
            | ValidationErrorKind::MaxProperties { .. }
            | ValidationErrorKind::MinProperties { .. }
            | ValidationErrorKind::PropertyNames { .. }
            | ValidationErrorKind::UnevaluatedProperties { .. }
    )
}

/// Every schema violation in `document` against Circuitry's
/// `schema/profile.schema.json`; empty when it conforms. Mirrors
/// `cli.profiles._validate_profile_schema`'s accept/reject verdict and, for
/// each violation, its `/`-joined location exactly. Carries the same
/// [`is_spurious_marker_error`] filter [`orchestration_errors`] applies,
/// for the same reason: a `Date`/`DateTime`/`Bytes`/`NaN`/`Infinity`
/// marker under `effects`/`persistence`/`inputs` is a real JSON object as
/// far as the object-shape keywords (`required`, `additionalProperties`,
/// ...) are concerned, where Python's own `isinstance(value, dict)` is
/// `False` for every one of those values.
pub fn profile_errors(document: &Value) -> Vec<SchemaError> {
    profile_validator()
        .iter_errors(document)
        .filter(|err| !is_spurious_marker_error(err))
        .map(|err| SchemaError {
            location: profile_location(err.instance_path.as_str()),
            message: substitute_value_prefix(&err.instance, err.to_string()),
            rule: SchemaRule::of_crate(&err.kind),
            alternatives: Vec::new(),
        })
        .collect()
}

/// A `prompt` effect's own `schema:` check (issue #498) --
/// `core/prompt.py::PromptRuntime._validate_schema`'s own
/// `jsonschema.validate(value, schema)`, whose validator class is
/// picked from the schema's own `$schema` keyword (defaulting to the
/// latest draft -- `jsonschema.validate`'s own `validator_for` default),
/// matched here by [`is_2020_12_or_unset`]'s own exact-URI lookup against
/// Python's own `_META_SCHEMAS`, never [`jsonschema::validator_for`]'s
/// prefix-shaped equivalent (PR #502: any
/// `$schema` value *not* one of the handful Python itself registers
/// falls back to the latest draft there too, not just an exact 2020-12
/// match). Unlike [`orchestration_errors`]/[`profile_errors`],
/// *schema* here is never one of Circuitry's own bundled schemas --
/// it's a document author's own `schema:` block -- so there is no
/// fixed validator to cache, and no marker-instance filtering (a
/// prompt's decoded JSON value is plain `json.loads`-shaped data,
/// never a `Date`/`DateTime`/`Bytes`/non-string-key marker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptSchemaCheck {
    Valid,
    /// `jsonschema.ValidationError.message` text -- matched exactly
    /// against Python's own `jsonschema` output for the keyword
    /// families [`python_message::python_message`] covers (issue #498,
    /// tightened by PR #502), `oneOf`/`anyOf` included (`engine::render`'s own
    /// text, not the `jsonschema` crate's `Display` -- PR #502); the
    /// remaining gaps are narrower ones named in
    /// `DESIGN.md` §13. The `"Schema validation failed: "` prefix is
    /// the caller's, as it is in `core/prompt.py`.
    Invalid(String),
    /// The schema itself doesn't compile into a validator at all
    /// (`jsonschema.SchemaError`, which `_validate_schema`'s own
    /// `except jsonschema.ValidationError` never catches -- a
    /// different, non-retryable failure than an ordinary mismatch).
    SchemaError(String),
}

/// The dedicated validation thread [`validate_prompt_schema`] runs
/// [`validate_prompt_schema_impl`] on -- sized against a
/// deliberately pathological case, not a typical one: a single-hop-
/// per-level `$ref` chain just short of [`engine::MAX_RECURSION_DEPTH`]
/// (so neither [`engine::evaluate`] nor
/// [`engine::schema_is_fully_supported`] ever trips their own hop cap --
/// a schema exactly at the cap recurses far *less*, since the cap itself
/// cuts the walk off early) measured directly, on this same `opt-level =
/// 2` build (workspace `Cargo.toml`'s own dev-profile override), to need
/// a hair under 14 MiB of native stack on every target this has been
/// measured on (x86_64 and aarch64, debug and release alike). 4x that.
const VALIDATION_THREAD_STACK_BYTES: usize = 64 * 1024 * 1024;
/// [`engine::set_stack_guard`]'s own budget on the dedicated thread --
/// defense in depth, not the primary safety margin ([`VALIDATION_THREAD_
/// STACK_BYTES`]'s own 4x headroom already is): some slack held back
/// from the thread's own full stack size for whatever this function
/// calls into that isn't covered by the two recursive functions
/// [`engine::set_stack_guard`]'s budget actually bounds.
const VALIDATION_THREAD_STACK_GUARD_BYTES: usize = 56 * 1024 * 1024;
/// [`engine::set_stack_guard`]'s own budget on the rare fallback path, if
/// [`std::thread::Builder::spawn_scoped`] itself fails (platform thread
/// creation failure -- out of memory or address space, not anything this
/// crate's own schema/instance shapes can trigger): deliberately small
/// and conservative, since the calling thread's own remaining headroom
/// below *its* native limit is unknown here -- it could be the 2 MiB a
/// worker thread was given, already partway spent by this call's own
/// ancestors. A pathological document that would have been fine on the
/// dedicated thread can still report a clean, non-retryable RecursionError
/// on this path instead of its real verdict; that trade only happens
/// when thread creation itself is already failing.
const FALLBACK_STACK_GUARD_BYTES: usize = 1024 * 1024;

/// `jsonschema.validate(value, schema)`, draft auto-selected from
/// *schema*'s own `$schema` (defaulting to the latest draft) exactly
/// as Python's own `jsonschema.validate` does.
///
/// The engine ([`engine::evaluate`]/[`engine::best_match`]) is the
/// accept/reject authority, not just a text source, whenever
/// [`is_2020_12_or_unset`] and [`engine::schema_is_fully_supported`]
/// both hold -- and on that path, the `jsonschema` crate is never
/// built or consulted *at all* (issue #498's own
/// follow-up): the crate's own schema-compile step can
/// fail on a document the engine understands perfectly well (a `$ref`
/// an instance never actually reaches, lazily resolved exactly as
/// Python does; a YAML `maximum: .inf` instance
/// that round-trips through `serde_json::Value` as `null`), and
/// its own regex dialect is ECMA-262, not Python's (`DESIGN.md`
/// §13's own `pattern` section). The crate decides only when that gate
/// is false (an unsupported keyword -- `engine`'s own module docs name
/// exactly which ones -- or a pre-2020-12 draft), built from *schema*
/// as a `serde_json::Value` there, where every one of those gaps is
/// already an accepted, documented divergence (`DESIGN.md` §13).
///
/// Runs [`validate_prompt_schema_impl`] on a dedicated, scoped thread
/// with its own large stack (issue #498's own
/// follow-up: a `$ref` chain thousands of hops deep -- well under
/// [`engine::MAX_RECURSION_DEPTH`] -- overflowed the caller's own
/// ordinary thread stack, an immediate process abort with no state
/// written at all, in both debug and release builds, since this crate
/// builds at `opt-level = 2` in both). `electricity_value::Value` holds
/// no `Rc`/`RefCell` (confirmed directly against its own definition), so
/// `&Value` is `Sync` and this call's own `schema`/`instance` borrows
/// are safe to hand across the scope boundary unchanged; the only thing
/// crossing back is *schema*'s own return value, a plain `String`-based
/// enum with nothing that could reach back into the new thread's own
/// (reset-per-call, thread-local) state. If `spawn_scoped` itself fails
/// (platform thread creation failure), falls back to running inline on
/// the caller's own thread, under a conservative stack budget
/// ([`FALLBACK_STACK_GUARD_BYTES`]) rather than trusting
/// [`engine::MAX_RECURSION_DEPTH`]'s hop count alone against a stack of
/// unknown remaining size.
pub fn validate_prompt_schema(
    schema: &electricity_value::Value,
    instance: &electricity_value::Value,
) -> PromptSchemaCheck {
    std::thread::scope(|scope| {
        let spawned = std::thread::Builder::new()
            .stack_size(VALIDATION_THREAD_STACK_BYTES)
            .spawn_scoped(scope, move || {
                engine::set_stack_guard(VALIDATION_THREAD_STACK_GUARD_BYTES);
                validate_prompt_schema_impl(schema, instance)
            });
        match spawned {
            Ok(handle) => handle.join().unwrap(),
            Err(_) => {
                engine::set_stack_guard(FALLBACK_STACK_GUARD_BYTES);
                validate_prompt_schema_impl(schema, instance)
            }
        }
    })
}

/// Whether *schema* itself is a well-formed JSON Schema, with no instance
/// involved -- `jsonschema.validators.validator_for(schema).check_schema
/// (schema)`'s own structural check, the compile-time half of
/// [`validate_prompt_schema_impl`]'s own early branches (its `find_
/// invalid_pattern` call and the `jsonschema` crate's own `build` step,
/// on whichever of the fully-supported/crate-fallback branches applies),
/// with the instance evaluation that follows them left out: there is no
/// instance yet to evaluate against. `None` means *schema* is well formed;
/// `Some` carries the same text `jsonschema.SchemaError` would.
///
/// Used by the `cel` tool's own compile-time equivalent of `plugins/
/// cel.py::static_param_errors`'s `check_schema` call -- unlike
/// [`cel_schema_errors`], which never reports a malformed schema because
/// by the time a `cel` effect's own schema check runs, `cof check`
/// already refused one this function would reject.
pub fn schema_well_formedness_error(schema: &electricity_value::Value) -> Option<String> {
    std::thread::scope(|scope| {
        let spawned = std::thread::Builder::new()
            .stack_size(VALIDATION_THREAD_STACK_BYTES)
            .spawn_scoped(scope, move || {
                engine::set_stack_guard(VALIDATION_THREAD_STACK_GUARD_BYTES);
                schema_well_formedness_error_impl(schema)
            });
        match spawned {
            Ok(handle) => handle.join().unwrap(),
            Err(_) => {
                engine::set_stack_guard(FALLBACK_STACK_GUARD_BYTES);
                schema_well_formedness_error_impl(schema)
            }
        }
    })
}

fn schema_well_formedness_error_impl(schema: &electricity_value::Value) -> Option<String> {
    engine::take_recursion_exceeded();
    engine::take_python_exception();
    engine::clear_pattern_cache();
    engine::clear_fully_supported_cache();

    if let Some(message) = engine::multiple_of_well_formedness_error(schema) {
        return Some(message);
    }

    // Issue #778's own step 5: checked unconditionally, before the
    // fully-supported branch below -- an ordinary `$ref` chain this
    // engine fully understands never reaches this cap any other way,
    // since `engine::evaluate` resolves it lazily with no chain-length
    // limit of its own narrower than [`engine::MAX_RECURSION_DEPTH`].
    if engine::ref_chain_depth_exceeds_cap(schema, schema) {
        return Some(engine::ref_chain_error_message());
    }

    if let Some(message) = engine::outside_ref_error(schema) {
        return Some(message);
    }

    if let Some(message) = engine::find_invalid_pattern(schema) {
        return Some(message);
    }

    let fully_supported =
        is_2020_12_or_unset(schema) && engine::schema_is_fully_supported(schema, schema);
    let result = if engine::recursion_exceeded_peek() {
        None
    } else if fully_supported {
        let probe_json = schema_json_for_well_formedness_probe(schema);
        let probe_error = jsonschema::options()
            .should_validate_formats(false)
            .build(&probe_json)
            .err();
        match probe_error {
            Some(err)
                if !matches!(
                    err.kind,
                    jsonschema::error::ValidationErrorKind::Referencing(_)
                        | jsonschema::error::ValidationErrorKind::Format { .. }
                ) =>
            {
                Some(err.to_string())
            }
            _ => None,
        }
    } else {
        let schema_json = value_to_json(schema);
        jsonschema::options()
            .should_validate_formats(false)
            .build(&schema_json)
            .err()
            .map(|err| err.to_string())
    };

    if engine::take_recursion_exceeded() {
        return Some("maximum recursion depth exceeded while calling a Python object".to_string());
    }
    if let Some(message) = engine::take_python_exception() {
        return Some(message);
    }
    result
}

fn validate_prompt_schema_impl(
    schema: &electricity_value::Value,
    instance: &electricity_value::Value,
) -> PromptSchemaCheck {
    // Clear every thread-local left over from a prior call on this
    // thread -- none of these are return values, so each must be
    // reset before this call can trust what it reads back from them.
    // This always runs on the thread [`validate_prompt_schema`] just set
    // [`engine::set_stack_guard`]'s own budget on (the dedicated thread,
    // or the fallback inline path), never a thread some *earlier* call
    // left state on -- thread-locals are per thread, and this function
    // itself never changes which thread it runs on.
    engine::take_recursion_exceeded();
    engine::take_python_exception();
    engine::clear_pattern_cache();
    engine::clear_fully_supported_cache();

    // `jsonschema.validate`'s own `check_schema` step validates
    // *schema* against its draft's metaschema before anything else
    // happens at all, regardless of draft and regardless of whether
    // the schema is otherwise fully supported -- a Python-`re`-invalid
    // `pattern`/`patternProperties` key anywhere in the document is
    // always a `SchemaError`, never routed to crate authority (whose
    // own ECMA-262 regex engine can silently accept syntax Python's
    // own `re` rejects) and never a wrong accept (issue #498's own
    // follow-up).
    if let Some(message) = engine::find_invalid_pattern(schema) {
        return PromptSchemaCheck::SchemaError(message);
    }

    let fully_supported =
        is_2020_12_or_unset(schema) && engine::schema_is_fully_supported(schema, schema);
    let result = if engine::recursion_exceeded_peek() {
        // The support walk itself already hit its own hop
        // cap (`engine::MAX_RECURSION_DEPTH`) resolving *schema*'s own
        // `$ref` graph -- never because of a genuinely unsupported
        // keyword. Falling through to the crate branch below used to
        // hand it a schema already known to be this deep, and the
        // crate's own build step resolves a `$ref` eagerly (unlike this
        // module's own lazy resolution): on a long enough chain that
        // recursion cost more native stack than this module's own
        // (bounded) walk ever had to, reintroducing the same
        // stack-overflow risk one level down, in code this module can't
        // put a guard in. Short-circuit straight to the `take_
        // recursion_exceeded` check below instead; *result* here is
        // discarded either way once that check fires.
        PromptSchemaCheck::Valid
    } else if fully_supported {
        // The engine is the accept/reject authority whenever it fully
        // understands the schema, never the crate -- the crate's own
        // `serde_json::Value` can't even represent a `NaN`/`Infinity`
        // instance (or schema value), its regex classes are ECMA/
        // ASCII-narrower than Python's `re`, and (for non-2020-12
        // drafts only, which this branch never reaches) it validates
        // `format` by default where Python never does. The crate's own
        // *validator* is never built or consulted here at all -- but
        // `jsonschema.validate`'s own `check_schema` step (a malformed
        // schema, e.g. `{"type": 5}`, is a real, uncaught
        // `jsonschema.SchemaError` in Python too, regardless of draft)
        // still needs *some* stand-in, since `engine` itself never
        // validates schema *structure*, only instances against one
        // already assumed well-formed: the crate's own build step,
        // fed [`schema_json_for_well_formedness_probe`] rather than
        // [`value_to_json`] (so a schema-literal `Infinity`/`NaN`
        // doesn't trip the crate's own `{"type": "number"}` meta-schema
        // check the way `null` would), with its two
        // other known false positives, each ignored by its own `kind`
        // rather than by text: a `$ref` the crate resolves eagerly where
        // Python (and this engine) resolve lazily, only once an instance
        // actually reaches it (`Referencing`); and
        // the crate's own build-time meta-schema check that `pattern`'s
        // own value is a `format: "regex"` it accepts -- its own ECMA-262
        // regex engine, not Python's `re`, and `should_validate_formats
        // (false)` only suppresses *instance*-level format checks, never
        // this meta-schema one -- vetoing a pattern that's genuinely
        // Python-valid, e.g. `^a\Z` (`Format`). Safe to
        // ignore unconditionally on this branch: [`schema_is_fully_
        // supported`] (via `python_regex_is_valid`) already confirmed
        // every pattern in *schema* compiles under Python's own `re`
        // before this branch was ever reached.
        let probe_json = schema_json_for_well_formedness_probe(schema);
        let probe_error = jsonschema::options()
            .should_validate_formats(false)
            .build(&probe_json)
            .err();
        match probe_error {
            Some(err)
                if !matches!(
                    err.kind,
                    jsonschema::error::ValidationErrorKind::Referencing(_)
                        | jsonschema::error::ValidationErrorKind::Format { .. }
                ) =>
            {
                PromptSchemaCheck::SchemaError(err.to_string())
            }
            _ => {
                let mut violations = Vec::new();
                engine::evaluate(schema, instance, schema, &[], &[], &mut violations);
                match engine::best_match(&violations) {
                    None => PromptSchemaCheck::Valid,
                    Some(best) => PromptSchemaCheck::Invalid(engine::render(best)),
                }
            }
        }
    } else if engine::ref_chain_depth_exceeds_cap(schema, schema) {
        // Issue #507's own item 0: `fully_supported` above is `false`
        // because [`engine::schema_is_fully_supported`]'s own walk
        // returned early at the first crate-only keyword it saw --
        // never because it measured this schema's own `$ref` chain and
        // found it too deep ([`engine::recursion_exceeded_peek`] would
        // have caught that already, above). A long `$defs` chain
        // reachable only through a *later* sibling (never visited by
        // that short-circuiting walk) still overflows the crate's own
        // eager, far-more-stack-hungry `$ref` resolution once it's deep
        // enough -- a process abort with no state written at all, well
        // past [`engine::ref_chain_depth_exceeds_cap`]'s own cap, so
        // the crate is never even built on a schema already known to be
        // this deep (issue #778's own step 5: one shared message now,
        // replacing the Python `RecursionError` text this used to
        // reproduce).
        PromptSchemaCheck::SchemaError(engine::ref_chain_error_message())
    } else {
        // The crate decides -- an unsupported keyword, or a pre-2020-12
        // draft (`DESIGN.md` §13 names both as accepted, narrower gaps
        // than trusting an engine that doesn't fully understand the
        // schema at hand not to silently say "valid" instead). The
        // schema's own well-formedness (`jsonschema.SchemaError`) is
        // checked here too -- `engine` never validates schema
        // *structure* itself (e.g. a non-string/array `"type"`), only
        // instances against one already assumed well-formed, and this
        // branch is the only one that ever builds the crate's own
        // validator at all now.
        let schema_json = value_to_json(schema);
        let crate_validator = jsonschema::options()
            .should_validate_formats(false)
            .build(&schema_json);
        match crate_validator {
            Err(err) => PromptSchemaCheck::SchemaError(err.to_string()),
            Ok(validator) => {
                // Text comes from the crate's own errors exclusively
                // here, never a second opinion from `engine::evaluate`
                // -- the schema has an unsupported keyword
                // *somewhere*, so the engine's own violation list
                // (built only from the keywords it does understand)
                // can disagree with the crate's own `best_match` on
                // *which* violation is most relevant, or miss the real
                // one entirely (e.g. `unevaluatedProperties`, which the
                // engine never implements at all).
                let instance_json = value_to_json(instance);
                if validator.is_valid(&instance_json) {
                    PromptSchemaCheck::Valid
                } else {
                    match python_message::best_match(validator.iter_errors(&instance_json)) {
                        None => PromptSchemaCheck::Valid,
                        Some(err) => {
                            // `core/prompt.py::_validate_schema`'s own
                            // `f"Schema validation failed: {e.message}"`
                            // always uses `jsonschema`'s raw `.message`
                            // -- the `repr(instance) -> "value"`
                            // substitution belongs to a different
                            // caller entirely (`core.document_check.
                            // _describe_schema_error`, [`orchestration_
                            // errors`]/[`profile_errors`]'s own
                            // compile-time convention), never this one
                            // (follow-up).
                            let message = python_message::python_message(&err, &schema_json)
                                .unwrap_or_else(|| err.to_string());
                            PromptSchemaCheck::Invalid(message)
                        }
                    }
                }
            }
        }
    };

    // N6 (follow-up): a self-referencing `$ref` recurses
    // forever in both `schema_is_fully_supported` and `evaluate` --
    // caught by real cycle detection rather than a stack overflow, but
    // still not a real verdict, so whatever `result` above computed
    // (likely nonsense, built from a truncated walk) is discarded in
    // favour of the same shape a real, uncaught Python `RecursionError`
    // reaches `core/prompt.py` as: a generic, non-retryable failure,
    // never `schema_invalid`. `multipleOf`
    // against a `NaN`/`Infinity` instance with a `float` divisor is the
    // same shape, with that exception's own text instead.
    if engine::take_recursion_exceeded() {
        return PromptSchemaCheck::SchemaError(
            "maximum recursion depth exceeded while calling a Python object".to_string(),
        );
    }
    if let Some(message) = engine::take_python_exception() {
        return PromptSchemaCheck::SchemaError(message);
    }
    result
}

/// How many mismatches [`cel_schema_errors`] quotes before summarising the
/// rest -- `plugins/cel.py`'s own `_MAX_QUOTED_ERRORS`.
const CEL_SCHEMA_ERROR_CAP: usize = 5;

/// [`cel_schema_errors`]'s/[`result_schema_errors`]'s own result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaErrorList {
    Valid,
    /// Already formatted and ordered exactly like `plugins/cel.py::
    /// schema_errors`'s own return value (shared by `plugins/agent.py::
    /// _read_result`, whose own list comprehension and cap are the same
    /// shape with a different cap) -- each entry `"{path}: {message}"`,
    /// sorted by instance path, with a trailing `"... and N more"` summary
    /// once there are more entries than the caller's own cap.
    Invalid(Vec<String>),
    SchemaError(String),
}

/// Every way *instance* does not match *schema*, in `plugins/cel.py::
/// schema_errors`'s own words and order -- the `cel` tool's own schema
/// check (issue #723): `f"{'/'.join(str(part) for part in error.
/// absolute_path) or '(root)'}: {error.message}"`, for every error
/// `jsonschema.iter_errors` yields (not just the single best match
/// [`validate_prompt_schema`] picks), sorted by `list(error.absolute_path)`
/// and capped at [`CEL_SCHEMA_ERROR_CAP`].
///
/// Also reports [`SchemaErrorList::SchemaError`] for *schema* itself being
/// malformed, the same two checks [`schema_well_formedness_error`] makes
/// (`find_invalid_pattern`, then the well-formedness probe on the
/// fully-supported path) -- in practice a `cel` effect's own `schema:`
/// has already passed `build_cel_params`'s own compile-time call to that
/// function (`cof check`'s equivalent of `jsonschema.validators.
/// validator_for(schema).check_schema(schema)`, `plugins/cel.py::
/// static_param_errors`), so this runtime path rarely finds one, but it
/// is not assumed unreachable. A pathological `$ref` chain is still a
/// genuine runtime concern regardless (`validate_prompt_schema`'s own
/// doc comment), so this still runs on the same dedicated, large-stack
/// thread that guards against it.
pub fn cel_schema_errors(
    schema: &electricity_value::Value,
    instance: &electricity_value::Value,
) -> SchemaErrorList {
    schema_errors(schema, instance, CEL_SCHEMA_ERROR_CAP)
}

/// How many mismatches [`result_schema_errors`] quotes before summarising
/// the rest -- `plugins/agent.py`'s own `_MAX_QUOTED_ERRORS`.
const RESULT_SCHEMA_ERROR_CAP: usize = 20;

/// An `agent` effect's own `result_schema` check (issue #720):
/// `plugins/agent.py::_read_result`'s own `jsonschema.iter_errors` list,
/// in the same words, order and cap-then-summarise shape
/// [`cel_schema_errors`] already gives the `cel` tool's `schema:` check,
/// just with `plugins/agent.py`'s own, wider cap
/// ([`RESULT_SCHEMA_ERROR_CAP`], 20 rather than 5).
pub fn result_schema_errors(
    schema: &electricity_value::Value,
    instance: &electricity_value::Value,
) -> SchemaErrorList {
    schema_errors(schema, instance, RESULT_SCHEMA_ERROR_CAP)
}

fn schema_errors(
    schema: &electricity_value::Value,
    instance: &electricity_value::Value,
    cap: usize,
) -> SchemaErrorList {
    std::thread::scope(|scope| {
        let spawned = std::thread::Builder::new()
            .stack_size(VALIDATION_THREAD_STACK_BYTES)
            .spawn_scoped(scope, move || {
                engine::set_stack_guard(VALIDATION_THREAD_STACK_GUARD_BYTES);
                schema_errors_impl(schema, instance, cap)
            });
        match spawned {
            Ok(handle) => handle.join().unwrap(),
            Err(_) => {
                engine::set_stack_guard(FALLBACK_STACK_GUARD_BYTES);
                schema_errors_impl(schema, instance, cap)
            }
        }
    })
}

/// *path* in `plugins/cel.py::schema_errors`'s own words:
/// `'/'.join(str(part) for part in error.absolute_path) or '(root)'`.
fn cel_path_string(path: &[engine::PathSegment]) -> String {
    if path.is_empty() {
        return "(root)".to_string();
    }
    path.iter()
        .map(|segment| match segment {
            engine::PathSegment::Key(s) => s.clone(),
            engine::PathSegment::Index(i) => i.to_string(),
            engine::PathSegment::NonStringKey(v) => v.py_str(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The crate-fallback path's own instance path, as [`engine::PathSegment`]s
/// -- parsed back out of the `jsonschema` crate's escaped JSON-pointer
/// text so [`engine::compare_paths`]/[`cel_path_string`] can treat both
/// branches below identically. A purely-numeric segment becomes an
/// [`engine::PathSegment::Index`] (an array position, the only way the
/// crate's own `Location` ever produces one) -- the one case this can
/// disagree with Python's own `error.path`, which carries a real `int`
/// instead of guessing from text, is a schema whose own `properties` key
/// is itself all-digits, never produced by this engine's own primary
/// (2020-12) path above, which builds its path from [`engine::PathSegment`]
/// directly rather than through this reconstruction at all.
fn cel_path_segments(pointer: &str) -> Vec<engine::PathSegment> {
    pointer_segments(pointer)
        .map(unescape_json_pointer_segment)
        .map(|segment| match segment.parse::<usize>() {
            Ok(index) if index.to_string() == segment => engine::PathSegment::Index(index),
            _ => engine::PathSegment::Key(segment),
        })
        .collect()
}

fn schema_errors_impl(
    schema: &electricity_value::Value,
    instance: &electricity_value::Value,
    cap: usize,
) -> SchemaErrorList {
    engine::take_recursion_exceeded();
    engine::take_python_exception();
    engine::clear_pattern_cache();
    engine::clear_fully_supported_cache();

    let mut messages: Vec<(Vec<engine::PathSegment>, String)> = Vec::new();
    let mut schema_error: Option<String> = engine::find_invalid_pattern(schema);

    let fully_supported = schema_error.is_none()
        && is_2020_12_or_unset(schema)
        && engine::schema_is_fully_supported(schema, schema);

    if schema_error.is_some() {
        // Handled uniformly below.
    } else if engine::recursion_exceeded_peek() {
        // Handled uniformly below by `take_recursion_exceeded`, matching
        // `validate_prompt_schema_impl`'s own short-circuit.
    } else if fully_supported {
        let probe_json = schema_json_for_well_formedness_probe(schema);
        let probe_error = jsonschema::options()
            .should_validate_formats(false)
            .build(&probe_json)
            .err();
        match probe_error {
            Some(err)
                if !matches!(
                    err.kind,
                    jsonschema::error::ValidationErrorKind::Referencing(_)
                        | jsonschema::error::ValidationErrorKind::Format { .. }
                ) =>
            {
                schema_error = Some(err.to_string());
            }
            _ => {
                let mut violations = Vec::new();
                engine::evaluate(schema, instance, schema, &[], &[], &mut violations);
                for violation in &violations {
                    messages.push((violation.path.clone(), engine::render(violation)));
                }
            }
        }
    } else if engine::ref_chain_depth_exceeds_cap(schema, schema) {
        schema_error = Some(engine::ref_chain_error_message());
    } else {
        let schema_json = value_to_json(schema);
        match jsonschema::options()
            .should_validate_formats(false)
            .build(&schema_json)
        {
            Err(err) => schema_error = Some(err.to_string()),
            Ok(validator) => {
                let instance_json = value_to_json(instance);
                for err in validator.iter_errors(&instance_json) {
                    let path = cel_path_segments(err.instance_path.as_str());
                    let message = python_message::python_message(&err, &schema_json)
                        .unwrap_or_else(|| err.to_string());
                    messages.push((path, message));
                }
            }
        }
    }

    if engine::take_recursion_exceeded() {
        return SchemaErrorList::SchemaError(
            "maximum recursion depth exceeded while calling a Python object".to_string(),
        );
    }
    if let Some(message) = engine::take_python_exception() {
        return SchemaErrorList::SchemaError(message);
    }
    if let Some(message) = schema_error {
        return SchemaErrorList::SchemaError(message);
    }

    if messages.is_empty() {
        return SchemaErrorList::Valid;
    }
    messages.sort_by(|a, b| engine::compare_paths(&a.0, &b.0));
    let total = messages.len();
    let mut rendered: Vec<String> = messages
        .into_iter()
        .take(cap)
        .map(|(path, message)| format!("{}: {}", cel_path_string(&path), message))
        .collect();
    if total > cap {
        rendered.push(format!("... and {} more", total - cap));
    }
    SchemaErrorList::Invalid(rendered)
}

/// The exact `$schema` URIs Python's own `jsonschema.validators._META_SCHEMAS`
/// registers (checked directly against jsonschema 4.26: every other draft's
/// own META_SCHEMA, Draft 2020-12's included, uses an `https://` URI; only
/// these five pre-2020-12 drafts are registered under `http://`, and
/// 2019-09/2020-12 have no registered `http://` alias at all) --
/// `validator_for`'s own lookup, not a prefix guess.
const KNOWN_OLDER_DRAFT_SCHEMAS: [&str; 5] = [
    "http://json-schema.org/draft-03/schema",
    "http://json-schema.org/draft-04/schema",
    "http://json-schema.org/draft-06/schema",
    "http://json-schema.org/draft-07/schema",
    "https://json-schema.org/draft/2019-09/schema",
];

/// Whether *schema*'s own `$schema` should be treated as Draft 2020-12 --
/// [`validate_prompt_schema`]'s own engine-authority gate never applies to
/// any other draft (`DESIGN.md` §13: a draft ≤7 schema stays under crate
/// authority unconditionally, `ignore_ref_siblings` quirk and all).
///
/// Mirrors Python's own `jsonschema.validators.validator_for` exactly, not
/// a `starts_with` guess (issue #498's own follow-up):
/// `$schema` absent, *or* present but not an exact match for one of
/// [`KNOWN_OLDER_DRAFT_SCHEMAS`] (an unversioned/garbage/unrecognized URI,
/// or `http://`'s own 2020-12 URI -- 2020-12 only ever registers under
/// `https://`) *all* fall back to the latest draft (2020-12) in Python
/// too, with a warning but never an error -- `validator_for`'s own
/// `default is _UNSET` branch. Only an *exact* match for one of the five
/// recognized older drafts routes to crate authority instead.
/// `URIDict.normalize`'s own `urlsplit(uri).geturl()` strips a bare
/// trailing `#` (an empty fragment) but nothing else (confirmed directly)
/// -- real `$schema` values never carry a query string or a non-empty
/// fragment, so that's the only normalization this needs.
fn is_2020_12_or_unset(schema: &electricity_value::Value) -> bool {
    let Some(declared) = schema
        .as_dict()
        .and_then(|d| d.get(&electricity_value::Value::Str("$schema".to_string())))
    else {
        return true;
    };
    let Some(uri) = declared.as_str() else {
        return true;
    };
    let normalized = uri.strip_suffix('#').unwrap_or(uri);
    !KNOWN_OLDER_DRAFT_SCHEMAS.contains(&normalized)
}

/// The inverse of [`value_to_json`] -- every ordinary JSON shape
/// (`null`/`bool`/number/string/array/object), order-preserving. Public
/// only for `validate_prompt_schema`'s own corpus-replay test
/// (`tests/prompt_schema_corpus.rs`), which has no other way to turn a
/// corpus case's `serde_json`-parsed schema/instance into the
/// `electricity_value::Value` the function under test now takes --
/// not meant as a general-purpose JSON bridge for any other caller.
pub fn value_from_json(json: &serde_json::Value) -> electricity_value::Value {
    python_message::json_to_value(json)
}

/// The inverse of `electricity-compiler::schema_instance::to_schema_instance`
/// -- a prompt's decoded JSON value and its own author-written `schema:`
/// are both plain `json.loads`-shaped data (never a
/// `Date`/`DateTime`/`Bytes`/non-string-key marker, per this module's own
/// top doc comment), so this never needs that function's own marker
/// handling, only the plain scalar/container cases.
fn value_to_json(value: &electricity_value::Value) -> Value {
    value_to_json_inner(value, false, false)
}

/// [`validate_prompt_schema`]'s own engine-authority well-formedness
/// probe needs a schema turned into JSON too -- but unlike
/// an *instance*'s own `NaN`/`Infinity` (genuinely absent from JSON,
/// correctly `null`), a *schema literal* using one (`maximum: .inf`) is
/// never actually serialized at all on this path -- the engine decides
/// accept/reject directly from the original `Value`, `Infinity` included
/// -- so turning it into `null` here would only ever trip the crate's
/// own meta-schema check (`"maximum": {"type": "number"}`) on a schema
/// Python itself accepts just fine. A harmless,
/// sign-preserving finite stand-in keeps that check meaningful for
/// everything else (`{"type": 5}`, still genuinely malformed) without
/// that false positive -- `multipleOf`'s own meta-schema entry
/// (`{"type": "number", "exclusiveMinimum": 0}`) additionally needs
/// the stand-in's *sign* preserved, never flattened to a single `0`
/// (issue #507's own item 3): `NaN <= 0` and `Infinity <=
/// 0` are both `False` in Python, so a schema-literal `multipleOf:
/// NaN`/`multipleOf: Infinity` passes that `exclusiveMinimum` check
/// there (`NaN`/`Infinity` never violate *any* one-sided numeric bound
/// in Python, being incomparable) -- `0` itself is the one stand-in
/// that would wrongly fail it (`0 <= 0` is `True`). Only a genuinely
/// negative `multipleOf` (`-Infinity` included) fails that check in
/// Python too.
///
/// A `"$ref"` key whose own value is a string is also dropped (never a
/// `null`/absent sibling set, and never a `"$ref"` key whose value isn't
/// a string -- that shape is a property or `$defs` entry *named* `$ref`,
/// not the keyword, and must still reach the probe) rather than handed to
/// it as-is: the probe only ever runs once
/// [`engine::schema_is_fully_supported`] has already confirmed every
/// string-valued `"$ref"` in *schema* is this engine's own supported
/// same-document-pointer shape, lazily resolved exactly as Python
/// resolves it -- the crate's own build step resolves a `$ref` *eagerly*
/// instead (`DESIGN.md` §13), so a reference into a subschema this
/// engine will only ever reach, lazily, through [`engine::evaluate`]'s
/// own instance-driven walk (a key no schema-structure walk, Python's
/// own `check_schema` included, recognizes as housing a subschema at
/// all -- confirmed directly) used to fail the *build* outright on a
/// type error [`engine::evaluate`] itself already reports correctly,
/// lazily, once an instance actually reaches it.
fn schema_json_for_well_formedness_probe(schema: &electricity_value::Value) -> Value {
    value_to_json_inner(schema, true, true)
}

fn value_to_json_inner(
    value: &electricity_value::Value,
    non_finite_as_zero: bool,
    strip_ref: bool,
) -> Value {
    use electricity_value::{IntValue, Value as EValue};
    match value {
        EValue::None => Value::Null,
        EValue::Bool(b) => Value::Bool(*b),
        EValue::Int(IntValue::Small(n)) => Value::Number((*n).into()),
        // `electricity-compiler::schema_instance::int_to_json_number`'s own
        // clamp: the `jsonschema` crate's `minimum`/`maximum`/`type:
        // integer` keywords call `.expect("Always valid")` on this
        // `Number`'s own `as_f64()`, which is `None` for a magnitude past
        // `f64`'s own range -- panicking inside the crate rather than
        // returning an error. Clamped to the same side of the range the
        // real value is on (still a real JSON number, so `type: integer`
        // keeps accepting it, as Python's own unbounded `int` does).
        EValue::Int(IntValue::Big(n)) => {
            let digits = n.to_string();
            match digits.parse::<Number>() {
                Ok(number) if number.as_f64().is_some() => Value::Number(number),
                _ => Value::Number(if digits.starts_with('-') {
                    Number::from(i64::MIN)
                } else {
                    Number::from(u64::MAX)
                }),
            }
        }
        EValue::Float(f) if f.is_finite() => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        // `NaN` is treated as positive here (never negative): Python
        // never treats it as violating a one-sided bound either way, so
        // the stand-in only needs to land on the same side of `0` as
        // every other case this probe must get right (`multipleOf`'s
        // own `exclusiveMinimum: 0`, see this function's own doc
        // comment) -- `1`/`-1`, never a single `0` for every non-finite
        // value regardless of sign.
        EValue::Float(f) if non_finite_as_zero => {
            Value::Number(if !f.is_nan() && f.is_sign_negative() {
                (-1).into()
            } else {
                1.into()
            })
        }
        EValue::Float(_) => Value::Null,
        EValue::Str(s) => Value::String(s.clone()),
        EValue::Bytes(_) => Value::Null,
        // Never real here (a decoded JSON reply and a document author's
        // own `schema:` are both plain `json.loads`-shaped data, per this
        // module's own top doc comment) -- kept only so this match stays
        // exhaustive against `Value`'s own full variant set.
        EValue::Date(_) | EValue::DateTime(_, _) => Value::Null,
        EValue::List(items) => Value::Array(
            items
                .iter()
                .map(|v| value_to_json_inner(v, non_finite_as_zero, strip_ref))
                .collect(),
        ),
        EValue::Dict(dict) => {
            let mut map = Map::new();
            for (k, v) in dict.iter() {
                let Some(key_str) = k.as_str() else {
                    let key = k.py_str();
                    map.insert(key, value_to_json_inner(v, non_finite_as_zero, strip_ref));
                    continue;
                };
                if strip_ref && key_str == "$ref" && matches!(v, EValue::Str(_)) {
                    continue;
                }
                map.insert(
                    key_str.to_string(),
                    value_to_json_inner(v, non_finite_as_zero, strip_ref),
                );
            }
            Value::Object(map)
        }
    }
}

/// `core.document_check._describe_schema_error`'s `repr(err.instance)` ->
/// `"value"` substitution: when the failing instance is an object or array
/// and `message` starts with that instance rendered as JSON (`jsonschema`
/// 0.26's `Display` impl for `type`/`enum`/`anyOf`/`oneOf` messages starts
/// exactly this way -- `error.rs` in that crate), replace the rendering
/// with `"value"` so the path (already named by `location`) isn't repeated
/// as a dump of the whole failing object, matching Python's own rule for
/// when it drops `repr(err.instance)` the same way.
fn substitute_value_prefix(instance: &Value, message: String) -> String {
    if !matches!(instance, Value::Object(_) | Value::Array(_)) {
        return message;
    }
    let rendered = instance.to_string();
    match message.strip_prefix(rendered.as_str()) {
        Some(rest) => format!("value{rest}"),
        None => message,
    }
}

/// `core.document_check._describe_schema_error`'s location: Python
/// `jsonschema`'s own `json_path` (`jsonschema.exceptions._Error.json_path`)
/// with its leading `$` and (if present) the next `.` stripped, or
/// `"top level"` for the document root.
fn orchestration_location(document: &Value, instance_pointer: &str) -> String {
    let path = json_path_from_pointer(document, instance_pointer);
    let after_dollar = &path[1..]; // json_path_from_pointer always starts with "$".
    let after_dot = after_dollar.strip_prefix('.').unwrap_or(after_dollar);
    if after_dot.is_empty() {
        "top level".to_string()
    } else {
        after_dot.to_string()
    }
}

/// `cli.profiles._validate_profile_schema`'s location: raw path segments
/// joined with `/`, or `"<root>"` for the document root. Each segment is
/// `str(p)`, not `repr(p)` (`"/".join(str(p) for p in e.path)`) -- for
/// every marker type but a date/datetime the two forms are identical
/// (`int`/`bool`/`float`/`None`/`bytes` all have `str() == repr()` in
/// CPython), so [`decode_non_string_key_segment`] only has real work to
/// do for one.
fn profile_location(instance_pointer: &str) -> String {
    let segments: Vec<String> = pointer_segments(instance_pointer)
        .map(unescape_json_pointer_segment)
        .map(|segment| decode_non_string_key_segment(&segment))
        .collect();
    if segments.is_empty() {
        "<root>".to_string()
    } else {
        segments.join("/")
    }
}

/// `str(p)` for a profile location path segment: unchanged for an
/// ordinary string segment or a [`non_string_key_marker`] whose own
/// `repr()` text already equals its `str()` (every marker type but a
/// date/datetime); for a `datetime.date(...)`/`datetime.datetime(...)`
/// marker, the equivalent `str()` rendering, parsed back out of the
/// fixed shape `electricity-compiler`'s own `schema_instance.rs` always
/// produces for one -- see [`python_str_of_marker_repr`]'s own doc
/// comment for the one residual gap (an aware `datetime.datetime`).
fn decode_non_string_key_segment(segment: &str) -> String {
    match segment.strip_prefix(NON_STRING_KEY_PREFIX) {
        Some(repr_text) => python_str_of_marker_repr(repr_text),
        None => segment.to_string(),
    }
}

/// Python's `str(key)` for a non-string `Dict` key the schema instance
/// encodes as [`NON_STRING_KEY_PREFIX`] plus the key's own `repr()` text
/// -- `cli.profiles`' own location format joins `str(p)` for each
/// `jsonschema` error path segment, not `repr(p)`. A `datetime.date`'s
/// `repr()` (`"datetime.date(2024, 1, 1)"`) and `str()` (`"2024-01-01"`)
/// differ, so this parses the fixed, deterministic repr shape back into
/// the `str()` form directly, without needing the original value (the
/// marker's own repr text is all this crate has by the time a location
/// is rendered).
///
/// An aware `datetime.datetime` (one whose repr carries a trailing
/// `tzinfo=...`) *is* reachable here: `effects` validates with
/// `additionalProperties` over arbitrary keys, so `effects: {<aware
/// datetime>: {}}` fails `minProperties` at a key segment. Its `str()`
/// adds the `tzinfo`'s own UTC-offset suffix (`±HH:MM[:SS]`), computed
/// by [`tzinfo_offset_seconds`] and [`iso_offset`] below.
fn python_str_of_marker_repr(repr_text: &str) -> String {
    if let Some(args) = repr_text
        .strip_prefix("datetime.date(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts = parse_decimal_args(args);
        if let [y, m, d] = parts.as_slice() {
            return format!("{y:04}-{m:02}-{d:02}");
        }
    }
    if let Some(args) = repr_text
        .strip_prefix("datetime.datetime(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        // The `tzinfo=...` keyword argument, when present, is always
        // the repr's last component (`datetime_repr`'s own
        // construction), so splitting on its literal `, tzinfo=`
        // marker -- rather than a naive comma split, which would also
        // split the timedelta's own nested `days=`/`seconds=` args --
        // cleanly separates the positional fields from it.
        let (positional, tzinfo) = match args.find(", tzinfo=") {
            Some(idx) => (&args[..idx], Some(&args[idx + ", tzinfo=".len()..])),
            None => (args, None),
        };
        let parts = parse_decimal_args(positional);
        if parts.len() >= 3 {
            let (y, m, d) = (parts[0], parts[1], parts[2]);
            let h = parts.get(3).copied().unwrap_or(0);
            let mi = parts.get(4).copied().unwrap_or(0);
            let s = parts.get(5).copied().unwrap_or(0);
            let us = parts.get(6).copied().unwrap_or(0);
            let mut rendered = if us == 0 {
                format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}")
            } else {
                format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{us:06}")
            };
            if let Some(tzinfo_repr) = tzinfo {
                if let Some(total_seconds) = tzinfo_offset_seconds(tzinfo_repr) {
                    rendered.push_str(&iso_offset(total_seconds));
                }
            }
            return rendered;
        }
    }
    repr_text.to_string()
}

/// Python's `_format_offset` (`±HH:MM[:SS]`): ported locally from
/// `electricity_value::datetime_repr`'s own private `iso_offset` (that
/// module isn't `pub`, and this crate doesn't depend on
/// `electricity-value` for its own sake), for the one caller above that
/// renders an aware `datetime.datetime` marker's `str()` form.
fn iso_offset(total_seconds: i64) -> String {
    let sign = if total_seconds < 0 { '-' } else { '+' };
    let abs = total_seconds.unsigned_abs();
    let (hh, mm, ss) = (abs / 3600, (abs % 3600) / 60, abs % 60);
    if ss == 0 {
        format!("{sign}{hh:02}:{mm:02}")
    } else {
        format!("{sign}{hh:02}:{mm:02}:{ss:02}")
    }
}

/// The UTC-offset total seconds a `tzinfo=...` repr argument encodes:
/// `datetime.timezone.utc` is zero; `datetime.timezone(datetime.
/// timedelta(...))` sums its `days=`/`seconds=` keyword arguments (the
/// only two `electricity_value::datetime_repr::timezone_repr`/
/// `timedelta_repr` ever emit for a whole-second UTC offset -- never
/// `microseconds=`, and never both omitted at once).
fn tzinfo_offset_seconds(tzinfo_repr: &str) -> Option<i64> {
    if tzinfo_repr == "datetime.timezone.utc" {
        return Some(0);
    }
    let args = tzinfo_repr
        .strip_prefix("datetime.timezone(datetime.timedelta(")
        .and_then(|rest| rest.strip_suffix("))"))?;
    let mut days = 0i64;
    let mut seconds = 0i64;
    for part in args.split(',') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("days=") {
            days = v.parse().ok()?;
        } else if let Some(v) = part.strip_prefix("seconds=") {
            seconds = v.parse().ok()?;
        }
    }
    Some(days * 86_400 + seconds)
}

/// Every comma-separated argument in a `datetime.date(...)`/`datetime.
/// datetime(...)` repr's parenthesized body, parsed as a plain decimal
/// integer -- `None` (dropped) for anything that isn't one, so a
/// `tzinfo=...` trailing keyword argument (never reached here; callers
/// check for it first) wouldn't corrupt the positional list either way.
fn parse_decimal_args(args: &str) -> Vec<i64> {
    args.split(',')
        .filter_map(|part| part.trim().parse::<i64>().ok())
        .collect()
}

/// JSON Pointer segments, root (`""`) yielding none: `split('/')` always
/// produces a leading empty element (the pointer starts with `/` whenever
/// it is not the empty root string), so skipping it is unconditional.
fn pointer_segments(pointer: &str) -> impl Iterator<Item = &str> {
    pointer.split('/').skip(1)
}

/// Python `jsonschema`'s own `json_path` property
/// (`jsonschema.exceptions._Error.json_path`): `$`, then for every path
/// segment, `[N]` for an array index, `.name` for a property name matching
/// `^[a-zA-Z][a-zA-Z0-9_]*$`, or `['name']` (backslash/quote-escaped)
/// otherwise.
///
/// The Rust `jsonschema` crate only exposes the already-rendered JSON
/// Pointer (`/seg/0/...`), which loses whether a numeric-looking segment
/// was originally an array index or a digit-string *property* key (both
/// render identically as pointer text) -- Circuitry's `interface.inputs`,
/// `interface.outputs` and `use.outputs` keys are free-form
/// (`additionalProperties`), so a key like `"1"` is a real, reachable
/// case, not a hypothetical one. `document` disambiguates: walked
/// alongside the pointer segments, a `Value::Array` node means the next
/// segment is an index, a `Value::Object` node means it's a property name
/// (quoted like any other, regardless of whether it happens to look like a
/// number).
fn json_path_from_pointer(document: &Value, pointer: &str) -> String {
    let mut path = String::from("$");
    let mut node = document;
    for raw_segment in pointer_segments(pointer) {
        let segment = unescape_json_pointer_segment(raw_segment);
        let is_array_index = node.is_array();
        node = match node {
            Value::Array(items) => segment
                .parse::<usize>()
                .ok()
                .and_then(|i| items.get(i))
                .unwrap_or(&Value::Null),
            Value::Object(map) => map.get(segment.as_str()).unwrap_or(&Value::Null),
            _ => &Value::Null,
        };
        if is_array_index {
            path.push('[');
            path.push_str(&segment);
            path.push(']');
        } else if let Some(repr_text) = non_string_key_repr(&segment) {
            // Python's `json_path` checks `isinstance(elem, int)` before
            // the string-pattern branch -- true for `bool` too, a
            // subclass of `int` -- so a non-string `Dict` key that was an
            // `int`/`bool` renders the same bracket-without-quotes way an
            // array index does (`1:` -> `[1]`, `yes:` -> `[True]`), not
            // the quoted-string form below.
            path.push('[');
            path.push_str(&repr_text);
            path.push(']');
        } else if is_json_path_compatible_property(&segment) {
            path.push('.');
            path.push_str(&segment);
        } else {
            // Strips the marker prefix first, if any, so the fallback
            // for a non-int/bool non-string key (float, `None`, a
            // date/datetime, bytes -- where Python itself raises
            // `TypeError`, see `non_string_key_repr`'s own doc comment)
            // still quotes the key's own `repr()` text rather than the
            // marker's internal NUL-prefixed form.
            let display = segment
                .strip_prefix(NON_STRING_KEY_PREFIX)
                .unwrap_or(&segment);
            path.push_str("['");
            path.push_str(&display.replace('\\', "\\\\").replace('\'', "\\'"));
            path.push_str("']");
        }
    }
    path
}

/// RFC 6901 unescaping: `~1` then `~0`, in that order (a literal `~`
/// encodes as `~0`, so decoding `~0` first could turn an encoded `~1` that
/// followed a real `~` into a spurious `/`).
fn unescape_json_pointer_segment(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

/// `Some(repr_text)` iff *segment* is [`non_string_key_marker`]'s stand-in
/// for a `Dict` key that was an `int` or `bool` (Python's own `json_path`
/// checks `isinstance(elem, int)`, true for `bool` too, before its
/// string-pattern branch) -- `None` for a string key, or for one of the
/// other hashable-but-non-string/int/bool key types YAML can still
/// produce (a float, `None`, a date/datetime, bytes): Python's own
/// `json_path` raises `TypeError` for those (`elem.replace` on a
/// non-`str`), collapsing the whole structural check into one error
/// rather than this location's own -- a narrow, documented divergence
/// (`electricity-compiler`'s own module docs) this crate doesn't
/// reproduce; the caller instead gets this location's own best-effort
/// quoted-bracket rendering of the key's `repr()` text, non-empty and at
/// the right node, just not Python's own crash-shaped result.
fn non_string_key_repr(segment: &str) -> Option<String> {
    let repr_text = segment.strip_prefix(NON_STRING_KEY_PREFIX)?;
    let is_int_repr = {
        let digits = repr_text.strip_prefix('-').unwrap_or(repr_text);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    };
    if repr_text == "True" || repr_text == "False" || is_int_repr {
        Some(repr_text.to_string())
    } else {
        None
    }
}

/// `jsonschema.exceptions._JSON_PATH_COMPATIBLE_PROPERTY_PATTERN`:
/// `^[a-zA-Z][a-zA-Z0-9_]*$` (note: no leading underscore, unlike
/// Circuitry's own orchestration `NamePattern` -- this is Python
/// `jsonschema`'s own, unrelated pattern). Python `re`'s unescaped `$`
/// (used unanchored by `.match`, i.e. anywhere a prefix match succeeds)
/// also matches just before a single trailing `\n`, so a property key
/// ending in exactly one `\n` is still path-compatible on the Python side;
/// strip one before checking the rest, the same rule `align_pattern_with_python_re`
/// bakes into `pattern` validation itself.
fn is_json_path_compatible_property(segment: &str) -> bool {
    let trimmed = segment.strip_suffix('\n').unwrap_or(segment);
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod prompt_schema_tests {
    use super::{
        PromptSchemaCheck, engine, schema_well_formedness_error, validate_prompt_schema,
        value_from_json,
    };
    use serde_json::json;

    fn check(schema: serde_json::Value, instance: serde_json::Value) -> PromptSchemaCheck {
        validate_prompt_schema(&value_from_json(&schema), &value_from_json(&instance))
    }

    /// `serde_json::json!`/`value_from_json` can't carry a `NaN`/
    /// `Infinity` instance at all (`serde_json::Number` has no such
    /// value) -- tests that need one build the instance directly.
    fn check_float(schema: serde_json::Value, instance: f64) -> PromptSchemaCheck {
        validate_prompt_schema(
            &value_from_json(&schema),
            &electricity_value::Value::Float(instance),
        )
    }

    #[test]
    fn a_matching_instance_is_valid() {
        let schema = json!({"type": "object", "required": ["a"]});
        assert_eq!(check(schema, json!({"a": 1})), PromptSchemaCheck::Valid);
    }

    #[test]
    fn a_missing_required_property_is_invalid() {
        let schema = json!({"type": "object", "required": ["a"]});
        assert_eq!(
            check(schema, json!({})),
            PromptSchemaCheck::Invalid("'a' is a required property".to_string())
        );
    }

    #[test]
    fn a_type_mismatch_is_invalid() {
        let schema = json!({"type": "string"});
        assert_eq!(
            check(schema, json!(5)),
            PromptSchemaCheck::Invalid("5 is not of type 'string'".to_string())
        );
    }

    #[test]
    fn an_enum_mismatch_is_invalid() {
        let schema = json!({"enum": ["a", "b"]});
        assert_eq!(
            check(schema, json!("c")),
            PromptSchemaCheck::Invalid("'c' is not one of ['a', 'b']".to_string())
        );
    }

    #[test]
    fn additional_properties_false_rejects_an_extra_key() {
        let schema = json!({
            "type": "object",
            "properties": {"a": {}},
            "additionalProperties": false
        });
        assert_eq!(
            check(schema, json!({"a": 1, "extra": 2})),
            PromptSchemaCheck::Invalid(
                "Additional properties are not allowed ('extra' was unexpected)".to_string()
            )
        );
    }

    #[test]
    fn min_items_rejects_a_short_array() {
        let schema = json!({"type": "array", "minItems": 2});
        assert_eq!(
            check(schema, json!([1])),
            PromptSchemaCheck::Invalid("[1] is too short".to_string())
        );
    }

    #[test]
    fn draft7_schema_is_picked_from_its_own_schema_keyword() {
        // Draft 7 has no `$recursiveAnchor`/`unevaluatedProperties` --
        // picking the wrong draft for a schema this old can itself
        // change which keywords are even recognized. A plain
        // `required` failure is enough to prove the schema at least
        // compiled and ran under the declared draft.
        let schema = json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": "object",
            "required": ["a"]
        });
        assert_eq!(
            check(schema, json!({})),
            PromptSchemaCheck::Invalid("'a' is a required property".to_string())
        );
    }

    #[test]
    fn no_schema_keyword_defaults_to_the_latest_draft() {
        let schema = json!({"type": "object", "required": ["a"]});
        assert!(matches!(
            check(schema, json!({})),
            PromptSchemaCheck::Invalid(_)
        ));
    }

    #[test]
    fn an_unrecognized_schema_uri_defaults_to_the_latest_draft() {
        // Issue #498's own follow-up: Python's
        // own `validator_for` falls back to the latest draft for *any*
        // `$schema` it doesn't recognize verbatim (an unversioned/old
        // URI included), with a warning, never an error -- not a
        // `starts_with("https://.../2020-12/...")` guess. `NaN` only
        // validates under the engine's own 2020-12 authority (the
        // crate's `serde_json::Value` can't represent it at all).
        let schema = json!({"$schema": "http://json-schema.org/schema#", "type": "number"});
        assert_eq!(check_float(schema, f64::NAN), PromptSchemaCheck::Valid);
    }

    #[test]
    fn an_unknown_keyword_is_an_annotation_never_a_reason_to_fall_back() {
        // Issue #498's own follow-up: Python's
        // own `Draft202012Validator.VALIDATORS` dict has no `dependencies`
        // entry at all (a legacy Draft ≤7 keyword) and obviously no
        // `descripton` (a typo) -- both are silently ignored, never
        // routing the schema to crate authority (which, for
        // `dependencies`, would enforce Draft 7 semantics Python itself
        // never does on 2020-12).
        let schema = json!({"type": "object", "dependencies": {"a": ["b"]}, "descripton": "typo"});
        assert_eq!(check(schema, json!({"a": 1})), PromptSchemaCheck::Valid);
    }

    #[test]
    fn a_nested_id_changing_the_ref_base_routes_to_crate_authority() {
        // Issue #498's own follow-up: this
        // engine's own `resolve_ref` only ever resolves a `"#/..."`
        // pointer against the *document* root, never a nested `$id`
        // subtree's own base -- routed to the crate (which does resolve
        // it correctly) rather than silently picking the wrong `$defs.s`
        // (the outer `integer`, not the inner `string` `$id: http://e/a`
        // itself declares).
        let schema = json!({
            "properties": {
                "a": {
                    "$id": "http://e/a",
                    "$defs": {"s": {"type": "string"}},
                    "$ref": "#/$defs/s",
                }
            },
            "$defs": {"s": {"type": "integer"}},
        });
        assert_eq!(check(schema, json!({"a": "x"})), PromptSchemaCheck::Valid);
    }

    #[test]
    fn multiple_of_a_float_divisor_against_nan_is_a_generic_failure() {
        // Issue #498's own follow-up: Python's
        // own `_keywords.multipleOf` calls `int(instance / dB)` for a
        // `float` divisor -- `int(nan)` is an uncaught `ValueError`, not
        // an ordinary `ValidationError`, so `core/prompt.py` never adds
        // its usual "Schema validation failed: " prefix at all.
        let schema = json!({"multipleOf": 0.5});
        assert_eq!(
            check_float(schema, f64::NAN),
            PromptSchemaCheck::SchemaError("cannot convert float NaN to integer".to_string())
        );
    }

    #[test]
    fn multiple_of_a_float_divisor_against_infinity_is_a_generic_failure() {
        // The same case, the `OverflowError`-then-`Fraction` branch:
        // `int(inf)` raises `OverflowError`, caught only to retry via
        // `Fraction(inf)`, which raises its own, different, still-
        // uncaught `OverflowError` constructing a `Fraction` from an
        // infinite float at all.
        let schema = json!({"multipleOf": 0.5});
        assert_eq!(
            check_float(schema, f64::INFINITY),
            PromptSchemaCheck::SchemaError("cannot convert Infinity to integer ratio".to_string())
        );
    }

    #[test]
    fn additional_properties_pattern_filter_joins_pattern_properties_keys() {
        // Issue #498's own follow-up:
        // `_utils.find_additional_properties` is `"|".join(patternProperties)`,
        // one *joined* pattern -- an empty `patternProperties` dict (or
        // one whose only key is the empty string) joins to `""`, which
        // Python's own `if not patterns or ...` treats as "never matches
        // anything", not "matches everything" the way an empty pattern
        // normally would.
        let schema = json!({"patternProperties": {"": {}}, "additionalProperties": false});
        assert_eq!(
            check(schema, json!({"x": 1})),
            PromptSchemaCheck::Invalid("'x' does not match any of the regexes: ''".to_string())
        );
    }

    #[test]
    fn additional_properties_pattern_filter_applies_a_leading_inline_flag_to_the_whole_join() {
        // Likewise, a leading `(?i)` on the *first* joined
        // pattern scopes over the whole alternation, exactly as it would
        // in a hand-written `"(?i)^x|^y"` -- not just its own branch.
        let schema = json!({
            "patternProperties": {"(?i)^x": {}, "^y": {}},
            "additionalProperties": false,
        });
        assert_eq!(check(schema, json!({"Y": 1})), PromptSchemaCheck::Valid);
    }

    #[test]
    fn an_invalid_schema_is_a_schema_error_not_an_ordinary_mismatch() {
        // A `type` keyword with a non-string/array value doesn't
        // compile as a schema at all.
        let schema = json!({"type": 5});
        assert!(matches!(
            check(schema, json!("anything")),
            PromptSchemaCheck::SchemaError(_)
        ));
    }

    /// Issue #778's own step 5: `schema_well_formedness_error` (the
    /// compile-time check `electricity-compiler::compile_prompt` runs
    /// for a `prompt` effect's own `schema:`) catches a `$ref` chain
    /// past the cap even when the schema is otherwise fully supported
    /// (a plain `$defs`/`$ref` chain, no crate-only keyword) -- unlike
    /// `validate_prompt_schema` itself, whose own fully-supported path
    /// has no narrower limit than `engine::MAX_RECURSION_DEPTH`
    /// (`ref_chain_stack_safety.rs`'s own
    /// `a_1000_hop_ref_chain_is_accepted_on_a_2mib_caller_stack`): a
    /// document this long is refused before it ever compiles, so that
    /// wider limit never has to apply to it at all.
    #[test]
    fn well_formedness_error_catches_a_long_ref_chain_even_when_fully_supported() {
        let mut defs = serde_json::Map::new();
        for i in 0..1000usize {
            defs.insert(
                format!("L{i}"),
                json!({"$ref": format!("#/$defs/L{}", i + 1)}),
            );
        }
        defs.insert("L1000".to_string(), json!({"type": "string"}));
        let schema = value_from_json(&json!({"$defs": defs, "$ref": "#/$defs/L0"}));
        assert_eq!(
            schema_well_formedness_error(&schema),
            Some(engine::ref_chain_error_message())
        );
    }
}

#[cfg(test)]
mod cel_schema_errors_tests {
    use super::{SchemaErrorList, cel_schema_errors, value_from_json};
    use serde_json::json;

    fn check(schema: serde_json::Value, instance: serde_json::Value) -> SchemaErrorList {
        cel_schema_errors(&value_from_json(&schema), &value_from_json(&instance))
    }

    #[test]
    fn a_matching_instance_is_valid() {
        let schema = json!({"type": "object", "required": ["a"]});
        assert_eq!(check(schema, json!({"a": 1})), SchemaErrorList::Valid);
    }

    #[test]
    fn a_missing_required_property_names_the_root_path() {
        let schema = json!({"type": "object", "required": ["a"]});
        assert_eq!(
            check(schema, json!({})),
            SchemaErrorList::Invalid(vec!["(root): 'a' is a required property".to_string()])
        );
    }

    #[test]
    fn every_mismatch_is_named_sorted_by_path() {
        let schema = json!({
            "type": "object",
            "properties": {
                "a": {"type": "string"},
                "b": {"type": "string"}
            }
        });
        assert_eq!(
            check(schema, json!({"a": 1, "b": 2})),
            SchemaErrorList::Invalid(vec![
                "a: 1 is not of type 'string'".to_string(),
                "b: 2 is not of type 'string'".to_string(),
            ])
        );
    }

    #[test]
    fn an_array_index_is_a_bare_number_not_bracketed() {
        let schema = json!({"items": {"type": "string"}});
        assert_eq!(
            check(schema, json!(["ok", 1])),
            SchemaErrorList::Invalid(vec!["1: 1 is not of type 'string'".to_string()])
        );
    }

    #[test]
    fn more_than_the_cap_is_summarised() {
        let schema = json!({
            "type": "object",
            "properties": {
                "a": {"type": "string"},
                "b": {"type": "string"},
                "c": {"type": "string"},
                "d": {"type": "string"},
                "e": {"type": "string"},
                "f": {"type": "string"}
            }
        });
        let instance = json!({"a": 1, "b": 1, "c": 1, "d": 1, "e": 1, "f": 1});
        let SchemaErrorList::Invalid(errors) = check(schema, instance) else {
            panic!("expected Invalid");
        };
        assert_eq!(errors.len(), 6);
        assert_eq!(errors[5], "... and 1 more");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_platform::test_support::{assert_grows_at_most, computing_time};
    use serde_json::json;

    #[test]
    fn valid_minimal_orchestration_has_no_errors() {
        let doc = json!({"effects": []});
        assert_eq!(orchestration_errors(&value_from_json(&doc), &doc), vec![]);
    }

    #[test]
    fn a_real_object_carrying_the_marker_key_and_an_unrelated_second_key_is_not_a_marker() {
        // The marker key alone, or paired with
        // exactly `NON_JSON_SCALAR_NUMBER_LIKE`, is a marker -- any other
        // second key means it's a real document object that happens to
        // reuse the marker's own property name, not a stand-in.
        let real_object = json!({
            NON_JSON_SCALAR_MARKER: "x",
            "some_other_key": true,
        });
        assert_eq!(scalar_marker_number_like(&real_object), None);

        let marker_alone = json!({NON_JSON_SCALAR_MARKER: "x"});
        assert_eq!(scalar_marker_number_like(&marker_alone), Some(false));

        let number_like_marker =
            json!({NON_JSON_SCALAR_MARKER: "x", NON_JSON_SCALAR_NUMBER_LIKE: true});
        assert_eq!(scalar_marker_number_like(&number_like_marker), Some(true));
    }

    #[test]
    fn missing_required_effects_reports_top_level() {
        let doc = json!({});
        let errors = orchestration_errors(&value_from_json(&doc), &doc);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].location, "top level");
        assert!(!errors[0].message.is_empty());
    }

    #[test]
    fn nested_array_index_and_property_use_dotted_bracket_form() {
        let doc = json!({"effects": [{"type": "prompt", "name": "x", "prompt_type": 5}]});
        let errors = orchestration_errors(&value_from_json(&doc), &doc);
        assert!(
            errors
                .iter()
                .any(|e| e.location == "effects[0].prompt_type")
        );
    }

    #[test]
    fn property_name_needing_bracket_quoting() {
        let doc = json!({"weird key": 1, "it's": 1, "effects": [{"each": 1}]});
        assert_eq!(json_path_from_pointer(&doc, "/weird key"), "$['weird key']");
        assert_eq!(json_path_from_pointer(&doc, "/it's"), "$['it\\'s']");
        assert_eq!(
            json_path_from_pointer(&doc, "/effects/0/each"),
            "$.effects[0].each"
        );
        assert_eq!(json_path_from_pointer(&doc, ""), "$");
    }

    #[test]
    fn digit_string_property_key_is_bracket_quoted_not_an_array_index() {
        let doc = json!({"interface": {"inputs": {"1": {"type": 5}}}, "effects": []});
        let errors = orchestration_errors(&value_from_json(&doc), &doc);
        assert!(
            errors
                .iter()
                .any(|e| e.location == "interface.inputs['1'].type"),
            "{errors:?}"
        );
    }

    /// `effects[2]` before `effects[10]` -- comparing the rendered
    /// location as one string instead would put `effects[10]` first.
    #[test]
    fn array_indices_sort_numerically_not_as_text() {
        let good = json!({"type": "tool", "name": "t", "provider": "json", "params": {}});
        let bad = json!({"type": "loop", "each": {"in": "x"}, "body": []});
        let mut effects = vec![good; 11];
        effects[2] = bad.clone();
        effects[10] = bad;
        let doc = json!({"effects": effects});
        let errors = orchestration_errors(&value_from_json(&doc), &doc);
        let locations: Vec<&str> = errors.iter().map(|e| e.location.as_str()).collect();
        assert_eq!(
            locations,
            vec!["effects[2].body", "effects[10].body"],
            "{errors:?}"
        );
    }

    /// Every violation *schema* has against *instance* under draft 7,
    /// sorted by `render`'s own message text alone -- enough to put
    /// these tests' own fixed, known violation sets in a deterministic
    /// order (none of them ties on message text); unrelated to
    /// [`orchestration_errors_engine`]'s own `(location, message)` sort.
    fn draft7_messages(
        schema: &electricity_value::Value,
        instance: &electricity_value::Value,
    ) -> Vec<String> {
        let mut violations = Vec::new();
        engine::with_draft7_mode(|| {
            assert!(
                engine::schema_is_fully_supported(schema, schema),
                "test schema must be one this engine's own gate accepts"
            );
            engine::evaluate(schema, instance, schema, &[], &[], &mut violations);
            let mut rendered: Vec<String> = violations.iter().map(engine::render).collect();
            rendered.sort();
            rendered
        })
    }

    #[test]
    fn draft7_tuple_items_validates_each_slot_against_its_own_schema() {
        // Verified directly against `jsonschema.Draft7Validator`:
        // `{'items': [{'type': 'string'}, {'type': 'number'}]}` against
        // `['x', 'y']` gives exactly `"'y' is not of type 'number'"`.
        let schema = json!({"items": [{"type": "string"}, {"type": "number"}]});
        let instance = json!(["x", "y"]);
        assert_eq!(
            draft7_messages(&value_from_json(&schema), &value_from_json(&instance)),
            vec!["'y' is not of type 'number'".to_string()]
        );
    }

    #[test]
    fn draft7_additional_items_false_reports_the_extras_once() {
        // Verified: `{'items': [{'type': 'string'}], 'additionalItems':
        // False}` against `['x', 1, 2]` gives exactly one error, `"Additional
        // items are not allowed (1, 2 were unexpected)"`.
        let schema = json!({"items": [{"type": "string"}], "additionalItems": false});
        let instance = json!(["x", 1, 2]);
        assert_eq!(
            draft7_messages(&value_from_json(&schema), &value_from_json(&instance)),
            vec!["Additional items are not allowed (1, 2 were unexpected)".to_string()]
        );
    }

    #[test]
    fn draft7_additional_items_schema_validates_the_rest() {
        // Verified: `{'items': [{'type': 'string'}], 'additionalItems':
        // {'type': 'number'}}` against `['x', 'bad']` gives exactly
        // `"'bad' is not of type 'number'"`.
        let schema = json!({"items": [{"type": "string"}], "additionalItems": {"type": "number"}});
        let instance = json!(["x", "bad"]);
        assert_eq!(
            draft7_messages(&value_from_json(&schema), &value_from_json(&instance)),
            vec!["'bad' is not of type 'number'".to_string()]
        );
    }

    #[test]
    fn draft7_ref_siblings_are_ignored_definitions_resolve() {
        // Verified: `{'definitions': {'thing': {'type': 'string'}}, '$ref':
        // '#/definitions/thing', 'type': 'number'}` against `'hi'` gives NO
        // errors at all -- `$ref`'s own sibling `type: number` is never
        // consulted under draft 7 (2020-12 would apply both).
        let schema = json!({
            "definitions": {"thing": {"type": "string"}},
            "$ref": "#/definitions/thing",
            "type": "number"
        });
        let instance = json!("hi");
        assert_eq!(
            draft7_messages(&value_from_json(&schema), &value_from_json(&instance)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn draft7_dependencies_property_form_reports_the_missing_one() {
        // Verified: `{'dependencies': {'a': ['b']}}` against `{'a': 1}`
        // gives exactly `"'b' is a dependency of 'a'"`.
        let schema = json!({"dependencies": {"a": ["b"]}});
        let instance = json!({"a": 1});
        assert_eq!(
            draft7_messages(&value_from_json(&schema), &value_from_json(&instance)),
            vec!["'b' is a dependency of 'a'".to_string()]
        );
    }

    #[test]
    fn draft7_dependencies_schema_form_descends_into_the_dependency() {
        // Verified: `{'dependencies': {'a': {'properties': {'b': {'type':
        // 'string'}}, 'required': ['b']}}}` against `{'a': 1}` gives
        // exactly `"'b' is a required property"`.
        let schema = json!({
            "dependencies": {
                "a": {"properties": {"b": {"type": "string"}}, "required": ["b"]}
            }
        });
        let instance = json!({"a": 1});
        assert_eq!(
            draft7_messages(&value_from_json(&schema), &value_from_json(&instance)),
            vec!["'b' is a required property".to_string()]
        );
    }

    #[test]
    fn nested_missing_name_errors_sort_the_shorter_schema_path_first() {
        // Issue #528's repro: a container missing its own
        // `name` that holds a child also missing its own `name` -- Python's
        // sort key drops the firing keyword (`relative_schema_path[:-1]`),
        // so the two `'name' is a required property` messages tie and the
        // *shorter* schema_path (the outer effect's) sorts first (`":"` <
        // `"["`). Pushing the keyword onto the full schema_path before
        // comparing (as this module once did) made the longer path's extra
        // `['required']` segment decide the tie instead, reversing the pair.
        let doc = json!({
            "effects": [
                {"type": "dynamic", "effects": [{"type": "tool", "provider": "ffmpeg"}]}
            ]
        });
        let errors = orchestration_errors(&value_from_json(&doc), &doc);
        let locations: Vec<&str> = errors.iter().map(|e| e.location.as_str()).collect();
        assert_eq!(
            locations,
            vec!["effects[0]", "effects[0].effects[0]"],
            "{errors:?}"
        );
    }

    #[test]
    fn describe_matches_circuitrys_wrapping_format() {
        let error = SchemaError {
            location: "effects[0].name".to_string(),
            message: "boom".to_string(),
            rule: super::SchemaRule::Other,
            alternatives: Vec::new(),
        };
        assert_eq!(error.describe(), "effects[0].name: boom");
        assert_eq!(error.to_string(), error.describe());
    }

    #[test]
    fn valid_minimal_profile_has_no_errors() {
        let doc = json!({});
        assert_eq!(profile_errors(&doc), vec![]);
    }

    #[test]
    fn profile_unknown_key_location_is_slash_joined() {
        let doc = json!({"effects": {"summarize": {"model": "x", "bogus": 1}}});
        let errors = profile_errors(&doc);
        assert!(
            errors
                .iter()
                .any(|e| e.location == "effects/summarize" && !e.message.is_empty())
        );
    }

    #[test]
    fn profile_root_type_error_location_is_root() {
        let doc = json!([]);
        let errors = profile_errors(&doc);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].location, "<root>");
    }

    #[test]
    fn profile_non_json_scalar_marker_under_a_bare_object_position_fails_type_not_additional_properties()
     {
        // `inputs`/`effects.<path>`/`persistence` are all bare `"type":
        // "object"` positions a non-JSON scalar marker would otherwise
        // vacuously pass -- same fix as `orchestration_validator`'s.
        let marker = non_json_scalar("2024-01-01", false);
        let doc = json!({"inputs": marker});
        let errors = profile_errors(&doc);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].location, "inputs");
        assert!(errors[0].message.contains("not of type"));
    }

    #[test]
    fn profile_non_string_date_key_location_renders_str_not_repr() {
        // Not a schema failure on its own (inputs is free-form) -- probe
        // the decoder directly instead of through a real error path.
        assert_eq!(
            decode_non_string_key_segment(&format!(
                "{NON_STRING_KEY_PREFIX}datetime.date(2024, 1, 1)"
            )),
            "2024-01-01"
        );
    }

    #[test]
    fn profile_aware_datetime_key_location_renders_the_utc_offset_suffix() {
        assert_eq!(
            decode_non_string_key_segment(&format!(
                "{NON_STRING_KEY_PREFIX}datetime.datetime(2024, 1, 1, tzinfo=datetime.timezone.utc)"
            )),
            "2024-01-01 00:00:00+00:00"
        );
        assert_eq!(
            decode_non_string_key_segment(&format!(
                "{NON_STRING_KEY_PREFIX}datetime.datetime(2024, 1, 1, 3, 4, 5, tzinfo=datetime.timezone(datetime.timedelta(seconds=19800)))"
            )),
            "2024-01-01 03:04:05+05:30"
        );
        assert_eq!(
            decode_non_string_key_segment(&format!(
                "{NON_STRING_KEY_PREFIX}datetime.datetime(2024, 1, 1, 3, 4, 5, tzinfo=datetime.timezone(datetime.timedelta(days=-1, seconds=66585)))"
            )),
            "2024-01-01 03:04:05-05:30:15"
        );
    }

    #[test]
    fn profile_aware_datetime_key_is_reachable_through_effects_minproperties() {
        let marker_key =
            non_string_key_marker("datetime.datetime(2024, 1, 1, tzinfo=datetime.timezone.utc)");
        let doc = json!({"effects": {marker_key: {}}});
        let errors = profile_errors(&doc);
        assert!(
            errors
                .iter()
                .any(|e| e.location == "effects/2024-01-01 00:00:00+00:00"),
            "{errors:?}"
        );
    }

    #[test]
    fn profile_non_string_int_key_str_equals_repr() {
        assert_eq!(
            decode_non_string_key_segment(&format!("{NON_STRING_KEY_PREFIX}1")),
            "1"
        );
    }

    #[test]
    fn rewrite_digit_class_leaves_an_escaped_backslash_then_d_alone() {
        assert_eq!(rewrite_digit_class(r"\\d"), r"\\d");
    }

    #[test]
    fn rewrite_trailing_dollar_leaves_an_escaped_dollar_alone() {
        assert_eq!(rewrite_trailing_dollar(r"a\$"), r"a\$");
    }

    #[test]
    fn rewrite_trailing_dollar_rewrites_past_an_escaped_backslash() {
        assert_eq!(rewrite_trailing_dollar(r"a\\$"), "a\\\\\\n?$");
    }

    #[test]
    fn value_prefix_is_substituted_for_a_failing_object_instance() {
        let doc = json!({"effects": [{}]});
        let errors = orchestration_errors(&value_from_json(&doc), &doc);
        let oneof_error = errors
            .iter()
            .find(|e| e.location == "effects[0]" && e.message.starts_with("value "))
            .expect("one error at effects[0] starts with the substituted value prefix");
        assert!(!oneof_error.message.contains('{'));
    }

    #[test]
    fn property_key_ending_in_single_newline_still_uses_dotted_form() {
        let doc = json!({
            "interface": {"inputs": {"abc\n": {"type": 5}}},
            "effects": []
        });
        let errors = orchestration_errors(&value_from_json(&doc), &doc);
        let locations: Vec<&str> = errors.iter().map(|e| e.location.as_str()).collect();
        assert!(
            locations.contains(&"interface.inputs.abc\n.type"),
            "{locations:?}"
        );
    }

    #[test]
    fn bundled_schema_patterns_use_only_corrected_constructs() {
        let schemas: [&str; 3] = [
            include_str!("../schema/orchestration.schema.json"),
            include_str!("../schema/profile.schema.json"),
            include_str!("../schema/curation-manifest.schema.json"),
        ];
        for text in schemas {
            let schema: Value = serde_json::from_str(text).expect("bundled schema is valid JSON");
            let mut patterns = Vec::new();
            collect_patterns_for_guard(&schema, &mut patterns);
            for pattern in &patterns {
                assert_eq!(
                    uncorrected_regex_divergence(pattern),
                    None,
                    "pattern {pattern:?} uses a Python-re-vs-fancy-regex divergence this crate doesn't correct"
                );
            }
        }
    }

    // --- how the work of a check grows with the schema and the instance (PR #502)

    /// Fails if *check_of* the second of *sizes*, a schema and an instance, takes
    /// more than *most* times as long as that of the first. This is what
    /// [`validate_prompt_schema`] does in a thread of its own, whose time isn't
    /// that of the test's thread.
    #[track_caller]
    fn assert_check_grows_at_most(
        most: f64,
        sizes: [usize; 2],
        valid: bool,
        check_of: impl Fn(usize) -> (Value, Value),
    ) {
        assert_grows_at_most(most, sizes, |n| {
            let (schema, instance) = check_of(n);
            let [schema, instance] = [&schema, &instance].map(value_from_json);
            move || {
                let (result, took) =
                    computing_time(|| validate_prompt_schema_impl(&schema, &instance));
                assert_eq!(result == PromptSchemaCheck::Valid, valid, "{result:?}");
                took
            }
        });
    }

    /// `anyOf` validated through a recursive `$ref` (a tree/list-shaped
    /// schema's own natural encoding of "either a leaf or a nested
    /// container") used to double this engine's own work at every level a
    /// branch *failed* -- `schema_accepts` (a bare validity check) was
    /// always immediately followed by a second, separate call re-evaluating
    /// the identical branch/instance pair just to collect its violations --
    /// recursively exponential in nesting depth once a document fails deep
    /// enough (confirmed at 12/16 levels). A bare int at the bottom of the
    /// nested arrays matches neither branch.
    #[test]
    fn deeply_nested_any_of_through_a_recursive_ref_stays_linear() {
        let at_depth = |depth: usize| {
            let schema = json!({
                "$defs": {
                    "n": {
                        "anyOf": [
                            {"type": "string"},
                            {"type": "array", "items": {"$ref": "#/$defs/n"}},
                        ],
                    },
                },
                "$ref": "#/$defs/n",
            });
            (schema, (0..depth).fold(json!(1), |inner, _| json!([inner])))
        };
        assert_check_grows_at_most(10.0, [5, 30], false, at_depth);
    }

    /// *n* mutually-referencing `$defs`, each `{type: object, properties:
    /// {c: {type: array, items: {anyOf: [$ref to every N0..N(n-1)]}}}}`,
    /// root `$ref: N0`. `visited` used to be popped after each `$ref`
    /// descent, so every simple path
    /// through this complete-graph-like structure got re-walked from
    /// scratch (factorial in *n*); ten of them took several seconds.
    fn mutual_ref_schema(n: usize) -> Value {
        let mut defs = serde_json::Map::new();
        for i in 0..n {
            let any_of: Vec<Value> = (0..n)
                .map(|j| json!({"$ref": format!("#/$defs/N{j}")}))
                .collect();
            defs.insert(
                format!("N{i}"),
                json!({
                    "type": "object",
                    "properties": {
                        "c": {"type": "array", "items": {"anyOf": any_of}}
                    }
                }),
            );
        }
        json!({"$defs": defs, "$ref": "#/$defs/N0"})
    }

    #[test]
    fn mutually_referencing_defs_are_each_walked_once() {
        let check_of = |n| (mutual_ref_schema(n), json!({"c": [{"c": []}]}));
        assert_check_grows_at_most(40.0, [4, 20], true, check_of);
    }

    /// A chain *depth* levels deep, each level's own two sibling properties
    /// (`"a"`/`"b"`) both `$ref`-ing the *same* next level -- without
    /// memoization, the number of simple paths through this DAG doubles
    /// every level (`2^depth`), even though there are only `depth + 1`
    /// distinct nodes to actually walk.
    fn fan_out_chain_schema(depth: usize) -> Value {
        let mut defs = serde_json::Map::new();
        for i in 0..depth {
            defs.insert(
                format!("L{i}"),
                json!({
                    "type": "object",
                    "properties": {
                        "a": {"$ref": format!("#/$defs/L{}", i + 1)},
                        "b": {"$ref": format!("#/$defs/L{}", i + 1)}
                    }
                }),
            );
        }
        defs.insert(format!("L{depth}"), json!({"type": "object"}));
        json!({"$defs": defs, "$ref": "#/$defs/L0"})
    }

    /// A few times the nodes, and millions of times the paths.
    #[test]
    fn a_fan_out_chain_is_walked_node_by_node_not_path_by_path() {
        let check_of = |depth| (fan_out_chain_schema(depth), json!({}));
        assert_check_grows_at_most(40.0, [4, 30], true, check_of);
    }
}
