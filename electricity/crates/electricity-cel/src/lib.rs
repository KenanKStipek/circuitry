//! CEL evaluation for electricity, matching Circuitry's own
//! `core/cel_eval.py` (`evaluate_cel`/`evaluate_cel_expect`) rather than
//! generic CEL behavior (DESIGN.md §7.2, runtime-semantics.md §4).
//!
//! This crate wraps the [`cel`] crate (chosen over `cel-core`, see
//! `DESIGN.md` §7.2) behind Circuitry's own strict/non-strict layer:
//!
//! - [`evaluate_condition`] — `if`/`while` CEL mode. Binds one root,
//!   `state`. An unset, unguarded `state.` read that decides the
//!   expression's result makes the whole result `false` (logged, never
//!   silently swallowed): each such read is marked, before evaluating,
//!   with a call to a reserved marker function
//!   ([`paths::mark_unset`]), so `has(...)`, `?:`, `&&`/`||` and
//!   `all`/`exists` guard it the way `cel` already evaluates those
//!   constructs, and the rule applies only if the whole result turns
//!   out to be that marker's own error. `has(...)` always exempts the
//!   path it names outright; `strict: true` turns a deciding unset read
//!   back into an error.
//! - [`evaluate_expect`] — tool/use `expect:` CEL. Binds three roots,
//!   `value`, `meta` (this effect's own outcome, unprefixed) and `state`.
//!   Gets none of the absent-path exemption above: an unresolved path
//!   raises like any other evaluation failure, which the caller treats
//!   as a failed expectation (Quirk Q6, runtime-semantics.md §4.4/§9).
//!
//! Both entry points enforce the 4096-character expression cap and
//! reject an empty/whitespace-only expression, with Circuitry's own
//! wording (word-for-word with `core/cel_eval.py`, not `cel`'s).
//!
//! A `Value::Int` too large for CEL's 64-bit `int` is a `double` in every
//! expression (issue #1336), and is left out as the key of a map.
//! [`evaluate_value`] and [`evaluate_names`], whose results are kept, fail
//! rather than pass on such a number rounded (`convert::refuse_rounded`).
//!
//! A `Value::Dict` key that converts, in Circuitry's own `_to_cel`
//! (`core/cel_eval.py`), to Python's `None` — a bare `Value::None` key,
//! or a bare `Value::Date` (never a `datetime.datetime`, the only
//! date/time type `_to_cel` special-cases) — collapses the same way in
//! this crate: `convert::to_cel` routes every such key to one reserved
//! sentinel [`cel::objects::Key::String`] (`convert::NULL_KEY_SENTINEL`),
//! so a plain `IndexMap::insert` collapses them exactly like Python's own
//! dict assignment does (last value wins), `size()` counts the slot
//! once, and `null in state.m` finds it (`equality`'s own `in` arm
//! special-cases the sentinel back into a `null` match). This is
//! reachable from an ordinary orchestration, not just a key buried deep
//! in `value`/`meta`: a YAML input file's `2026-01-01: x` is a date key,
//! and PyYAML resolves an unquoted null-looking key (`~:`/`null:`) the
//! same way, so `state.input` can hold either directly. A literal
//! `state.m[null]` still raises either way: `cel::Value::Null` has no
//! `Key` conversion at all, matching `celtypes.MapType`'s own key-type
//! check, which rejects `None` too.
//!
//! Known divergence, not reproduced: a key that keeps its own, real CEL
//! value in Python instead of becoming `None` — a `float`
//! (`celtypes.DoubleType`), a `datetime.datetime` (`celtypes.
//! TimestampType`), `bytes`, or a nested `list`/`dict` — is still
//! **dropped** by `convert::to_cel` rather than mapped to some
//! placeholder, because `cel::objects::Key` has no variant for any of
//! them: `Key` is `Int`/`Uint`/`Bool`/`String` only, so there is no way
//! to keep such a key's own distinct identity the way the `null`
//! sentinel above keeps `None`'s.
//!
//! `has(X)` is rewritten, at parse time, into
//! `!@not_strictly_false(__electricity_false(X))` (`macros` module
//! docs) — exactly cel-python's own rule, "the argument evaluated
//! without error", for *any* `X`: a missing key, an out-of-range or
//! wrongly-typed list index, a selection through the wrong type, a
//! failing index *expression*, a chain rooted at any identifier
//! (including one not bound in the current mode, or a comprehension's
//! own loop variable) or at a macro/function-call result, and an
//! argument that was never a field selection to begin with
//! (`has(state.items[0])`, which `cel`'s own `has()` macro fails to
//! even *parse*). Nothing here is a narrower, undocumented divergence
//! the way an earlier safe-navigation-based rewrite's two gaps were —
//! this rewrite doesn't walk `X` step by step at all, so there's
//! nothing for it to leave a gap in.
//!
//! Indexing (`state.l[i]`, a string or bytes, inside `has()` or not) is
//! celpy's own `__getitem__`: for a `list`/`string`/`bytes`, a negative
//! *i* wraps from the end, a `bool` is `0`/`1`, and a `double` is
//! rejected outright, even a whole-number one — all different from
//! `cel`'s own, native indexing, which rejects negative and accepts a
//! whole-number `double`, and has no indexer at all for a bare string
//! or byte string (`indexing` module docs). Map indexing uses a strict
//! (non-cross-converting) key match, unlike `cel`'s own
//! [`cel::objects::Map::get`]: celpy's own `MapType.__getitem__` raises
//! on an int/uint key mismatch rather than finding the entry
//! (`indexing` module docs). celpy's own asymmetry between a `bool`
//! key and an `int`/`uint` lookup is reproduced too: an `int`/`uint`
//! probe finds a `bool`-keyed entry (`BoolType` has no `__eq__`
//! override, so a plain dict lookup resolves through the plain `int`
//! it subclasses), but a `bool` probe against an `int`/`uint`-keyed
//! entry still raises, matching celpy exactly in both directions
//! (`indexing` module docs). Both directions are pinned by the
//! differential corpus, each its own case; the one shape the corpus
//! can't express -- a map *literal* with both an `int`/`uint` *and* a
//! `bool` key reaching the same slot -- stays a Rust unit test
//! instead.
//!
//! `in` over a bare `string`/`bytes` operand iterates its characters or
//! bytes, matching celpy's own `for c in container`; `cel`'s own `@in`
//! has no indexer for either at all (`equality` module docs). A nested
//! `list`/`map` comparison (reachable only through `in`) compares every
//! element before deciding, rather than stopping at the first one that
//! raises — celpy's own container equality folds its elements with
//! CEL's error-absorbing `&&`, where a `false` anywhere wins over an
//! error anywhere else, and a `Map` comparison checks both sides hold
//! the same key set before comparing any value, so neither result can
//! depend on the map's own iteration order (`equality` module docs).
//!
//! The `map` macro only accepts the two-argument form
//! (`target.map(x, transform)`): the `cel` crate's own copied expander
//! (`macros` module docs) also accepts a third, filter argument
//! (`target.map(x, predicate, transform)`), but cel-python's own `map`
//! raises on three arguments, so this crate doesn't register that
//! shape. The call still *parses* — `cel`'s own `env.compile` leaves
//! it as an unexpanded, undeclared `map` call rather than rejecting the
//! arity outright — but resolving it then fails, because the loop
//! variable it names was never bound by any comprehension: an error
//! raised when the expression is evaluated, matching cel-python's own
//! outcome if not its exact wording or timing.

mod convert;
mod equality;
mod indexing;
mod macros;
mod nesting;
mod ordering;
mod paths;
mod re2;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use cel::common::types::CelType;
use cel::{Context, Env};
use electricity_value::{IntValue, Value};
use num_bigint::BigInt;

pub use nesting::{MAX_CEL_NESTING_DEPTH, MAX_SAFETY_CHAIN_DEPTH};

/// Python's `repr()` of a `str`, used to match `core/cel_eval.py`'s own
/// `{expr!r}`/`{unresolved!r}` messages word for word: a message
/// containing a `'` (`state.x == 'open'`) gets double quotes, and
/// backslashes/newlines are escaped, neither of which a bare `'{expr}'`
/// does.
fn py_repr(s: &str) -> String {
    Value::Str(s.to_string()).py_repr()
}

/// `core/cel_eval.py`'s `_MAX_EXPR_LENGTH`.
pub const MAX_EXPR_LENGTH: usize = 4096;

/// A CEL expression failed to parse or evaluate — or was rejected before
/// either, for being empty or over the length cap.
///
/// Carries the offending `expression`, like `core/cel_eval.py`'s own
/// `CelError` base class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CelError {
    message: String,
    expression: String,
    too_deeply_nested: bool,
}

impl CelError {
    fn new(expression: &str, message: String) -> Self {
        CelError {
            message,
            expression: expression.to_string(),
            too_deeply_nested: false,
        }
    }

    /// The CEL expression that failed.
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// Whether this is a nesting-too-deep failure: the expression
    /// itself nested past [`MAX_CEL_NESTING_DEPTH`] (rejected right
    /// after parsing, `nesting.rs`'s module docs), or a `value`/`meta`/
    /// `state` argument nested more than [`electricity_value::MAX_DEPTH`]
    /// levels deep (rejected while converting it, `convert.rs`'s module
    /// docs) — never a parse/compile/evaluation failure against
    /// well-formed, bounded input.
    pub fn is_too_deeply_nested(&self) -> bool {
        self.too_deeply_nested
    }
}

impl fmt::Display for CelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CelError {}

fn stdlib_env() -> Arc<Env> {
    static ENV: OnceLock<Arc<Env>> = OnceLock::new();
    Arc::clone(ENV.get_or_init(|| Arc::new(macros::env())))
}

/// How many expressions [`parsed`] keeps.
const PARSED_KEPT: usize = 256;

/// *expr*, parsed, for the functions that only look at it. The last ones are
/// kept: a check asks for the names in an expression and then whether its
/// syntax is right, and an editor asks again with every key.
fn parsed(expr: &str) -> Result<Rc<cel::Program>, cel::ParseErrors> {
    thread_local! {
        static KEPT: RefCell<HashMap<String, Rc<cel::Program>>> = RefCell::default();
    }
    KEPT.with_borrow_mut(|kept| {
        if let Some(program) = kept.get(expr) {
            return Ok(Rc::clone(program));
        }
        let program = Rc::new(stdlib_env().compile(expr)?);
        if kept.len() == PARSED_KEPT {
            kept.clear();
        }
        kept.insert(expr.to_string(), Rc::clone(&program));
        Ok(program)
    })
}

/// Rejects an empty/whitespace-only or over-long expression with
/// Circuitry's own wording, matching `evaluate_cel`/`evaluate_cel_expect`
/// in `core/cel_eval.py` exactly (not text from `cel` itself).
fn check_length(expr: &str) -> Result<(), CelError> {
    if expr.trim().is_empty() {
        return Err(CelError::new(
            expr,
            "CEL expression is empty; nothing to evaluate.".to_string(),
        ));
    }
    let len = expr.chars().count();
    if len > MAX_EXPR_LENGTH {
        return Err(CelError::new(
            expr,
            format!("CEL expression too long ({len} chars, max {MAX_EXPR_LENGTH})."),
        ));
    }
    Ok(())
}

/// Rejects an expression before it is ever handed to `cel`'s own
/// parser at all, well before [`check_nesting_depth`] below -- the
/// Rust-only backstop against this crate's own `env.compile` call
/// overflowing its stack for real on a chain shape, with no Circuitry
/// counterpart ([`nesting::MAX_SAFETY_CHAIN_DEPTH`]'s own module docs).
/// [`nesting::safety_upper_bound`]'s own count never undercounts
/// [`check_nesting_depth`]'s, so anything caught here is also over
/// [`nesting::MAX_CEL_NESTING_DEPTH`] -- reported the same uniform way,
/// never a distinct message.
fn check_pre_parse_safety(expr: &str) -> Result<(), CelError> {
    if nesting::safety_upper_bound(expr) > nesting::MAX_SAFETY_CHAIN_DEPTH {
        return Err(CelError {
            too_deeply_nested: true,
            ..CelError::new(
                expr,
                format!(
                    "CEL evaluation failed for {}: expression is nested too deeply (limit {})",
                    py_repr(expr),
                    nesting::MAX_CEL_NESTING_DEPTH
                ),
            )
        });
    }
    Ok(())
}

/// Rejects an expression nested past [`MAX_CEL_NESTING_DEPTH`] -- the
/// one explicit limit both engines now enforce, checked right after
/// the expression parses, before anything evaluates it, the same at
/// every call site in this crate (`validate_syntax`, `evaluate_condition`,
/// `evaluate_expect`, `state_paths`, `free_identifiers`,
/// `condition_paths`) rather than only at evaluation time for some
/// shapes and compile time for one, the way the five caps this
/// replaced used to (`nesting.rs`'s module docs). Worded with
/// Circuitry's own text, carrying the limit
/// (`"expression is nested too deeply (limit 32)"`), wrapped the same
/// way every other genuine evaluation failure is
/// (`"CEL evaluation failed for {expr!r}: ..."`) by every caller that
/// evaluates rather than only validates.
fn check_nesting_depth(expr: &str, program: &cel::Program) -> Result<(), CelError> {
    if nesting::exceeds_max_nesting_depth(program.expression(), program.source_info()) {
        return Err(CelError {
            too_deeply_nested: true,
            ..CelError::new(
                expr,
                format!(
                    "CEL evaluation failed for {}: expression is nested too deeply (limit {})",
                    py_repr(expr),
                    nesting::MAX_CEL_NESTING_DEPTH
                ),
            )
        });
    }
    Ok(())
}

/// Whether *msg* is the `cel` crate's own parser hitting its internal
/// recursion limit (`vendor/cel/src/parser/parser.rs`'s `RecursionListener`,
/// a fixed depth, 96, over every bracket-type grammar production on
/// one path at once -- well over [`MAX_CEL_NESTING_DEPTH`] (32), so an
/// expression nested almost entirely in grouping parens or calls
/// around a short accessor (issue #629) can reach this parser-level
/// guard before `env.compile` ever returns a tree for
/// [`check_nesting_depth`] to walk at all). Detected by message text,
/// the only thing `cel::parser::ParseError` exposes here, rather than a
/// distinct error variant -- the crate has none.
/// Checked against *msg*'s own first line only (before the first
/// ``"\n| "``, where `cel::parser::ParseError`'s own `Display` appends
/// the offending source line and a caret) -- an expression whose actual
/// syntax error happens to fail on a line containing this exact phrase
/// inside a string literal must not be misread as hitting the limit
/// itself. The phrase only needs to appear somewhere on that line, not
/// be the whole of it: the top-level `ParseError` this crate actually
/// sees for this failure wraps the parser's own inner `ANTLRError` with
/// a `Debug` dump (`"Syntax error: OtherError(ParseError { ... msg:
/// \"Recursion limit of 96 exceeded\" ... })"`), so the digits and
/// " exceeded" are followed by more of that dump, not the end of the
/// line.
fn is_parser_recursion_limit(msg: &str) -> bool {
    let first_line = msg.split("\n| ").next().unwrap_or(msg);
    let Some((_, rest)) = first_line.split_once("Recursion limit of ") else {
        return false;
    };
    let digit_count = rest.bytes().take_while(u8::is_ascii_digit).count();
    digit_count > 0 && rest[digit_count..].starts_with(" exceeded")
}

fn compile(env: &Env, expr: &str) -> Result<cel::Program, CelError> {
    env.compile(expr).map_err(|e| compile_err(expr, &e))
}

/// What is wrong with *expr*, which doesn't parse. For a whole number that CEL
/// has no room for, it is what Circuitry says
/// (`core/cel_eval.py::_too_large_number`).
fn parse_error_text(expr: &str, e: &cel::ParseErrors) -> String {
    let is_number =
        |e: &cel::ParseError| e.msg == "invalid int literal" || e.msg == "invalid uint literal";
    if !e.errors.iter().all(is_number) {
        return e.to_string();
    }
    e.errors
        .iter()
        .min_by_key(|e| e.pos)
        .and_then(|e| too_large_number(expr, e.pos))
        .unwrap_or_else(|| e.to_string())
}

/// *pos* is the line and the column, both from 1, of the number in *expr*.
fn too_large_number(expr: &str, pos: (isize, isize)) -> Option<String> {
    let line = expr.split('\n').nth(usize::try_from(pos.0 - 1).ok()?)?;
    let (start, _) = line.char_indices().nth(usize::try_from(pos.1 - 1).ok()?)?;
    let (before, rest) = line.split_at(start);
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    let literal = &rest[..end];
    // A minus after a value is the operator, and else a part of the number.
    let sign = match before.strip_suffix('-') {
        Some(left)
            if !left
                .trim_end()
                .ends_with(|c: char| c.is_alphanumeric() || "_)]}'\"".contains(c)) =>
        {
            "-"
        }
        _ => "",
    };
    let is_uint = literal.ends_with(['u', 'U']);
    let digits = literal.trim_end_matches(['u', 'U']);
    let number = match digits.strip_prefix("0x") {
        Some(hex) => BigInt::parse_bytes(hex.as_bytes(), 16)?,
        None => digits.parse::<BigInt>().ok()?,
    };
    let limits = if is_uint {
        format!("with 'u' goes from 0 to {}", u64::MAX)
    } else {
        format!("goes from {} to {}", i64::MIN, i64::MAX)
    };
    let mut text = format!("{sign}{literal} is too large for CEL, where a whole number {limits}");
    if IntValue::from_bigint(number.clone()).to_f64().is_finite() {
        let digits = number.to_string();
        let rest = digits[1..].trim_end_matches('0');
        let point = if rest.is_empty() { "" } else { "." };
        text += &format!(
            ". Write {sign}{}{point}{rest}e{} or {sign}{digits}.0",
            &digits[..1],
            digits.len() - 1
        );
    }
    Some(text)
}

fn compile_err(expr: &str, e: &cel::ParseErrors) -> CelError {
    let text = parse_error_text(expr, e);
    if is_parser_recursion_limit(&text) {
        return CelError {
            too_deeply_nested: true,
            ..CelError::new(
                expr,
                format!(
                    "CEL evaluation failed for {}: expression is nested too deeply (limit {})",
                    py_repr(expr),
                    nesting::MAX_CEL_NESTING_DEPTH
                ),
            )
        };
    }
    CelError::new(
        expr,
        format!("CEL evaluation failed for {}: {text}", py_repr(expr)),
    )
}

/// The inner text (no `"CEL evaluation failed for ..."` wrapper) for a
/// direct user call to one of this crate's own reserved
/// `__electricity_*` names, if *original* (the tree [`compile`]
/// returned, *before* [`paths::rewrite`]'s own substitutions run --
/// those substitutions produce exactly these names themselves, so
/// checking the rewritten tree here would flag its own output) has one
/// ([`paths::reserved_call_name`], issue #400) -- worded like `cel`'s
/// own evaluator words any other undeclared function, rather than
/// reaching one of `equality`/`ordering`/`indexing`'s own registered
/// handlers, which assume only [`paths::rewrite`]'s own substitutions
/// and `has()`'s own macro expansion ever call them. Checked right
/// where [`evaluate_condition`]/[`evaluate_expect`] would otherwise call
/// `cel::Value::resolve` -- celpy's own equivalent failure (a plain
/// `KeyError` resolving the name) only ever surfaces at that same
/// point, `compiled.runner.evaluate`, never at `_compile`'s own parse
/// step, so a reserved-name call that also reads an unresolved `state.`
/// path must lose to [`evaluate_condition`]'s own absent-path
/// short-circuit exactly as it would in Python -- never checked any
/// earlier. Callers build the same `"CEL evaluation failed for
/// ..."`-wrapped [`CelError`] every other evaluation failure gets;
/// [`evaluate_condition`]'s own call site also logs this inner text,
/// the same way `cel::Value::resolve`'s own failure right below it
/// does.
fn reserved_call_message(original: &cel::common::ast::IdedExpr) -> Option<String> {
    let name = paths::reserved_call_name(original)?;
    Some(format!("undeclared reference to '{name}'"))
}

/// `value`'s CEL type name (`int uint double string bytes bool null
/// list map`, `core/cel_eval.py::_cel_type_name`'s own vocabulary) --
/// never a Rust `Debug` dump of its contents.
fn cel_type_name(value: &cel::Value) -> &'static str {
    match value {
        cel::Value::Bool(_) => "bool",
        cel::Value::Bytes(_) => "bytes",
        cel::Value::Float(_) => "double",
        cel::Value::Int(_) => "int",
        cel::Value::List(_) => "list",
        cel::Value::Map(_) => "map",
        cel::Value::Null => "null",
        cel::Value::String(_) => "string",
        cel::Value::UInt(_) => "uint",
        cel::Value::Duration(_) => "duration",
        cel::Value::Timestamp(_) => "timestamp",
        cel::Value::Struct(_) => "struct",
        cel::Value::Opaque(o) if o.downcast_ref::<CelType>().is_some() => "type",
        cel::Value::Opaque(_) => "opaque",
        cel::Value::Function(..) => "function",
    }
}

/// *value*'s CEL type name with its indefinite article, e.g. `"an int"`
/// (`core/cel_eval.py::_cel_type_phrase`) -- "uint" takes "a", matching
/// "a user", not the vowel-letter spelling. Also used by `equality`'s
/// own `in`-mismatch text.
pub(crate) fn cel_type_phrase(value: &cel::Value) -> String {
    type_name_phrase(cel_type_name(value))
}

/// A CEL type *name* (`int uint double string bytes bool null list
/// map`, [`cel_type_name`]'s own vocabulary -- `cel::common::types::Type::name()`
/// already speaks it too, `"null_type"` included) with its indefinite
/// article -- the part of [`cel_type_phrase`] that doesn't need a
/// `cel::Value` to look the name up from, for a caller that already
/// has the name itself (`cel::ExecutionError::UnsupportedFieldSelect`'s
/// own target-type field, carried as a name rather than a value so the
/// target's own contents never need to survive past the point of
/// failure).
fn type_name_phrase(name: &str) -> String {
    let name = if name == "null_type" { "null" } else { name };
    let article = if name == "int" { "an" } else { "a" };
    format!("{article} {name}")
}

/// *value* the way a key or index belongs in an error: a string in
/// single quotes, every other CEL scalar bare (`core/cel_eval.py::_repr_key`)
/// -- never a container's own `Debug` dump, which [`cel_type_phrase`]
/// names only by type.
fn repr_key(value: &cel::Value) -> String {
    match value {
        cel::Value::String(s) => py_repr(s),
        cel::Value::Bool(b) => b.to_string(),
        cel::Value::Int(n) => n.to_string(),
        cel::Value::UInt(n) => n.to_string(),
        cel::Value::Float(f) => f.to_string(),
        other => cel_type_phrase(other),
    }
}

fn is_valid_map_key(index: &cel::Value) -> bool {
    matches!(
        index,
        cel::Value::Int(_) | cel::Value::UInt(_) | cel::Value::String(_) | cel::Value::Bool(_)
    )
}

fn is_valid_sequence_index(index: &cel::Value) -> bool {
    matches!(
        index,
        cel::Value::Int(_) | cel::Value::UInt(_) | cel::Value::Bool(_)
    )
}

/// *value*'s numeric value if it is an `int`, `uint` or `bool`
/// (`true`/`false` being `1`/`0`) -- `None` for a `string`, which never
/// collides with any of them. Shared ground between `index` and a
/// map's own keys for [`map_key_type_mismatch`]: celpy's own
/// `IntType`/`UintType.__eq__` are `@type_matched`, so looking a `map`
/// up by one integer-family type when it holds the entry under
/// another raises rather than just missing -- but only when a probe
/// this way actually finds a same-valued entry; a value absent
/// regardless of type is still `None` (issue #629).
fn numeric_key_value(value: &cel::Value) -> Option<i128> {
    match value {
        cel::Value::Int(n) => Some(i128::from(*n)),
        cel::Value::UInt(n) => Some(i128::from(*n)),
        cel::Value::Bool(b) => Some(i128::from(*b)),
        _ => None,
    }
}

/// Whether *map* holds a key with the same numeric value as *index* but
/// a different exact type -- `index` missing *map* only because of
/// that mismatch, matching cof's own `TypeError` for the same lookup,
/// rather than genuinely being absent ([`numeric_key_value`]'s own
/// docs).
fn map_key_type_mismatch(map: &cel::objects::Map, index: &cel::Value) -> bool {
    let Some(probe) = numeric_key_value(index) else {
        return false;
    };
    map.map.keys().any(|key| {
        let value = match key {
            cel::objects::Key::Int(n) => i128::from(*n),
            cel::objects::Key::Uint(n) => i128::from(*n),
            cel::objects::Key::Bool(b) => i128::from(*b),
            cel::objects::Key::String(_) => return false,
        };
        value == probe
    })
}

/// `cel::ExecutionError::UnsupportedIndex(index, container)` in
/// Circuitry's own words -- this crate's own [`indexing`] module raises
/// it for every indexing failure regardless of cause (missing key, out
/// of range, wrong key type, a non-container target), so the exact
/// text is derived from *container*/*index*'s own types the same way
/// `core/cel_eval.py`'s own `member_index` override picks between
/// `KeyError`/`IndexError`/`TypeError`: never *container*'s own
/// contents, which `cel`'s own `Display` for this variant shows in
/// full (issue #629).
fn indexing_error_text(index: &cel::Value, container: &cel::Value) -> String {
    match container {
        cel::Value::Map(map) if is_valid_map_key(index) => {
            if map_key_type_mismatch(map, index) {
                // `index`'s own exact type doesn't match any entry,
                // but its numeric value does -- cof's own dict lookup
                // hashes and compares that entry against `index`
                // regardless (`int`/`uint`/`bool` share one numeric
                // hash), and the comparison itself raises rather than
                // reporting a miss (issue #629).
                format!(
                    "cannot index {} with {}",
                    cel_type_phrase(container),
                    cel_type_phrase(index)
                )
            } else {
                format!("no such key: {}", repr_key(index))
            }
        }
        cel::Value::List(_) if is_valid_sequence_index(index) => {
            format!("list index out of range: {}", repr_key(index))
        }
        cel::Value::String(_) if is_valid_sequence_index(index) => {
            format!("string index out of range: {}", repr_key(index))
        }
        cel::Value::Bytes(_) if is_valid_sequence_index(index) => {
            format!("bytes index out of range: {}", repr_key(index))
        }
        _ => format!(
            "cannot index {} with {}",
            cel_type_phrase(container),
            cel_type_phrase(index)
        ),
    }
}

/// `message` in Circuitry's own words for *err*, lowercase
/// (`core/cel_eval.py::_error_text`): an undeclared identifier,
/// function or method (`ExecutionError::UndeclaredReference`, raised by
/// `cel::Value::resolve` itself -- never a direct call to one of this
/// crate's own reserved names, which [`reserved_call_message`] already
/// catches earlier) becomes one line naming it, never `cel`'s own
/// `Display`, which capitalizes "Undeclared". A handful of other
/// variants carry a Rust `Debug` dump of one or both operands in
/// `cel`'s own `Display` -- a full container's contents, in a
/// nondeterministic `HashMap` order, for a `Value::Map`/`Value::List`
/// operand (issue #629) -- so those are reworded here too, by type
/// alone, in the same style as [`indexing_error_text`]. Every other
/// failure keeps `cel`'s own text.
fn evaluation_error_text(err: &cel::ExecutionError) -> String {
    match err {
        cel::ExecutionError::UndeclaredReference(name) => {
            format!("undeclared reference to '{name}'")
        }
        cel::ExecutionError::UnsupportedIndex(index, container) => {
            indexing_error_text(index, container)
        }
        // Field selection (`value.missing_key`), not `[...]` indexing --
        // a different `cel` crate variant from `UnsupportedIndex` for the
        // same missing-map-key failure, worded the same way
        // `_StateEvaluator::member_dot`'s own `MapType` branch is.
        cel::ExecutionError::NoSuchKey(key) => {
            format!("no such key: {}", py_repr(key))
        }
        cel::ExecutionError::DivisionByZero(_) => "division by zero".to_string(),
        cel::ExecutionError::RemainderByZero(_) => "modulus by zero".to_string(),
        cel::ExecutionError::UnsupportedKeyType(value) => {
            format!("cannot use {} as a key", cel_type_phrase(value))
        }
        cel::ExecutionError::ValuesNotComparable(a, b) => {
            format!(
                "cannot compare {} to {}",
                cel_type_phrase(a),
                cel_type_phrase(b)
            )
        }
        cel::ExecutionError::UnsupportedBinaryOperator(op, a, b) => {
            let symbol = binary_operator_symbol(op);
            format!(
                "cannot apply '{symbol}' to {} and {}{}",
                cel_type_phrase(a),
                cel_type_phrase(b),
                one_kind_hint(symbol, a, b)
            )
        }
        cel::ExecutionError::NotSupportedAsMethod { method, target } => {
            format!("cannot call '{method}' on {}", cel_type_phrase(target))
        }
        cel::ExecutionError::UnsupportedTargetType { target } => {
            format!("cannot use {} this way", cel_type_phrase(target))
        }
        cel::ExecutionError::DuplicateKey(value) => {
            format!("duplicate key: {}", repr_key(value))
        }
        cel::ExecutionError::UnsupportedFieldSelect(field, target_type_name) => {
            format!(
                "cannot select field {} on {}",
                repr_key(field),
                type_name_phrase(target_type_name)
            )
        }
        // `a op b` overflowing CEL's 64-bit `int`/`uint` -- cof's own
        // text for the same failure (`celpy`'s `OverflowError`/
        // `ValueError`, caught by `_StateEvaluator::multiplication`
        // and the `_+_`/`_-_` overrides alike) names neither the
        // operator nor the operands, so this doesn't either.
        cel::ExecutionError::Overflow(..) => "return error for overflow".to_string(),
        // `in`'s own two mismatch errors (`equality::strict_in_fn`) and
        // `matches()`'s, carried as this function's own `FunctionError`
        // specifically so they surface verbatim here rather than through
        // `cel`'s generic `"Error executing function '...': ..."` wrapping.
        cel::ExecutionError::FunctionError { function, message }
            if function == equality::STRICT_IN || function == re2::MATCHES =>
        {
            message.clone()
        }
        // `int()`/`uint()` of a double that is none of theirs
        // (`core/cel_eval.py::_outside_of`).
        cel::ExecutionError::FunctionError { function, message }
            if message
                .strip_prefix(function.as_str())
                .is_some_and(|rest| rest.starts_with("() goes from ")) =>
        {
            message.clone()
        }
        other => other.to_string(),
    }
}

/// What to write instead of `a symbol b`, where one is a whole number and the
/// other a decimal one (`core/cel_eval.py::one_kind_hint`); else nothing.
fn one_kind_hint(symbol: &str, a: &cel::Value, b: &cel::Value) -> &'static str {
    use cel::Value::{Float, Int, UInt};
    match (a, b) {
        (Int(_) | UInt(_), Float(_)) | (Float(_), Int(_) | UInt(_)) if symbol == "%" => {
            ". '%' is for whole numbers: write int(x) for a decimal x"
        }
        (Int(_) | UInt(_), Float(_)) | (Float(_), Int(_) | UInt(_)) => {
            ". Make both of one kind: double(x) for a whole number x, or 2.0 instead of 2"
        }
        _ => "",
    }
}

/// The `cel` crate's own internal operator name
/// (`vendor/cel/src/common/types/int.rs`'s own `unsupported_binary_operator`
/// call sites) as the CEL operator text, matching
/// `core/cel_eval.py::_CEL_RULE_SYMBOLS`'s own vocabulary -- never the
/// crate's own internal name, which names its own implementation, not
/// CEL's syntax.
fn binary_operator_symbol(op: &str) -> &str {
    match op {
        "add" => "+",
        "sub" => "-",
        "mul" => "*",
        "div" => "/",
        "rem" => "%",
        other => other,
    }
}

/// The path [`paths::UNSET_MARKER_FN`] carries, if *err* is the marker
/// error [`paths::mark_unset`]'s own replacement call raises when
/// evaluation actually reaches it — `None` for every other failure,
/// `cel`'s genuine evaluation errors included.
fn unset_marker_path(err: &cel::ExecutionError) -> Option<&str> {
    match err {
        cel::ExecutionError::FunctionError { function, message }
            if function == paths::UNSET_MARKER_FN =>
        {
            Some(message.as_str())
        }
        _ => None,
    }
}

/// A `value`/`meta`/`state` argument nested past
/// [`electricity_value::MAX_DEPTH`] (`convert.rs`'s own module docs) —
/// wrapped the same way a genuine evaluation failure is.
fn convert_depth_err(expr: &str) -> CelError {
    CelError {
        too_deeply_nested: true,
        ..CelError::new(
            expr,
            format!(
                "CEL evaluation failed for {}: nesting too deep",
                py_repr(expr)
            ),
        )
    }
}

fn convert_err(expr: &str, err: convert::ConvertError) -> CelError {
    match err {
        convert::ConvertError::Depth => convert_depth_err(expr),
    }
}

/// Python `bool(result)` applied to whatever a CEL expression evaluated
/// to: `if`/`while` always expect a CEL `bool`, but `evaluate_cel` coerces
/// generically rather than requiring one, so this does too.
fn truthy(value: &cel::Value) -> bool {
    match value {
        cel::Value::Bool(b) => *b,
        cel::Value::Int(n) => *n != 0,
        cel::Value::UInt(n) => *n != 0,
        cel::Value::Float(f) => *f != 0.0,
        cel::Value::String(s) => !s.is_empty(),
        cel::Value::Bytes(b) => !b.is_empty(),
        cel::Value::List(l) => !l.is_empty(),
        cel::Value::Map(m) => !m.map.is_empty(),
        cel::Value::Null => false,
        // `celtypes.DurationType` subclasses `datetime.timedelta`, whose
        // `__bool__` is "nonzero", not "always true" — a duration this
        // falsy is reachable (subtracting two equal timestamps).
        cel::Value::Duration(d) => !d.is_zero(),
        cel::Value::Timestamp(_)
        | cel::Value::Struct(_)
        | cel::Value::Opaque(_)
        | cel::Value::Function(..) => true,
    }
}

/// Evaluates an `if`/`while` CEL expression against `state`, and returns
/// a bool.
///
/// An unset `state.` path the expression reads unguarded makes the whole
/// expression `false` (a warning is logged naming the path, through the
/// `log` facade — nothing swallows it), unless `strict` is `true`, which
/// turns the same case into `Err`. `has(...)` always exempts the path it
/// names, strict or not, and so does a comparison with the word `null`, for
/// which such a path is `null`.
///
/// # Errors
///
/// An empty/over-long/unparseable expression, an unknown function, or a
/// genuine evaluation failure (a real type error, calling a method on the
/// wrong type) all return `Err`. A malformed expression never silently
/// evaluates to `false` — that would be indistinguishable from a
/// legitimately false condition.
pub fn evaluate_condition(expr: &str, state: &Value, strict: bool) -> Result<bool, CelError> {
    match evaluate_condition_inner(expr, state, strict, "condition is false")? {
        ConditionOutcome::Value { value, .. } => Ok(truthy(&value)),
        ConditionOutcome::Unset(_) => Ok(false),
    }
}

/// Which path, if any, the unset-path rule named for *expr* against
/// *state* -- the same evaluation [`evaluate_condition`] runs, except it
/// returns the marker's own path instead of collapsing it into `false`.
/// Not part of the public evaluator API: exists so the CEL golden corpus
/// can pin, across both engines, which path the rule names, not only
/// the resulting bool.
///
/// # Errors
///
/// Every failure [`evaluate_condition`] raises on, raises here too.
#[doc(hidden)]
pub fn unset_path(expr: &str, state: &Value, strict: bool) -> Result<Option<String>, CelError> {
    match evaluate_condition_inner(expr, state, strict, "condition is false")? {
        ConditionOutcome::Value { .. } => Ok(None),
        ConditionOutcome::Unset(path) => Ok(Some(path)),
    }
}

/// Evaluates a `cel` tool expression against *state* and returns its
/// result as a JSON-shaped [`Value`] -- the `cel` tool's own evaluator
/// (`plugins/cel.py::evaluate_cel_value`, issue #723). The same binding
/// (`state`) and the same absent-state rule as [`evaluate_condition`],
/// except the result is the expression's own value
/// ([`convert::to_json`]) rather than coerced to a bool: an unguarded
/// `state.` path that is unset makes the result [`Value::None`] (JSON
/// `null`), with a warning naming the path, unless `strict`.
///
/// # Errors
///
/// Every failure [`evaluate_condition`] raises on, raises here too, plus
/// [`convert::to_json`]'s own failure for a result JSON cannot carry
/// (bytes, a non-finite double, or anything else with no JSON form), and one
/// for a result with a number of *state* that CEL has rounded.
pub fn evaluate_value(expr: &str, state: &Value, strict: bool) -> Result<Value, CelError> {
    match evaluate_condition_inner(expr, state, strict, "value is null")? {
        ConditionOutcome::Value { value, read } => kept(expr, value, std::iter::once(&read)),
        ConditionOutcome::Unset(_) => Ok(Value::None),
    }
}

/// *result* of *expr* as JSON, for somebody who keeps it. *given* is what the
/// expression has read.
fn kept<'a>(
    expr: &str,
    result: cel::Value,
    given: impl Iterator<Item = &'a Value>,
) -> Result<Value, CelError> {
    convert::refuse_rounded(&result, given).map_err(|message| {
        CelError::new(
            expr,
            format!("CEL evaluation failed for {}: {message}", py_repr(expr)),
        )
    })?;
    convert::to_json(result).map_err(|message| {
        CelError::new(
            expr,
            format!(
                "CEL expression {} has no JSON value: {message}",
                py_repr(expr)
            ),
        )
    })
}

/// [`evaluate_condition`]'s own result, before the unset-path rule's
/// path is collapsed into a plain `false` (or, for [`evaluate_value`],
/// `null`) -- shared by every caller so the rule's decision is computed
/// once, carrying the raw [`cel::Value`] result rather than an
/// already-coerced bool so [`evaluate_value`] can convert it to JSON
/// instead of applying [`truthy`].
enum ConditionOutcome {
    /// *read* is the part of the state that the expression reads.
    Value {
        value: cel::Value,
        read: Value,
    },
    Unset(String),
}

fn evaluate_condition_inner(
    expr: &str,
    state: &Value,
    strict: bool,
    unset_outcome: &str,
) -> Result<ConditionOutcome, CelError> {
    check_length(expr)?;
    check_pre_parse_safety(expr)?;
    let env = stdlib_env();
    let program = compile(&env, expr)?;
    // Checked once, right after parsing, before anything -- the
    // unset-path short-circuit below included -- evaluates this tree,
    // matching `core/cel_eval.py::_compile`'s own placement exactly
    // (`nesting.rs`'s module docs). Never logged: Circuitry's own
    // `_compile` raises this one without a `logger.error` call of its
    // own either -- unlike every genuine evaluation failure below,
    // which `core/cel_eval.py::evaluate_cel` does log, this is caught
    // by `_evaluate_in_state`'s *first* `try`, around `_compile`
    // itself, which only re-raises.
    check_nesting_depth(expr, &program)?;

    let collected = paths::collect_state_paths(program.expression());

    // Narrowed to what the expression actually reads (`_project` in
    // `core/cel_eval.py`): converting is cheaper for a large `state` than
    // a handful of paths warrant.
    let projected_state = if collected.reads_whole_state {
        state.clone()
    } else {
        paths::project(state, &collected.paths)
    };

    let mut tree = program.expression().clone();
    paths::answer_null(&mut tree, &[("state", state)]);
    paths::rewrite(&mut tree);
    // Each unguarded `state.` occurrence that is unset against the state
    // this evaluation actually uses becomes a call to
    // `paths::UNSET_MARKER_FN`, carrying its own path -- decided per
    // occurrence, after `rewrite`, rather than structurally over every
    // path before evaluating at all (issue #657): `has(...)`, `?:`,
    // `&&`/`||` and `all`/`exists` already guard a marked read exactly
    // the way `cel`'s own evaluator (`objects.rs`) evaluates those
    // constructs, so the absent-state rule below applies only if the
    // whole expression's own result turns out to be the marker's error.
    paths::mark_unset(&mut tree, &projected_state);

    let mut ctx = Context::with_env(Arc::clone(&env));
    ordering::register(&mut ctx);
    equality::register(&mut ctx);
    indexing::register(&mut ctx);
    macros::register(&mut ctx);
    paths::register(&mut ctx);
    let converted_state = convert::to_cel(&projected_state).map_err(|e| {
        // `core/cel_eval.py::evaluate_cel`'s own `compiled.context(ctx)`
        // (which calls `_to_cel`) runs *inside* the same `try` block as the
        // evaluation below, under the same `logger.error("... %s",
        // expr, exc)` -- logged from the *raw* cause (`exc`), not the
        // wrapped exception, so this logs `e` itself, not the
        // `CelError` it becomes, to avoid doubling the `"CEL evaluation
        // failed for ..."` prefix.
        log::error!("CEL evaluation failed for expr {}: {e}", py_repr(expr));
        convert_err(expr, e)
    })?;
    ctx.add_variable_from_value("state", converted_state);
    if let Some(message) = reserved_call_message(program.expression()) {
        // Same `logger.error` celpy's own evaluation failure below gets
        // (module docs on `reserved_call_message`): celpy's undeclared-
        // reference `KeyError` only ever surfaces from
        // `compiled.runner.evaluate`, the same call the genuine
        // `Value::resolve` failure right below is caught from.
        log::error!(
            "CEL evaluation failed for expr {}: {message}",
            py_repr(expr)
        );
        return Err(CelError::new(
            expr,
            format!("CEL evaluation failed for {}: {message}", py_repr(expr)),
        ));
    }
    let result = match cel::Value::resolve(&tree, &ctx) {
        Ok(result) => result,
        Err(e) => {
            if let Some(path) = unset_marker_path(&e) {
                if strict {
                    return Err(CelError::new(
                        expr,
                        format!(
                            "CEL expression {} reads unset state path {} and is marked strict.",
                            py_repr(expr),
                            py_repr(path)
                        ),
                    ));
                }
                log::warn!(
                    "CEL expression {} reads unset state path {}; {unset_outcome}",
                    py_repr(expr),
                    py_repr(path)
                );
                return Ok(ConditionOutcome::Unset(path.to_string()));
            }
            // `core/cel_eval.py::evaluate_cel`'s own `logger.error("CEL
            // evaluation failed for expr %r: %s", expr, exc)` -- an
            // `if`/`while` condition's genuine evaluation failure, not
            // the absent-state case above (that one only ever warns).
            // `evaluate_expect`'s own identical-looking error below
            // never logs this: `core/cel_eval.py::evaluate_cel_expect`
            // doesn't either.
            let text = evaluation_error_text(&e);
            log::error!("CEL evaluation failed for expr {}: {text}", py_repr(expr));
            return Err(CelError::new(
                expr,
                format!("CEL evaluation failed for {}: {text}", py_repr(expr)),
            ));
        }
    };
    Ok(ConditionOutcome::Value {
        value: result,
        read: projected_state,
    })
}

/// Evaluates a tool/use `expect:` CEL expression and returns a bool.
///
/// Three root bindings, not one: `value` and `meta` are this effect's own
/// result, and `state` is the full run state, exactly as
/// [`evaluate_condition`] binds it. Unlike `evaluate_condition`, an
/// unresolved path here — `value.prompt_id` on a value with no such key —
/// raises the same as any other evaluation failure; there is no
/// absent-path-is-false convention for `expect:` (runtime-semantics.md
/// §4.4/§9, Quirk Q6). Only `value.prompt_id == null` is answered.
///
/// # Errors
///
/// Same as [`evaluate_condition`], plus an unresolved `value`/`meta`/
/// `state` path.
pub fn evaluate_expect(
    expr: &str,
    value: &Value,
    meta: &Value,
    state: &Value,
) -> Result<bool, CelError> {
    let result = evaluate_bound(
        expr,
        [("value", value), ("meta", meta), ("state", state)].into_iter(),
    )?;
    Ok(truthy(&result))
}

/// *expr*'s result as JSON, with each of *names* bound by itself instead of
/// the state: a field's `when` in a form reads the answers before it
/// (`core/cel_eval.py`'s `evaluate_cel_names`).
///
/// # Errors
///
/// Same as [`evaluate_expect`], plus a result that has no JSON value or a number
/// of *names* that CEL has rounded.
pub fn evaluate_names<'a>(
    expr: &str,
    names: impl Iterator<Item = (&'a str, &'a Value)>,
) -> Result<Value, CelError> {
    let names: Vec<(&str, &Value)> = names.collect();
    let result = evaluate_bound(expr, names.iter().copied())?;
    kept(expr, result, names.iter().map(|(_, value)| *value))
}

fn evaluate_bound<'a>(
    expr: &str,
    names: impl Iterator<Item = (&'a str, &'a Value)>,
) -> Result<cel::Value, CelError> {
    check_length(expr)?;
    check_pre_parse_safety(expr)?;
    let env = stdlib_env();
    let program = compile(&env, expr)?;
    check_nesting_depth(expr, &program)?;

    let names: Vec<(&str, &Value)> = names.collect();
    let mut tree = program.expression().clone();
    paths::answer_null(&mut tree, &names);
    paths::rewrite(&mut tree);

    let mut ctx = Context::with_env(Arc::clone(&env));
    ordering::register(&mut ctx);
    equality::register(&mut ctx);
    indexing::register(&mut ctx);
    macros::register(&mut ctx);
    for (name, value) in names {
        ctx.add_variable_from_value(
            name,
            convert::to_cel(value).map_err(|e| convert_err(expr, e))?,
        );
    }
    // No logging here either, matching `evaluate_condition`'s own
    // check right before `cel::Value::resolve` below: celpy's
    // `evaluate_cel_expect` never calls `logger.error`.
    if let Some(message) = reserved_call_message(program.expression()) {
        return Err(CelError::new(
            expr,
            format!("CEL evaluation failed for {}: {message}", py_repr(expr)),
        ));
    }
    cel::Value::resolve(&tree, &ctx).map_err(|e| {
        let text = evaluation_error_text(&e);
        CelError::new(
            expr,
            format!("CEL evaluation failed for {}: {text}", py_repr(expr)),
        )
    })
}

/// Why a `mode: cel` expression failed electricity-compiler's
/// compile-time syntax check ([`validate_syntax`]) -- ported from
/// `core/cel_eval.py`'s `validate_cel_syntax`, minus the
/// `effect_path`/`label` context a caller (electricity-compiler's own
/// `state_ns` module) wraps around this error itself: that's
/// compiler-specific addressing context, not generic CEL, so it isn't
/// reproduced here -- see [`CelSyntaxError::is_parse_error`] for how a
/// caller reconstructs Python's own `"... . Expression: {expr!r}"` suffix,
/// present only on the parse-failure variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CelSyntaxError {
    Empty,
    TooLong(usize),
    /// The expression's own nesting depth, checked right after it
    /// parses, is over [`MAX_CEL_NESTING_DEPTH`] -- `cel`'s own parser
    /// hitting its internal recursion limit
    /// ([`is_parser_recursion_limit`]) on a bracket-heavy shape before
    /// ever producing a tree to check at all (issue #629), or the
    /// pre-parse safety backstop ([`nesting::MAX_SAFETY_CHAIN_DEPTH`]'s
    /// own module docs) catching a chain shape deep enough to
    /// overflow this crate's own stack before `cel::Env::compile` is
    /// ever called. All three are worded, and treated, identically:
    /// `core/cel_eval.py::_compile` raises the same one line regardless
    /// of which construct type, or which of the three mechanisms,
    /// caught the expression. Deliberately excluded from
    /// [`CelSyntaxError::is_parse_error`] -- Circuitry's own text for
    /// this case has no `"Expression: ..."` suffix either.
    TooDeeplyNested,
    Parse(String),
}

impl CelSyntaxError {
    /// Whether a caller should append Python's own `". Expression:
    /// {expr!r}"` suffix (`core/cel_eval.py`'s own `validate_cel_syntax`
    /// only appends it for an expression that fails to parse, not for
    /// the empty/too-long cases, which already show the whole problem
    /// without quoting the expression back). [`CelSyntaxError::TooDeeplyNested`]
    /// is deliberately excluded too -- Circuitry's own uncaught
    /// exception for that shape has no such suffix either.
    pub fn is_parse_error(&self) -> bool {
        matches!(self, CelSyntaxError::Parse(_))
    }
}

impl CelSyntaxError {
    fn from_compile_error(expr: &str, e: &cel::ParseErrors) -> CelSyntaxError {
        let text = parse_error_text(expr, e);
        if is_parser_recursion_limit(&text) {
            CelSyntaxError::TooDeeplyNested
        } else {
            CelSyntaxError::Parse(text)
        }
    }
}

impl fmt::Display for CelSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CelSyntaxError::Empty => write!(f, "expression is empty."),
            CelSyntaxError::TooLong(len) => write!(
                f,
                "expression is too long ({len} chars, max {MAX_EXPR_LENGTH})."
            ),
            CelSyntaxError::TooDeeplyNested => write!(
                f,
                "expression is nested too deeply (limit {})",
                nesting::MAX_CEL_NESTING_DEPTH
            ),
            CelSyntaxError::Parse(msg) => write!(f, "expression does not parse ({msg})."),
        }
    }
}

impl std::error::Error for CelSyntaxError {}

/// Compile-time syntax check for a single `mode: cel` expression: the
/// 4096-character limit, an empty/whitespace-only expression, and
/// whether it parses -- `core/cel_eval.py`'s `validate_cel_syntax`,
/// minus the `effect_path`/`label`/`effect_name` context a caller wraps
/// around this error itself (see [`CelSyntaxError`]'s own docs for why
/// that context isn't reproduced in this crate).
///
/// # Errors
///
/// [`CelSyntaxError::Empty`]/[`CelSyntaxError::TooLong`]/
/// [`CelSyntaxError::Parse`] mirror Python's own three raises, in the
/// same order (empty is checked before length, matching
/// `core/cel_eval.py`'s own `if not expr ... ; if len(expr) > ...`).
/// [`CelSyntaxError::TooDeeplyNested`] has a real Python counterpart
/// (`core/cel_eval.py::_compile`'s own explicit depth check, run at
/// exactly this point -- right after parsing, before anything else);
/// [`CelSyntaxError::TooDeeplyNestedForSafety`] has none at all (see
/// their own docs).
pub fn validate_syntax(expr: &str) -> Result<(), CelSyntaxError> {
    if expr.trim().is_empty() {
        return Err(CelSyntaxError::Empty);
    }
    let len = expr.chars().count();
    if len > MAX_EXPR_LENGTH {
        return Err(CelSyntaxError::TooLong(len));
    }
    // A safety-only backstop against this call's own `env.compile`
    // genuinely overflowing this crate's stack on a chain shape --
    // not a parity check (`nesting.rs`'s module docs). Its own count
    // never undercounts the real check below, so this is worded and
    // classified exactly the same way.
    if nesting::safety_upper_bound(expr) > nesting::MAX_SAFETY_CHAIN_DEPTH {
        return Err(CelSyntaxError::TooDeeplyNested);
    }
    let program = parsed(expr).map_err(|e| CelSyntaxError::from_compile_error(expr, &e))?;
    if nesting::exceeds_max_nesting_depth(program.expression(), program.source_info()) {
        return Err(CelSyntaxError::TooDeeplyNested);
    }
    Ok(())
}

/// Every `state.` path *expr* reads, from the parse tree -- including
/// one that appears only as a `has(...)` argument (a guard is still a
/// reference) -- ported from `core/cel_eval.py`'s `state_paths`.
///
/// Deliberately has no length pre-check, matching Python's own
/// `state_paths`, which calls straight into `_compile` with none either
/// (only `evaluate_cel`/`evaluate_cel_expect`/`validate_cel_syntax`
/// check length) -- callers that need the length cap enforced too
/// (none do today: `core/state_ns.py`'s `validate_cel_expr` calls
/// `state_paths` to police the `state.<namespace>` grammar, and
/// separately calls `validate_cel_syntax`, which does check it) get it
/// from [`validate_syntax`] instead.
///
/// # Errors
///
/// An expression that doesn't parse returns `Err`, the same way
/// `core/cel_eval.py`'s own `state_paths` raises `CelValidationError` --
/// a caller checking only `state.<namespace>` usage, not syntax, is
/// expected to swallow this (`core/state_ns.py`'s own `validate_cel_expr`
/// does exactly that: `except CelError: return`); syntax is a separate
/// check, via [`validate_syntax`].
pub fn state_paths(expr: &str) -> Result<Vec<String>, CelError> {
    check_pre_parse_safety(expr)?;
    let env = stdlib_env();
    let program = compile(&env, expr)?;
    check_nesting_depth(expr, &program)?;
    Ok(paths::collect_state_paths(program.expression())
        .paths
        .into_iter()
        .map(|p| p.path)
        .collect())
}

/// Every `state.` path *expr* reads, with the bytes of *expr* it is written
/// in (issue #1024), in source order. A macro names its argument more than
/// once in the parse tree; here each place comes once.
///
/// # Errors
///
/// An expression that doesn't parse returns `Err`, the same way
/// [`state_paths`] does.
pub fn state_reads(expr: &str) -> Result<Vec<(String, std::ops::Range<usize>)>, CelError> {
    check_pre_parse_safety(expr)?;
    let program = parsed(expr).map_err(|e| compile_err(expr, &e))?;
    check_nesting_depth(expr, &program)?;
    let info = program.source_info();
    let mut reads: Vec<(String, std::ops::Range<usize>)> = Vec::new();
    for read in paths::collect_state_paths(program.expression()).paths {
        let (Some((start, _)), Some((_, dot))) =
            (info.offset_for(read.ids.0), info.offset_for(read.ids.1))
        else {
            continue;
        };
        // A selection's own place is its dot; the name may follow white space.
        let last = read.path.rsplit('.').next().unwrap_or_default();
        let after_dot = dot as usize + 1;
        let Some(name) = expr.get(after_dot..).and_then(|rest| rest.find(last)) else {
            continue;
        };
        let end = after_dot + name + last.len();
        reads.push((read.path, start as usize..end));
    }
    reads.sort_by_key(|(_, place)| place.start);
    reads.dedup();
    Ok(reads)
}

/// Every free identifier *expr* reads, in source order -- ported from
/// `core/cel_eval.py`'s `free_identifiers`, the check-time input
/// `electricity-compiler`'s own `state_ns::validate_cel_expr` uses the
/// same way `core/state_ns.py`'s own version does.
///
/// # Errors
///
/// An expression that doesn't parse returns `Err`, the same way
/// [`state_paths`] does.
pub fn free_identifiers(expr: &str) -> Result<Vec<String>, CelError> {
    check_pre_parse_safety(expr)?;
    let env = stdlib_env();
    let program = compile(&env, expr)?;
    check_nesting_depth(expr, &program)?;
    Ok(paths::free_identifiers(program.expression()))
}

/// [`state_paths`] and [`free_identifiers`] of one parse, for a check that
/// needs both.
///
/// # Errors
///
/// Same as [`state_paths`].
pub fn state_paths_and_free_identifiers(
    expr: &str,
) -> Result<(Vec<String>, Vec<String>), CelError> {
    check_pre_parse_safety(expr)?;
    let program = parsed(expr).map_err(|e| compile_err(expr, &e))?;
    check_nesting_depth(expr, &program)?;
    let paths = paths::collect_state_paths(program.expression()).paths;
    let free = paths::free_identifiers(program.expression());
    Ok((paths.into_iter().map(|p| p.path).collect(), free))
}

/// Every `state.`-rooted path *expr* reads (raw, `state.`-prefixed,
/// [`state_paths`]'s own shape, guarded or not -- [`evaluate_condition`]'s
/// own `project` call narrows by this same, unfiltered list, not just
/// the unguarded subset [`paths::first_unresolved`] checks), plus
/// whether *expr* also reads `state` as a whole value -- everything a
/// caller needs to narrow a `state` it hasn't built yet down to only
/// what this expression could ever use, the same decision
/// [`evaluate_condition`]'s own `project`/`reads_whole_state` branch
/// makes internally, but available *before* a caller ever materializes
/// a `state` to narrow (issue #463: a caller that already has to build
/// `state` from a live, mutable store rather than from an existing
/// `Value` can use this to build only the narrowed form directly,
/// never the whole thing). [`state_paths`] returns less (both the
/// guarded flag and `reads_whole_state` are dropped) and exists for a
/// different caller (`core/state_ns.py`'s own grammar check).
///
/// # Errors
///
/// Same as [`state_paths`].
pub fn condition_paths(expr: &str) -> Result<ConditionPaths, CelError> {
    check_pre_parse_safety(expr)?;
    let env = stdlib_env();
    let program = compile(&env, expr)?;
    check_nesting_depth(expr, &program)?;
    let collected = paths::collect_state_paths(program.expression());
    Ok(ConditionPaths {
        paths: collected.paths.into_iter().map(|p| p.path).collect(),
        reads_whole_state: collected.reads_whole_state,
    })
}

/// [`condition_paths`]'s own result.
#[derive(Debug, Clone, Default)]
pub struct ConditionPaths {
    /// Every `state.`-rooted path *expr* reads, raw and unfiltered (see
    /// [`condition_paths`]'s own doc comment for why this keeps a
    /// `has()`-guarded path too).
    pub paths: Vec<String>,
    /// Whether *expr* also reads `state` as a whole value
    /// (`size(state)`, say) -- when `true`, no projection could narrow
    /// what the expression might read, so a caller must build the
    /// whole `state` instead of projecting by `paths`.
    pub reads_whole_state: bool,
}

/// The `values`/`unset` a CEL `if`/`while` condition's own `decision`
/// line (#628) records: every path [`condition_paths`] returns, in
/// order, split into what *state* (the same narrowed-or-whole value
/// [`evaluate_condition`] itself evaluates against) has a value for
/// and what it doesn't -- `Value::None` counts as unset, the same
/// absent-reads-empty rule this crate's own evaluation already
/// applies. A path that *expr* only compares with `null` is `null` in
/// `values` instead: that is what the comparison has read. A duplicate path (the same `state.` read occurring twice
/// in *expr*) is reported once, at its first occurrence. An
/// expression that reads `state` as a whole
/// ([`ConditionPaths::reads_whole_state`]) records `{"state": state}`
/// instead, with nothing unset -- no projection could narrow it.
///
/// Ports `core/cel_eval.py::decision_inputs`.
///
/// # Errors
///
/// Same as [`condition_paths`].
pub fn decision_inputs(expr: &str, state: &Value) -> Result<(Value, Vec<String>), CelError> {
    check_pre_parse_safety(expr)?;
    let program = compile(&stdlib_env(), expr)?;
    check_nesting_depth(expr, &program)?;
    let collected = paths::collect_state_paths(program.expression());
    if collected.reads_whole_state {
        let mut whole = electricity_value::Dict::new();
        whole.insert(Value::Str("state".to_string()), state.clone());
        return Ok((Value::Dict(whole), Vec::new()));
    }
    let read_as_null = |path: &str| {
        let names: Vec<&str> = path.split('.').collect();
        collected
            .paths
            .iter()
            .all(|read| read.path != path || read.asked_for_null)
            && paths::is_not_there(&names, &[("state", state)])
    };
    let mut values = electricity_value::Dict::new();
    let mut unset = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for path in collected.paths.iter().map(|read| read.path.as_str()) {
        if !seen.insert(path) {
            continue;
        }
        match decision_input_value(path, state) {
            Some(value) => {
                values.insert(Value::Str(path.to_string()), value);
            }
            None if read_as_null(path) => {
                values.insert(Value::Str(path.to_string()), Value::None);
            }
            None => unset.push(path.to_string()),
        }
    }
    Ok((Value::Dict(values), unset))
}

/// *path* (a dotted `state.`-rooted chain) resolved against *state*,
/// `None` when some segment is missing, an intermediate isn't a
/// `Value::Dict`, or the final value is `Value::None` -- the same
/// "nothing there" rule `paths::resolves` applies internally, but
/// returning the value itself rather than a bool.
fn decision_input_value(path: &str, state: &Value) -> Option<Value> {
    let mut current = state;
    for part in path.split('.').skip(1) {
        let Value::Dict(dict) = current else {
            return None;
        };
        current = dict.get(&Value::Str(part.to_string()))?;
    }
    if current.is_none() {
        None
    } else {
        Some(current.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    fn dict(pairs: Vec<(&str, Value)>) -> Value {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(d)
    }

    #[test]
    fn simple_equality() {
        let state = dict(vec![("input", dict(vec![("ok", Value::Bool(true))]))]);
        assert_eq!(
            evaluate_condition("state.input.ok == true", &state, false),
            Ok(true)
        );
    }

    #[test]
    fn empty_expression_rejected() {
        let err = evaluate_condition("", &Value::Dict(Dict::new()), false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL expression is empty; nothing to evaluate."
        );
    }

    #[test]
    fn whitespace_expression_rejected() {
        let err = evaluate_condition("   ", &Value::Dict(Dict::new()), false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL expression is empty; nothing to evaluate."
        );
    }

    #[test]
    fn too_long_expression_rejected() {
        let expr = "state.x == 'a'".to_string() + &" && state.x == 'a'".repeat(500);
        assert!(expr.chars().count() > MAX_EXPR_LENGTH);
        let err = evaluate_condition(&expr, &Value::Dict(Dict::new()), false).unwrap_err();
        assert!(err.to_string().contains("too long"));
    }

    #[test]
    fn absent_path_is_false_by_default() {
        let state = Value::Dict(Dict::new());
        assert_eq!(
            evaluate_condition("state.prime.typo.value == 1", &state, false),
            Ok(false)
        );
    }

    #[test]
    fn absent_path_raises_under_strict() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("state.prime.tick.value <= 10", &state, true).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("state.prime.tick.value"));
        assert!(message.contains("strict"));
    }

    #[test]
    fn an_unset_path_past_the_nesting_limit_is_the_nesting_error_not_false() {
        // The nesting-depth check runs right after parsing, before the
        // unset-path rule ever gets a chance to decide the result, so a
        // nesting failure past the limit wins over an unset read it
        // might also contain. `state.input.x` is never set here, and
        // the chain is one past MAX_CEL_NESTING_DEPTH.
        let state = Value::Dict(Dict::new());
        let expr = format!("state.input.x{}", "+1".repeat(MAX_CEL_NESTING_DEPTH + 1));
        let err = evaluate_condition(&expr, &state, false).unwrap_err();
        assert!(err.is_too_deeply_nested());
    }

    #[test]
    fn an_unset_path_past_the_nesting_limit_is_the_nesting_error_even_under_strict() {
        let state = Value::Dict(Dict::new());
        let expr = format!("state.input.x{}", "+1".repeat(MAX_CEL_NESTING_DEPTH + 1));
        let err = evaluate_condition(&expr, &state, true).unwrap_err();
        assert!(err.is_too_deeply_nested());
        assert!(!err.to_string().contains("strict"));
    }

    #[test]
    fn has_guard_is_exempt() {
        let empty = Value::Dict(Dict::new());
        let present = dict(vec![("input", dict(vec![("n", Value::from(5_i64))]))]);
        let expr = "has(state.input.n) && state.input.n > 1";
        assert_eq!(evaluate_condition(expr, &present, false), Ok(true));
        assert_eq!(evaluate_condition(expr, &empty, false), Ok(false));
    }

    #[test]
    fn has_guard_tolerates_a_doubly_missing_path() {
        // `state` has no "input" key at all, not just a missing "n" --
        // `cel`'s own has() only guards its *last* segment, so without
        // rewriting `has(...)` into a literal (`paths::rewrite`) this
        // raises `NoSuchKey` instead of letting `has()` report `false`
        // the way cel-python's own (whole-chain) `has()` does.
        let empty = Value::Dict(Dict::new());
        let expr = "!has(state.input.n) || state.input.n > 1";
        assert_eq!(evaluate_condition(expr, &empty, false), Ok(true));
    }

    #[test]
    fn has_does_not_leak_a_fabricated_parent_into_a_later_read() {
        // A prior version of this fix made `has()` work by inserting
        // empty dicts into a clone of `state` so `cel`'s own, less
        // graceful `has()` wouldn't hit a missing key — and that
        // fabricated `{}` leaked into every other read of the same path,
        // including a second `has()` on a longer chain through it.
        let empty = Value::Dict(Dict::new());
        let expr = "!has(state.a.b) || has(state.a.b.c)";
        assert_eq!(evaluate_condition(expr, &empty, false), Ok(true));
    }

    #[test]
    fn has_on_a_disabled_node_is_false_not_an_error() {
        // A disabled node writes `{"value": None}`; has() selecting a
        // further field through that `None` is exactly the case `cel`'s
        // own has() raises `NoSuchKey`/an overload error on instead of
        // returning `false` the way cel-python's does.
        let state = dict(vec![(
            "prime",
            dict(vec![("x", dict(vec![("value", Value::None)]))]),
        )]);
        assert_eq!(
            evaluate_condition("has(state.prime.x.value.price)", &state, false),
            Ok(false)
        );
    }

    #[test]
    fn ternary_guard_reaches_the_untaken_branch_instead_of_the_rule() {
        let present = dict(vec![(
            "input",
            dict(vec![("a", dict(vec![("q", Value::from(1_i64))]))]),
        )]);
        let expr = "has(state.input.a.b) ? state.input.a.b.c : 'fallback'";
        assert_eq!(
            evaluate_condition(expr, &present, false),
            Ok(true) // truthy('fallback')
        );
    }

    #[test]
    fn false_ternarys_untaken_branch_never_reads_the_unset_path() {
        let empty = Value::Dict(Dict::new());
        let expr = "false ? state.input.x.y : 'fallback'";
        assert_eq!(evaluate_condition(expr, &empty, false), Ok(true));
    }

    #[test]
    fn two_unset_reads_in_or_names_the_right_hand_one() {
        let empty = Value::Dict(Dict::new());
        let expr = "state.input.x.y == 1 || state.input.z.w == 1";
        assert_eq!(evaluate_condition(expr, &empty, false), Ok(false));
        assert_eq!(
            unset_path(expr, &empty, false),
            Ok(Some("state.input.z.w".to_string()))
        );
    }

    #[test]
    fn or_with_true_on_the_right_wins_over_the_errored_left() {
        let empty = Value::Dict(Dict::new());
        let expr = "state.input.x.y == 1 || true";
        assert_eq!(evaluate_condition(expr, &empty, false), Ok(true));
        assert_eq!(unset_path(expr, &empty, false), Ok(None));
    }

    #[test]
    fn exists_deciding_element_wins_over_an_errored_one() {
        let state = dict(vec![(
            "input",
            dict(vec![(
                "items",
                Value::List(vec![Value::from(1_i64), Value::from(2_i64)]),
            )]),
        )]);
        let expr = "state.input.items.exists(i, i == 2 || state.input.z.y == 1)";
        assert_eq!(evaluate_condition(expr, &state, false), Ok(true));
        assert_eq!(unset_path(expr, &state, false), Ok(None));
    }

    #[test]
    fn map_literal_with_an_unset_value_is_unchanged() {
        let empty = Value::Dict(Dict::new());
        let expr = "{'k': state.input.missing}";
        assert_eq!(evaluate_condition(expr, &empty, false), Ok(false));
        assert_eq!(
            unset_path(expr, &empty, false),
            Ok(Some("state.input.missing".to_string()))
        );
    }

    #[test]
    fn strict_ternary_guarded_read_does_not_raise() {
        let present = dict(vec![(
            "input",
            dict(vec![("a", dict(vec![("q", Value::from(1_i64))]))]),
        )]);
        let expr = "has(state.input.a.b) ? state.input.a.b.c == 1 : true";
        assert_eq!(evaluate_condition(expr, &present, true), Ok(true));
    }

    #[test]
    fn strict_false_and_short_circuit_does_not_raise() {
        let empty = Value::Dict(Dict::new());
        assert_eq!(
            evaluate_condition("false && state.input.z == 1", &empty, true),
            Ok(false)
        );
    }

    #[test]
    fn strict_deciding_or_with_true_does_not_raise() {
        let state = dict(vec![("input", dict(vec![("force", Value::Bool(true))]))]);
        let expr = "state.prime.tick.value.price <= 10 || state.input.force";
        assert_eq!(evaluate_condition(expr, &state, true), Ok(true));
    }

    #[test]
    fn free_identifiers_bare_namespace() {
        assert_eq!(
            free_identifiers("input.x == 1").unwrap(),
            vec!["input".to_string()]
        );
    }

    #[test]
    fn free_identifiers_type_names_and_two_arg_all_are_free_of_their_own_names() {
        assert_eq!(
            free_identifiers("type(1) == int && [1, 2].all(i, i > 0)").unwrap(),
            vec!["int".to_string()]
        );
    }

    #[test]
    fn free_identifiers_reduce_binds_nothing() {
        // `cel`'s own `reduce` macro is dropped entirely from this
        // crate's registration (`macros::register`), so the compiled
        // call is an undeclared `reduce`, a function name, never an
        // identifier -- `r`/`i` inside it are, since nothing binds them.
        assert_eq!(
            free_identifiers("[0, 1, 2].reduce(r, i, 0, r + 2 * i + 1)").unwrap(),
            vec![
                "r".to_string(),
                "i".to_string(),
                "r".to_string(),
                "i".to_string()
            ]
        );
    }

    #[test]
    fn free_identifiers_three_argument_map_binds_nothing() {
        assert_eq!(
            free_identifiers("[1, 2, 3].map(i, i > 0, i * 2)").unwrap(),
            vec!["i".to_string(), "i".to_string(), "i".to_string()]
        );
    }

    #[test]
    fn free_identifiers_nested_macros_accumulate_and_shadow() {
        let expr = "state.input.rows.all(r, r.items.exists(r, r > 0))";
        assert_eq!(free_identifiers(expr).unwrap(), vec!["state".to_string()]);
    }

    #[test]
    fn free_identifiers_message_construction_type_name_counts() {
        assert_eq!(
            free_identifiers("Msg{f: 1} == 1").unwrap(),
            vec!["Msg".to_string()]
        );
    }

    #[test]
    fn free_identifiers_function_and_method_names_are_not_identifiers() {
        assert_eq!(
            free_identifiers("size(state.a) > 0 && state.a.startsWith('x')").unwrap(),
            vec!["state".to_string(), "state".to_string()]
        );
    }

    #[test]
    fn free_identifiers_first_name_in_source_order() {
        assert_eq!(
            free_identifiers("unit == 1 && stat == 2").unwrap(),
            vec!["unit".to_string(), "stat".to_string()]
        );
    }

    #[test]
    fn free_identifiers_strips_a_leading_dot() {
        assert_eq!(
            free_identifiers(".unit.text == 1").unwrap(),
            vec!["unit".to_string()]
        );
    }

    #[test]
    fn free_identifiers_leading_dot_escapes_a_macro_variables_binding() {
        assert_eq!(
            free_identifiers("state.input.items.all(v, .v > 0)").unwrap(),
            vec!["state".to_string(), "v".to_string()]
        );
    }

    #[test]
    fn unset_path_is_none_for_an_ordinary_result() {
        let state = dict(vec![("a", Value::from(1_i64))]);
        assert_eq!(unset_path("state.a == 1", &state, false), Ok(None));
    }

    #[test]
    fn a_whole_number_outside_of_64_bits_counts_as_a_double() {
        let wei = Value::from("12000000000000000000".parse::<BigInt>().unwrap());
        let state = dict(vec![("wei", wei.clone())]);
        let none = dict(vec![]);
        assert_eq!(
            evaluate_condition("state.wei > 1e18", &state, false),
            Ok(true)
        );
        assert_eq!(
            evaluate_expect("value == 2", &Value::from(2_i64), &none, &state),
            Ok(true)
        );
        assert_eq!(
            evaluate_value("state.wei / 1e18", &state, false),
            Ok(Value::Float(12.0))
        );
        let refused = "the result has 12000000000000000000, and CEL can only pass on whole \
                       numbers up to 9223372036854775807 exactly. Take it from the step \
                       itself, with a tag or with from:";
        assert_eq!(
            evaluate_value("[state.wei]", &state, false)
                .unwrap_err()
                .to_string(),
            format!("CEL evaluation failed for '[state.wei]': {refused}")
        );
        assert_eq!(
            evaluate_names("wei", [("wei", &wei)].into_iter())
                .unwrap_err()
                .to_string(),
            format!("CEL evaluation failed for 'wei': {refused}")
        );
    }

    #[test]
    fn a_literal_outside_of_64_bits_says_what_to_write() {
        for (expr, says) in [
            (
                "1 == 12000000000000000000",
                "12000000000000000000 is too large for CEL, where a whole number goes from \
                 -9223372036854775808 to 9223372036854775807. Write 1.2e19 or \
                 12000000000000000000.0",
            ),
            (
                "1 == -0x8000000000000001",
                "-0x8000000000000001 is too large for CEL, where a whole number goes from \
                 -9223372036854775808 to 9223372036854775807. Write -9.223372036854775809e18 \
                 or -9223372036854775809.0",
            ),
        ] {
            assert_eq!(
                validate_syntax(expr),
                Err(CelSyntaxError::Parse(says.to_string()))
            );
        }
        // Another error beside it stays what the parser says.
        let Err(CelSyntaxError::Parse(text)) = validate_syntax("12000000000000000000 + ]") else {
            panic!("expected a parse error");
        };
        assert!(text.contains("Syntax error"), "{text}");
    }

    #[test]
    fn a_whole_and_a_decimal_number_compare() {
        let state = dict(vec![("n", Value::from(1_i64))]);
        assert_eq!(evaluate_condition("state.n < 1.5", &state, false), Ok(true));
    }

    #[test]
    fn same_numeric_type_ordering_still_works() {
        let state = dict(vec![("n", Value::from(1_i64))]);
        assert_eq!(evaluate_condition("state.n < 2", &state, false), Ok(true));
    }

    #[test]
    fn strict_message_matches_python_repr_for_a_quoted_expression() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("state.prime.tick.value == 'open'", &state, true).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL expression \"state.prime.tick.value == 'open'\" reads unset state path \
             'state.prime.tick.value' and is marked strict."
        );
    }

    #[test]
    fn heterogeneous_equality() {
        let state = Value::Dict(Dict::new());
        assert_eq!(evaluate_condition("1 == true", &state, false), Ok(false));
        assert_eq!(evaluate_condition("1 == 1.0", &state, false), Ok(true));
        assert_eq!(evaluate_condition("'a' == 1", &state, false), Ok(false));
    }

    #[test]
    fn none_and_date_dict_keys_collapse_and_stay_reachable_via_in() {
        // Matches `_to_cel`'s own collapse (confirmed against the real
        // evaluator): a `None` key and a bare `date` key both convert
        // to Python's `None`, so a plain dict assignment overwrites
        // down to one entry -- `size()` counts it once, `null in m` is
        // `true`, and a literal `m[null]` still raises (`cel::Value::
        // Null` has no `Key` conversion, matching `celtypes.MapType`'s
        // own key-type check).
        use chrono::NaiveDate;
        let mut d = Dict::new();
        d.insert(Value::None, Value::from(1_i64));
        d.insert(
            Value::Date(NaiveDate::from_ymd_opt(2020, 1, 1).unwrap()),
            Value::from(2_i64),
        );
        let state = dict(vec![("m", Value::Dict(d))]);
        assert_eq!(
            evaluate_condition("size(state.m) == 1", &state, false),
            Ok(true)
        );
        assert_eq!(
            evaluate_condition("null in state.m", &state, false),
            Ok(true)
        );
        assert!(evaluate_condition("state.m[null] == 2", &state, false).is_err());
    }

    #[test]
    fn zero_duration_is_falsy() {
        // `celtypes.DurationType` subclasses `datetime.timedelta`, whose
        // `__bool__` is "nonzero" — `bool(timedelta(0))` is `False`, not
        // always `True` the way every other non-numeric CEL type is here.
        use chrono::{NaiveDate, NaiveDateTime};
        let t = |hour: u32| -> Value {
            let naive: NaiveDateTime = NaiveDate::from_ymd_opt(2020, 1, 1)
                .unwrap()
                .and_hms_opt(hour, 0, 0)
                .unwrap();
            Value::DateTime(naive, None)
        };
        let state = dict(vec![("a", t(10)), ("b", t(10))]);
        assert_eq!(
            evaluate_condition("state.a - state.b", &state, false),
            Ok(false)
        );
        let state = dict(vec![("a", t(11)), ("b", t(10))]);
        assert_eq!(
            evaluate_condition("state.a - state.b", &state, false),
            Ok(true)
        );
    }

    #[test]
    fn expect_raises_on_unresolved_path() {
        let value = Value::Dict(Dict::new());
        let meta = Value::Dict(Dict::new());
        let state = Value::Dict(Dict::new());
        assert!(evaluate_expect("has(value.prompt_id)", &value, &meta, &state).is_ok());
        assert!(evaluate_expect("value.prompt_id == 1", &value, &meta, &state).is_err());
    }

    #[test]
    fn expect_binds_value_meta_and_state() {
        let value = dict(vec![("prompt_id", Value::from(1_i64))]);
        let meta = dict(vec![("ok", Value::Bool(true))]);
        let state = dict(vec![("input", dict(vec![("n", Value::from(2_i64))]))]);
        let expr = "value.prompt_id == 1 && meta.ok && state.input.n == 2";
        assert_eq!(evaluate_expect(expr, &value, &meta, &state), Ok(true));
    }

    #[test]
    fn unknown_function_raises() {
        let state = dict(vec![("a", Value::from(1_i64))]);
        assert!(evaluate_condition("nope(state.a)", &state, false).is_err());
    }

    #[test]
    fn undeclared_identifier_is_one_line_in_evaluate_condition() {
        let err = evaluate_condition("unit == 1", &Value::Dict(Dict::new()), false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL evaluation failed for 'unit == 1': undeclared reference to 'unit'"
        );
    }

    #[test]
    fn undeclared_function_is_one_line_in_evaluate_condition() {
        let err = evaluate_condition("nope(1) == 1", &Value::Dict(Dict::new()), false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL evaluation failed for 'nope(1) == 1': undeclared reference to 'nope'"
        );
    }

    #[test]
    fn undeclared_method_is_one_line_in_evaluate_condition() {
        let err =
            evaluate_condition("'a'.nope() == 1", &Value::Dict(Dict::new()), false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL evaluation failed for \"'a'.nope() == 1\": undeclared reference to 'nope'"
        );
    }

    #[test]
    fn undeclared_reference_is_one_line_in_evaluate_expect() {
        let value = Value::from(1_i64);
        let meta = Value::Dict(Dict::new());
        let state = Value::Dict(Dict::new());
        let err = evaluate_expect("nope(value)", &value, &meta, &state).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL evaluation failed for 'nope(value)': undeclared reference to 'nope'"
        );
    }

    #[test]
    fn negative_list_index_wraps_from_the_end() {
        let state = dict(vec![(
            "h",
            Value::List(vec![
                dict(vec![("s", Value::Str("x".into()))]),
                dict(vec![("s", Value::Str("done".into()))]),
            ]),
        )]);
        assert_eq!(
            evaluate_condition("state.h[-1].s == 'done'", &state, false),
            Ok(true)
        );
    }

    #[test]
    fn double_list_index_raises() {
        let state = dict(vec![(
            "l",
            Value::List(vec![Value::from(1_i64), Value::from(2_i64)]),
        )]);
        assert!(evaluate_condition("state.l[0.0] == 1", &state, false).is_err());
    }

    fn index_error_test_state() -> Value {
        dict(vec![
            (
                "m",
                dict(vec![
                    ("a", Value::from(1_i64)),
                    (
                        "b",
                        Value::List(vec![Value::from(1_i64), Value::from(2_i64)]),
                    ),
                ]),
            ),
            (
                "l",
                Value::List(vec![
                    Value::from(1_i64),
                    Value::from(2_i64),
                    Value::from(3_i64),
                ]),
            ),
            ("n", Value::from(5_i64)),
        ])
    }

    #[test]
    fn missing_string_key_names_the_key_not_the_map() {
        let state = index_error_test_state();
        let err = evaluate_condition(r#"state.m['zz'] == 1"#, &state, true).unwrap_err();
        assert!(err.to_string().ends_with("no such key: 'zz'"));
    }

    #[test]
    fn missing_int_key_names_the_key_not_the_map() {
        let state = index_error_test_state();
        let err = evaluate_condition("state.m[7] == 1", &state, true).unwrap_err();
        assert!(err.to_string().ends_with("no such key: 7"));
    }

    #[test]
    fn dot_access_missing_key_is_worded_the_same_as_bracket_indexing() {
        let value = dict(vec![("present", Value::from(1_i64))]);
        let err = evaluate_expect(
            "value.missing_key == 1",
            &value,
            &Value::Dict(Dict::new()),
            &Value::Dict(Dict::new()),
        )
        .unwrap_err();
        assert!(err.to_string().ends_with("no such key: 'missing_key'"));
    }

    #[test]
    fn list_index_out_of_range_names_the_index_not_the_list() {
        let state = index_error_test_state();
        let err = evaluate_condition("state.l[5] == 1", &state, true).unwrap_err();
        assert!(err.to_string().ends_with("list index out of range: 5"));
    }

    #[test]
    fn list_indexed_by_a_string_names_both_types() {
        let state = index_error_test_state();
        let err = evaluate_condition(r#"state.l['a'] == 1"#, &state, true).unwrap_err();
        assert!(
            err.to_string()
                .ends_with("cannot index a list with a string")
        );
    }

    #[test]
    fn int_indexed_by_an_int_names_both_types() {
        let state = index_error_test_state();
        let err = evaluate_condition("state.n[0] == 1", &state, true).unwrap_err();
        assert!(err.to_string().ends_with("cannot index an int with an int"));
    }

    #[test]
    fn division_by_zero_is_one_word_not_a_value_dump() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("1 / 0 == 1", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("division by zero"));
    }

    #[test]
    fn modulus_by_zero_is_one_word_not_a_value_dump() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("1 % 0 == 1", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("modulus by zero"));
    }

    #[test]
    fn no_index_key_or_division_error_text_contains_a_container_dump() {
        let state = index_error_test_state();
        let exprs = [
            r#"state.m['zz'] == 1"#,
            "state.m[7] == 1",
            "state.l[5] == 1",
            r#"state.l['a'] == 1"#,
            "state.n[0] == 1",
            "1 / 0 == 1",
            "1 % 0 == 1",
        ];
        for expr in exprs {
            let err = evaluate_condition(expr, &state, true).unwrap_err();
            let text = err.to_string();
            assert!(!text.contains("Map("), "{expr}: {text}");
            assert!(!text.contains("List("), "{expr}: {text}");
            assert!(!text.contains("String("), "{expr}: {text}");
            assert!(!text.contains("Int("), "{expr}: {text}");
        }
    }

    #[test]
    fn negative_index_is_unaffected() {
        let state = index_error_test_state();
        assert_eq!(
            evaluate_value("state.l[-1]", &state, true),
            Ok(Value::from(3_i64))
        );
    }

    #[test]
    fn float_division_by_zero_is_unaffected() {
        let state = Value::Dict(Dict::new());
        assert_eq!(
            evaluate_condition("1.0 / 0.0 == 1.0", &state, false),
            Ok(false)
        );
    }

    #[test]
    fn int_overflow_is_return_error_for_overflow() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("9223372036854775807 + 1 == 1", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("return error for overflow"));
    }

    #[test]
    fn int_multiplication_overflow_is_return_error_for_overflow() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("9223372036854775807 * 2 == 1", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("return error for overflow"));
    }

    #[test]
    fn uint_overflow_is_return_error_for_overflow() {
        let state = Value::Dict(Dict::new());
        let err =
            evaluate_condition("18446744073709551615u + 1u == 1u", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("return error for overflow"));
    }

    #[test]
    fn uint_multiplication_overflow_is_return_error_for_overflow() {
        let state = Value::Dict(Dict::new());
        let err =
            evaluate_condition("18446744073709551615u * 2u == 1u", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("return error for overflow"));
    }

    #[test]
    fn duplicate_map_literal_key_names_the_key() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("{'a': 1, 'a': 2}.a == 1", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("duplicate key: 'a'"));
    }

    #[test]
    fn invalid_map_literal_key_type_names_the_type_not_the_contents() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("{[1]: 2} == {}", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("cannot use a list as a key"));
    }

    #[test]
    fn field_selection_on_a_non_map_names_the_field_and_the_type() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("[1, 2].zz == 1", &state, false).unwrap_err();
        assert!(
            err.to_string()
                .ends_with("cannot select field 'zz' on a list")
        );
    }

    #[test]
    fn in_with_a_non_iterable_container_names_the_operator_and_the_types() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("5 in 5", &state, false).unwrap_err();
        assert!(
            err.to_string()
                .ends_with("cannot apply 'in' to an int and an int")
        );
    }

    #[test]
    fn in_with_a_mismatched_element_type_keeps_cofs_own_bare_text() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_condition("1 in ['a']", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("no such overload"));
    }

    #[test]
    fn map_key_of_a_mismatched_integer_type_names_the_type_not_a_miss() {
        // A map whose own key is an `int`, not a `string` -- `dict`'s
        // own helper always builds string keys, so this one is built
        // directly against the real `Dict`/`Value` types instead.
        let mut inner = electricity_value::Dict::new();
        inner.insert(Value::from(1_i64), Value::from(1_i64));
        let state = dict(vec![("m", Value::Dict(inner))]);
        let uint_err = evaluate_condition("state.m[1u] == 1", &state, true).unwrap_err();
        assert!(
            uint_err
                .to_string()
                .ends_with("cannot index a map with a uint")
        );
        let bool_err = evaluate_condition("state.m[true] == 1", &state, true).unwrap_err();
        assert!(
            bool_err
                .to_string()
                .ends_with("cannot index a map with a bool")
        );
        // An absent numeric value, with no exact-type collision at all,
        // is still a plain miss.
        let miss_err = evaluate_condition("state.m[5u] == 1", &state, true).unwrap_err();
        assert!(miss_err.to_string().ends_with("no such key: 5"));
    }

    #[test]
    fn validate_syntax_accepts_a_well_formed_expression() {
        assert_eq!(validate_syntax("state.input.ok == true"), Ok(()));
    }

    #[test]
    fn validate_syntax_rejects_empty() {
        assert_eq!(validate_syntax(""), Err(CelSyntaxError::Empty));
        assert_eq!(validate_syntax("   "), Err(CelSyntaxError::Empty));
        assert_eq!(
            validate_syntax("").unwrap_err().to_string(),
            "expression is empty."
        );
    }

    #[test]
    fn validate_syntax_rejects_too_long() {
        let expr = "state.x == 'a'".to_string() + &" && state.x == 'a'".repeat(500);
        let err = validate_syntax(&expr).unwrap_err();
        assert!(matches!(err, CelSyntaxError::TooLong(_)));
        assert!(err.to_string().contains("too long"));
        assert!(!err.is_parse_error());
    }

    #[test]
    fn validate_syntax_rejects_a_malformed_expression() {
        let err = validate_syntax("state.a ==").unwrap_err();
        assert!(matches!(err, CelSyntaxError::Parse(_)));
        assert!(err.to_string().starts_with("expression does not parse ("));
        assert!(err.is_parse_error());
    }

    #[test]
    fn validate_syntax_rejects_a_too_deep_member_chain_with_the_limit_in_the_text() {
        let expr = format!("state{}", ".a".repeat(MAX_CEL_NESTING_DEPTH + 1));
        let err = validate_syntax(&expr).unwrap_err();
        assert_eq!(err, CelSyntaxError::TooDeeplyNested);
        assert_eq!(
            err.to_string(),
            format!("expression is nested too deeply (limit {MAX_CEL_NESTING_DEPTH})")
        );
        assert!(!err.is_parse_error());
    }

    #[test]
    fn validate_syntax_rejects_deep_paren_nesting_around_a_short_accessor_the_same_way() {
        // Issue #629's own example: 150 pairs of parens around a short
        // accessor is well past MAX_CEL_NESTING_DEPTH on its own, and
        // trips `cel`'s own parser recursion limit (96) before this
        // crate's own `check_nesting_depth` ever gets a tree to walk --
        // worded exactly the same as the member-chain case above,
        // never the raw parser dump or the whole expression quoted back.
        let expr = format!("{}state.input.missing{}", "(".repeat(150), ")".repeat(150));
        let err = validate_syntax(&expr).unwrap_err();
        assert_eq!(err, CelSyntaxError::TooDeeplyNested);
        assert_eq!(
            err.to_string(),
            format!("expression is nested too deeply (limit {MAX_CEL_NESTING_DEPTH})")
        );
        assert!(!err.is_parse_error());
    }

    #[test]
    fn evaluate_condition_rejects_deep_paren_nesting_the_same_clean_way() {
        let state = Value::Dict(Dict::new());
        let expr = format!("{}state.input.missing{}", "(".repeat(150), ")".repeat(150));
        let err = evaluate_condition(&expr, &state, false).unwrap_err();
        assert!(err.is_too_deeply_nested());
        assert!(err.to_string().ends_with(&format!(
            "expression is nested too deeply (limit {MAX_CEL_NESTING_DEPTH})"
        )));
        assert!(!err.to_string().contains("Recursion limit"));
    }

    #[test]
    fn validate_syntax_does_not_mistake_the_phrase_in_a_string_literal_for_the_limit() {
        // A genuine syntax error (a trailing `+` with nothing after
        // it) whose source happens to contain this exact phrase, in a
        // string literal `cel`'s own parser echoes back verbatim in
        // its snippet line -- never misread as hitting the parser's
        // own recursion limit itself, which only ever names it in the
        // error's own header, before that snippet (issue #629).
        let expr = "'Recursion limit of 5 exceeded' +";
        let err = validate_syntax(expr).unwrap_err();
        assert!(err.is_parse_error());
        assert_ne!(err, CelSyntaxError::TooDeeplyNested);
    }

    #[test]
    fn validate_syntax_accepts_a_member_chain_exactly_at_the_limit() {
        let expr = format!("state{}", ".a".repeat(MAX_CEL_NESTING_DEPTH));
        assert_eq!(validate_syntax(&expr), Ok(()));
    }

    #[test]
    fn validate_syntax_rejects_an_operator_chain_one_past_the_limit() {
        let expr = format!("0{}", "+1".repeat(MAX_CEL_NESTING_DEPTH + 1));
        let err = validate_syntax(&expr).unwrap_err();
        assert_eq!(err, CelSyntaxError::TooDeeplyNested);
    }

    #[test]
    fn validate_syntax_rejects_a_chain_past_the_compile_time_safety_backstop() {
        // Past the pre-parse safety backstop and the real limit alike:
        // one message, the same type, never a parse error, never the
        // expression quoted back.
        let expr = format!("0{}", "+1".repeat(nesting::MAX_SAFETY_CHAIN_DEPTH + 1));
        let err = validate_syntax(&expr).unwrap_err();
        assert_eq!(err, CelSyntaxError::TooDeeplyNested);
        assert!(!err.is_parse_error());
        assert!(!err.to_string().contains(&expr));
    }

    #[test]
    fn validate_syntax_rejects_a_long_or_chain_past_the_limit_too() {
        // Unlike electricity's own old, per-shape caps, `||` counts
        // the same as every other operator now (`nesting.rs`'s module
        // docs on why): it recurses in the parsed tree exactly the way
        // `+`/`&&`/a member-access link does, so a long run of it is
        // no more exempt from the explicit limit than any other shape.
        let expr = (0..=MAX_CEL_NESTING_DEPTH + 1)
            .map(|_| "true")
            .collect::<Vec<_>>()
            .join(" || ");
        let err = validate_syntax(&expr).unwrap_err();
        assert_eq!(err, CelSyntaxError::TooDeeplyNested);
    }

    #[test]
    fn validate_syntax_accepts_an_in_list_of_a_thousand_elements() {
        // Realistic and wide, not deep: a thousand independent,
        // shallow siblings must not be rejected just because there are
        // more of them than MAX_CEL_NESTING_DEPTH.
        let elements = (0..1000).map(|_| "-1").collect::<Vec<_>>().join(",");
        let expr = format!("state.input.x in [{elements}]");
        assert!(expr.chars().count() <= MAX_EXPR_LENGTH);
        assert_eq!(validate_syntax(&expr), Ok(()));
    }

    #[test]
    fn validate_syntax_accepts_a_thousand_sibling_single_element_lists() {
        let elements = (0..1000).map(|_| "[0]").collect::<Vec<_>>().join(",");
        let expr = format!("[{elements}]");
        assert!(expr.chars().count() <= MAX_EXPR_LENGTH);
        assert_eq!(validate_syntax(&expr), Ok(()));
    }

    #[test]
    fn state_paths_collects_has_guarded_and_plain_reads() {
        let paths = state_paths("has(state.input.n) && state.prime.x.value == 1").unwrap();
        assert_eq!(paths, vec!["state.input.n", "state.prime.x.value"]);
    }

    #[test]
    fn state_reads_gives_the_bytes_of_every_path_once() {
        let expr = "'é' != '' && has(state.input.n) && state.prime.x\n .value.all(i, i == state . prime.y)";
        let reads = state_reads(expr).unwrap();
        let written: Vec<(&str, &str)> = reads
            .iter()
            .map(|(path, place)| (path.as_str(), &expr[place.clone()]))
            .collect();
        assert_eq!(
            written,
            vec![
                ("state.input.n", "state.input.n"),
                ("state.prime.x.value", "state.prime.x\n .value"),
                ("state.prime.y", "state . prime.y"),
            ]
        );
        assert!(state_reads("state.a ==").is_err());
    }

    #[test]
    fn state_paths_errors_on_a_malformed_expression() {
        assert!(state_paths("state.a ==").is_err());
    }

    #[test]
    fn condition_paths_collects_has_guarded_and_plain_reads_too() {
        let collected = condition_paths("has(state.input.n) && state.prime.x.value == 1").unwrap();
        assert_eq!(
            collected.paths,
            vec!["state.input.n", "state.prime.x.value"]
        );
        assert!(!collected.reads_whole_state);
    }

    #[test]
    fn condition_paths_reports_a_whole_state_read() {
        let collected = condition_paths("size(state) == 2").unwrap();
        assert!(collected.paths.is_empty());
        assert!(collected.reads_whole_state);
    }

    #[test]
    fn condition_paths_errors_on_a_malformed_expression() {
        assert!(condition_paths("state.a ==").is_err());
    }

    #[test]
    fn decision_inputs_values_keyed_by_state_prefixed_path() {
        let state = dict(vec![("a", dict(vec![("b", Value::from(1_i64))]))]);
        let (values, unset) = decision_inputs("state.a.b == 1", &state).unwrap();
        assert_eq!(values, dict(vec![("state.a.b", Value::from(1_i64))]));
        assert!(unset.is_empty());
    }

    #[test]
    fn decision_inputs_unset_path_in_read_order() {
        let state = dict(vec![("a", Value::from(1_i64))]);
        let (values, unset) =
            decision_inputs("state.a == 1 && state.missing == 2", &state).unwrap();
        assert_eq!(values, dict(vec![("state.a", Value::from(1_i64))]));
        assert_eq!(unset, vec!["state.missing".to_string()]);
    }

    #[test]
    fn decision_inputs_none_value_counts_as_unset() {
        let state = dict(vec![("a", Value::None)]);
        for expr in ["state.a == 1", "state.a == null || state.a > 1"] {
            let (values, unset) = decision_inputs(expr, &state).unwrap();
            assert_eq!(values, Value::Dict(Dict::new()), "{expr}");
            assert_eq!(unset, vec!["state.a".to_string()], "{expr}");
        }
    }

    #[test]
    fn decision_inputs_of_a_path_only_compared_with_null_is_null() {
        let state = dict(vec![("a", Value::None), ("n", Value::from(1_i64))]);
        let expr = "state.a == null && null != state.b.c['d'] && state.n.x == null";
        let (values, unset) = decision_inputs(expr, &state).unwrap();
        assert_eq!(
            values,
            dict(vec![("state.a", Value::None), ("state.b.c", Value::None)])
        );
        assert_eq!(unset, vec!["state.n.x".to_string()]);
    }

    #[test]
    fn decision_inputs_duplicate_path_reported_once() {
        let state = dict(vec![("a", Value::from(5_i64))]);
        let (values, unset) = decision_inputs("state.a > 0 && state.a < 10", &state).unwrap();
        assert_eq!(values, dict(vec![("state.a", Value::from(5_i64))]));
        assert!(unset.is_empty());
    }

    #[test]
    fn decision_inputs_reads_whole_state_records_the_whole_state() {
        let state = dict(vec![("a", dict(vec![("b", Value::from(1_i64))]))]);
        let (values, unset) = decision_inputs("size(state) > 0", &state).unwrap();
        assert_eq!(values, dict(vec![("state", state.clone())]));
        assert!(unset.is_empty());
    }

    #[test]
    fn decision_inputs_errors_on_a_malformed_expression() {
        assert!(decision_inputs("state.a ==", &Value::Dict(Dict::new())).is_err());
    }

    #[test]
    fn matches_uses_the_regex_crate() {
        let state = dict(vec![(
            "input",
            dict(vec![("s", Value::Str("hello world".into()))]),
        )]);
        assert_eq!(
            evaluate_condition("state.input.s.matches('^h.*d$')", &state, false),
            Ok(true)
        );
    }
}

#[cfg(test)]
mod evaluate_value_tests {
    use super::*;
    use electricity_value::Dict;

    fn dict(pairs: Vec<(&str, Value)>) -> Value {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(d)
    }

    #[test]
    fn a_boolean_result() {
        let state = dict(vec![("input", dict(vec![("ok", Value::Bool(true))]))]);
        assert_eq!(
            evaluate_value("state.input.ok", &state, false),
            Ok(Value::Bool(true))
        );
    }

    #[test]
    fn a_list_result() {
        let state = Value::Dict(Dict::new());
        assert_eq!(
            evaluate_value("[1, 2, 3]", &state, false),
            Ok(Value::List(vec![
                Value::from(1_i64),
                Value::from(2_i64),
                Value::from(3_i64),
            ]))
        );
    }

    #[test]
    fn a_map_literal_result_keeps_its_source_order() {
        let state = Value::Dict(Dict::new());
        let Value::Dict(ref result) = evaluate_value("{'b': 2, 'a': 1}", &state, false).unwrap()
        else {
            panic!("expected a dict");
        };
        assert_eq!(
            result.keys().cloned().collect::<Vec<_>>(),
            vec![Value::from("b"), Value::from("a")]
        );
    }

    #[test]
    fn a_map_read_from_state_keeps_states_own_order() {
        let mut inner = Dict::new();
        inner.insert(Value::from("z"), Value::from(1_i64));
        inner.insert(Value::from("m"), Value::from(2_i64));
        inner.insert(Value::from("a"), Value::from(3_i64));
        let mut prime = Dict::new();
        prime.insert(Value::Str("gate".to_string()), Value::Dict(inner));
        let mut state_dict = Dict::new();
        state_dict.insert(Value::Str("prime".to_string()), Value::Dict(prime));
        let state = Value::Dict(state_dict);
        let Value::Dict(ref result) = evaluate_value("state.prime.gate", &state, false).unwrap()
        else {
            panic!("expected a dict");
        };
        assert_eq!(
            result.keys().cloned().collect::<Vec<_>>(),
            vec![Value::from("z"), Value::from("m"), Value::from("a")]
        );
    }

    #[test]
    fn a_map_nested_inside_a_list_keeps_its_own_order() {
        let state = Value::Dict(Dict::new());
        let Value::List(ref items) = evaluate_value("[{'y': 1, 'x': 2}]", &state, false).unwrap()
        else {
            panic!("expected a list");
        };
        let Value::Dict(ref inner) = items[0] else {
            panic!("expected a dict");
        };
        assert_eq!(
            inner.keys().cloned().collect::<Vec<_>>(),
            vec![Value::from("y"), Value::from("x")]
        );
    }

    #[test]
    fn a_map_nested_inside_a_map_keeps_its_own_order() {
        let state = Value::Dict(Dict::new());
        let Value::Dict(ref outer) =
            evaluate_value("{'outer': {'y': 1, 'x': 2}}", &state, false).unwrap()
        else {
            panic!("expected a dict");
        };
        let Value::Dict(ref inner) = outer[&Value::from("outer")] else {
            panic!("expected a dict");
        };
        assert_eq!(
            inner.keys().cloned().collect::<Vec<_>>(),
            vec![Value::from("y"), Value::from("x")]
        );
    }

    #[test]
    fn a_map_chosen_by_a_ternary_keeps_its_own_order() {
        let state = Value::Dict(Dict::new());
        let Value::Dict(ref result) =
            evaluate_value("true ? {'b': 1, 'a': 2} : {'x': 3}", &state, false).unwrap()
        else {
            panic!("expected a dict");
        };
        assert_eq!(
            result.keys().cloned().collect::<Vec<_>>(),
            vec![Value::from("b"), Value::from("a")]
        );
    }

    #[test]
    fn a_timestamp_result_is_an_iso_8601_string() {
        let state = Value::Dict(Dict::new());
        assert_eq!(
            evaluate_value("timestamp('2024-07-04T12:30:45Z')", &state, false),
            Ok(Value::from("2024-07-04T12:30:45Z"))
        );
    }

    #[test]
    fn a_duration_result_is_an_iso_8601_duration() {
        let state = Value::Dict(Dict::new());
        assert_eq!(
            evaluate_value("duration('90m')", &state, false),
            Ok(Value::from("PT1H30M"))
        );
    }

    #[test]
    fn an_unset_path_is_null_without_strict() {
        let state = Value::Dict(Dict::new());
        assert_eq!(
            evaluate_value("state.prime.missing.value", &state, false),
            Ok(Value::None)
        );
    }

    #[test]
    fn an_unset_path_raises_under_strict() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_value("state.prime.missing.value", &state, true).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("state.prime.missing.value"));
        assert!(message.contains("strict"));
    }

    #[test]
    fn bytes_have_no_json_form() {
        let state = Value::Dict(Dict::new());
        let err = evaluate_value("b'x'", &state, false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CEL expression \"b'x'\" has no JSON value: bytes have no JSON form; \
             convert them with string()"
        );
    }

    #[test]
    fn evaluate_value_shares_the_table_rows_with_evaluate_condition() {
        // The `cel` tool's own entry point (#735) shares this
        // evaluator, so its error texts follow the same table
        // (issue #629).
        let state = dict(vec![(
            "l",
            Value::List(vec![
                Value::from(1_i64),
                Value::from(2_i64),
                Value::from(3_i64),
            ]),
        )]);
        let err = evaluate_value("state.l[5]", &state, true).unwrap_err();
        assert!(err.to_string().ends_with("list index out of range: 5"));
        let err = evaluate_value("1 / 0", &state, false).unwrap_err();
        assert!(err.to_string().ends_with("division by zero"));
    }
}
