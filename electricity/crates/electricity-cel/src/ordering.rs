//! Ordering: where `cel`'s own semantics diverge from `cof`'s for `<`, `<=`,
//! `>` and `>=` (DESIGN.md §7.2).
//!
//! Two numbers compare as they are on the number line, whatever their kinds
//! are and without making a `double` of a whole one (issue #1263).
//!
//! A `bool` is another matter. Only `celtypes.IntType` decorates `<`, `<=`,
//! `>`, `>=` with `@type_matched`, so `state.n < true` (`n` an `int`) raises.
//! `UintType`/`DoubleType` never override ordering at all, leaving it to the
//! plain `int`/`float` comparison they subclass, which tolerates `bool`
//! (`BoolType` is a plain `int` subclass too): `1.5 > true` and `true < 1.5`
//! both hold. So that restriction is **asymmetric on the left operand as
//! written**, and `int` is the only side that enforces it.
//!
//! `cel`'s own comparer for each type (`common/types/*.rs`) is close but
//! not identical: a `NaN` `double` and a cross-type comparison it
//! doesn't itself support both raise
//! ([`cel::common::traits::Comparer::compare`]'s own doc comment), where
//! celpy's plain `float`/`int` comparison instead *resolves* a `NaN`
//! comparison to `false` — never raising — the same way plain Python
//! does. `cel`'s comparer also has no notion of `bool` ordering at all
//! (`common/types/bool.rs`'s `compare` only accepts another `bool`).
//! [`strict_cmp`] is accordingly a small, self-contained comparison
//! rather than a call into `cel`'s own: it adds the `int`-only asymmetry for `bool`,
//! `bool`-as-a-number tolerance and `NaN`-resolves-false behaviour celpy
//! has, while still rejecting what neither `cel` nor celpy ever ordered
//! (`null`, a `list`/`map`, two different non-numeric types).
//!
//! `<`/`<=`/`>`/`>=` are hardcoded special cases inside `cel`'s own
//! `Value::resolve_val` (`objects.rs`), dispatched by `call.func_name`
//! before any registered function gets a look — there is no override
//! hook for them the way there would be for an ordinary function. So
//! [`paths::rewrite`](crate::paths::rewrite) renames each occurrence to
//! one of the names below, which *are* ordinary registered functions
//! (`Context::add_function`, [`register`]), free to apply celpy's rules
//! before `cel`'s own dispatch ever runs.

use std::cmp::Ordering;

use cel::common::ast::operators;
use cel::common::types::Kind;
use cel::{Context, ExecutionError, FunctionContext, Value};

const STRICT_LT: &str = "__electricity_strict_lt";
const STRICT_LE: &str = "__electricity_strict_le";
const STRICT_GT: &str = "__electricity_strict_gt";
const STRICT_GE: &str = "__electricity_strict_ge";

/// The registered function name standing in for *func_name* if it is one
/// of `cel`'s own ordering operators, else `None` — anything else
/// (`_==_`, `_+_`, a plain function call) is left alone.
pub fn strict_function_name(func_name: &str) -> Option<&'static str> {
    match func_name {
        operators::LESS => Some(STRICT_LT),
        operators::LESS_EQUALS => Some(STRICT_LE),
        operators::GREATER => Some(STRICT_GT),
        operators::GREATER_EQUALS => Some(STRICT_GE),
        _ => None,
    }
}

/// Registers the functions [`strict_function_name`] renames operators to.
pub fn register(ctx: &mut Context) {
    ctx.add_function(STRICT_LT, strict_lt)
        .expect("name not already declared");
    ctx.add_function(STRICT_LE, strict_le)
        .expect("name not already declared");
    ctx.add_function(STRICT_GT, strict_gt)
        .expect("name not already declared");
    ctx.add_function(STRICT_GE, strict_ge)
        .expect("name not already declared");
}

fn not_comparable(a: &Value, b: &Value) -> ExecutionError {
    ExecutionError::ValuesNotComparable(a.clone(), b.clone())
}

/// `u` against `i`, the way `celtypes.UintType`'s own (undecorated,
/// plain-`int`-inherited) comparison would: if `u` doesn't fit in an
/// `i64`, it's greater than every possible `i64` — `cel`'s own
/// `common/types/uint.rs` resolves the same way.
fn uint_cmp_int(u: u64, i: i64) -> Ordering {
    i64::try_from(u)
        .map(|u_as_i| u_as_i.cmp(&i))
        .unwrap_or(Ordering::Greater)
}

/// `f` against *i*/*u*, cast to `f64` — matching `cel`'s own
/// `common/types/double.rs`, and celpy's plain `float` comparison. `None`
/// for a `NaN` operand, resolved to "false for every operator" by
/// [`strict_cmp`]'s caller, not an error.
fn float_cmp(f: f64, other: f64) -> Option<Ordering> {
    f.partial_cmp(&other)
}

/// `f` against *i*, exactly — unlike [`float_cmp`], which casts *i* to
/// `f64` first and so loses precision once `i` needs more than 53 bits
/// (`9007199254740993`, one above `2^53`, rounds to the same `f64` as
/// `9007199254740992.0`). Python's `float.__lt__`/`int.__lt__` compare
/// the two exactly, never rounding the `int` operand first.
/// `None` for a `NaN` *f*, same as [`float_cmp`].
fn float_cmp_i64(f: f64, i: i64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f < i64::MIN as f64 {
        return Some(Ordering::Less);
    }
    if f >= 9_223_372_036_854_775_808.0 {
        // `i64::MAX as f64` itself rounds *up* to `2^63`; this is the
        // correct exclusive upper bound for "definitely greater".
        return Some(Ordering::Greater);
    }
    // `f` is within `i64`'s range, so truncating it towards negative
    // infinity and converting *that* integral value to `i64` is exact.
    let floor = f.floor();
    let truncated = floor as i64;
    match truncated.cmp(&i) {
        Ordering::Equal if floor == f => Some(Ordering::Equal),
        Ordering::Equal => Some(Ordering::Greater),
        other => Some(other),
    }
}

/// [`float_cmp_i64`]'s counterpart for an unsigned *u*.
fn float_cmp_u64(f: f64, u: u64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f < 0.0 {
        return Some(Ordering::Less);
    }
    if f >= 18_446_744_073_709_551_616.0 {
        // `u64::MAX as f64` rounds up to `2^64`; same reasoning as
        // `float_cmp_i64`'s upper bound.
        return Some(Ordering::Greater);
    }
    let floor = f.floor();
    let truncated = floor as u64;
    match truncated.cmp(&u) {
        Ordering::Equal if floor == f => Some(Ordering::Equal),
        Ordering::Equal => Some(Ordering::Greater),
        other => Some(other),
    }
}

/// *a op b*'s ordering, or `None` if a `NaN` double participated (no
/// ordering holds, but unlike an incomparable pair this isn't an error —
/// every comparison operator simply answers `false`, matching celpy's
/// plain `float` behaviour, `cel`'s own `common/types/double.rs`
/// raising instead).
///
/// # Errors
///
/// `null`, a `list`/`map`/`struct`, or two genuinely incomparable types
/// (a `string` against a `bytes`, say) all raise — `cel` and celpy agree
/// on that much. An `int` against a `bool` also raises, but only when the
/// `int` is the left operand, matching celpy's asymmetry (`ordering.rs`'s
/// module doc).
fn strict_cmp(a: &Value, b: &Value) -> Result<Option<Ordering>, ExecutionError> {
    use Value::*;
    match (a, b) {
        (Null, _) | (_, Null) => Err(not_comparable(a, b)),

        // An `int` on the left takes every number and no `bool`; the other
        // numeric types, and `bool`, are tolerant in both directions.
        (Int(x), Int(y)) => Ok(Some(x.cmp(y))),
        (Int(x), UInt(y)) => Ok(Some(uint_cmp_int(*y, *x).reverse())),
        (Int(x), Float(y)) => Ok(float_cmp_i64(*y, *x).map(Ordering::reverse)),
        (Int(_), _) => Err(not_comparable(a, b)),

        (UInt(x), UInt(y)) => Ok(Some(x.cmp(y))),
        (UInt(x), Int(y)) => Ok(Some(uint_cmp_int(*x, *y))),
        (UInt(x), Float(y)) => Ok(float_cmp_u64(*y, *x).map(Ordering::reverse)),
        (UInt(x), Bool(y)) => Ok(Some(uint_cmp_int(*x, *y as i64))),

        (Float(x), Float(y)) => Ok(float_cmp(*x, *y)),
        (Float(x), Int(y)) => Ok(float_cmp_i64(*x, *y)),
        (Float(x), UInt(y)) => Ok(float_cmp_u64(*x, *y)),
        (Float(x), Bool(y)) => Ok(float_cmp(*x, *y as i64 as f64)),

        (Bool(x), Bool(y)) => Ok(Some(x.cmp(y))),
        (Bool(x), Int(y)) => Ok(Some((*x as i64).cmp(y))),
        (Bool(x), UInt(y)) => Ok(Some(uint_cmp_int(*y, *x as i64).reverse())),
        (Bool(x), Float(y)) => Ok(float_cmp(*x as i64 as f64, *y)),

        (String(x), String(y)) => Ok(Some(x.cmp(y))),
        (Bytes(x), Bytes(y)) => Ok(Some(x.cmp(y))),
        (Timestamp(x), Timestamp(y)) => Ok(Some(x.cmp(y))),
        (Duration(x), Duration(y)) => Ok(Some(x.cmp(y))),

        _ => Err(not_comparable(a, b)),
    }
}

/// Whether *kind* never orders at all, in `cel` or in celpy — `null`, a
/// `list`/`map`/`struct`. Every registered function below checks this
/// against both arguments' [`Kind`]s, cheap to read off a borrowed
/// `&dyn Val` with no conversion, *before* ever calling
/// [`Value::try_from`] on either one (issue #400): a container operand
/// always raises here regardless of its contents, so there is never a
/// reason to pay for converting one, let alone the whole thing, just to
/// find that out.
fn never_orders(kind: Kind) -> bool {
    matches!(kind, Kind::NullType | Kind::List | Kind::Map | Kind::Struct)
}

/// [`strict_cmp`], reading both arguments directly off *ftx* rather than
/// through the `cel` crate's own `Arguments` extractor, which would
/// convert both eagerly through [`Value::try_from`] — expensive for a
/// `list`/`map` — even though [`never_orders`] already decides a
/// container operand without looking at it at all.
fn strict_cmp_from_context(ftx: &FunctionContext) -> Result<Option<Ordering>, ExecutionError> {
    if ftx.args.len() != 2 {
        return Err(ExecutionError::invalid_argument_count(2, ftx.args.len()));
    }
    let a_ref = ftx.args[0].as_ref();
    let b_ref = ftx.args[1].as_ref();
    if never_orders(a_ref.get_type().kind()) || never_orders(b_ref.get_type().kind()) {
        return Err(not_comparable(
            &Value::try_from(a_ref)?,
            &Value::try_from(b_ref)?,
        ));
    }
    let a = Value::try_from(a_ref)?;
    let b = Value::try_from(b_ref)?;
    strict_cmp(&a, &b)
}

fn strict_lt(ftx: &FunctionContext) -> Result<Value, ExecutionError> {
    Ok(Value::Bool(
        strict_cmp_from_context(ftx)? == Some(Ordering::Less),
    ))
}

fn strict_le(ftx: &FunctionContext) -> Result<Value, ExecutionError> {
    Ok(Value::Bool(matches!(
        strict_cmp_from_context(ftx)?,
        Some(Ordering::Less) | Some(Ordering::Equal)
    )))
}

fn strict_gt(ftx: &FunctionContext) -> Result<Value, ExecutionError> {
    Ok(Value::Bool(
        strict_cmp_from_context(ftx)? == Some(Ordering::Greater),
    ))
}

fn strict_ge(ftx: &FunctionContext) -> Result<Value, ExecutionError> {
    Ok(Value::Bool(matches!(
        strict_cmp_from_context(ftx)?,
        Some(Ordering::Greater) | Some(Ordering::Equal)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths;
    use std::sync::Arc;

    fn eval(expr: &str) -> Result<Value, String> {
        let env = Arc::new(cel::Env::stdlib());
        let program = env.compile(expr).unwrap();
        let mut tree = program.expression().clone();
        paths::rewrite(&mut tree);
        let mut ctx = Context::with_env(Arc::clone(&env));
        register(&mut ctx);
        Value::resolve(&tree, &ctx).map_err(|e| e.to_string())
    }

    #[test]
    fn same_type_ordering_still_works() {
        assert_eq!(eval("1 < 2"), Ok(Value::Bool(true)));
        assert_eq!(eval("2.0 <= 2.0"), Ok(Value::Bool(true)));
    }

    #[test]
    fn int_on_the_left_compares_with_every_number() {
        assert_eq!(eval("1 < 1.5"), Ok(Value::Bool(true)));
        assert_eq!(eval("1 > 1.5"), Ok(Value::Bool(false)));
        assert_eq!(eval("2 <= 2.0"), Ok(Value::Bool(true)));
        assert_eq!(eval("2 < 1u"), Ok(Value::Bool(false)));
        assert_eq!(eval("-1 < 18446744073709551615u"), Ok(Value::Bool(true)));
        // Two different numbers that are the same `f64`.
        assert_eq!(
            eval("9007199254740993 > 9007199254740992.0"),
            Ok(Value::Bool(true))
        );
        assert_eq!(
            eval("9223372036854775807 < 9223372036854775808.0"),
            Ok(Value::Bool(true))
        );
    }

    #[test]
    fn int_against_bool_raises() {
        assert!(eval("2 > true").is_err());
    }

    #[test]
    fn uint_or_double_on_the_left_compares_with_every_number() {
        assert_eq!(eval("1.5 > 1"), Ok(Value::Bool(true)));
        assert_eq!(eval("1u < 2"), Ok(Value::Bool(true)));
    }

    #[test]
    fn string_ordering_is_unaffected() {
        assert_eq!(eval("'a' < 'b'"), Ok(Value::Bool(true)));
    }

    #[test]
    fn bytes_ordering_works() {
        // A previous version of this fell back to
        // `Value::partial_cmp`, which has no `Bytes` arm.
        assert_eq!(eval("b'a' < b'b'"), Ok(Value::Bool(true)));
        assert_eq!(eval("b'ab' <= b'ab'"), Ok(Value::Bool(true)));
    }

    #[test]
    fn null_ordering_raises() {
        // `Value::partial_cmp` returned `Some(Equal)` for
        // `(Null, Null)`, making `null <= null` `true` where celpy (and
        // plain `cel`) raise.
        assert!(eval("null <= null").is_err());
        assert!(eval("null < 1").is_err());
        assert!(eval("1 < null").is_err());
    }

    #[test]
    fn bool_against_a_number_is_tolerant() {
        // `BoolType` is a plain `int` subclass with no
        // ordering override in celpy, so it behaves like one on either
        // side, unlike `int` itself.
        assert_eq!(eval("true < 2"), Ok(Value::Bool(true)));
        assert_eq!(eval("1.5 > true"), Ok(Value::Bool(true)));
        assert_eq!(eval("true < 1.5"), Ok(Value::Bool(true)));
        assert_eq!(eval("1u > true"), Ok(Value::Bool(false)));
        assert_eq!(eval("true < 1u"), Ok(Value::Bool(false)));
    }

    #[test]
    fn float_against_a_big_int_compares_exactly() {
        // `9007199254740993` (one above `2^53`) rounds to the
        // same `f64` as `9007199254740992.0` under a naive cast, making
        // `<` wrongly `false` instead of `true`.
        assert_eq!(
            eval("9007199254740992.0 < 9007199254740993"),
            Ok(Value::Bool(true))
        );
        assert_eq!(
            eval("9007199254740992.0 < 9007199254740992"),
            Ok(Value::Bool(false))
        );
        assert_eq!(
            eval("18446744073709551615u > 18446744073709550000.0"),
            Ok(Value::Bool(true))
        );
    }

    #[test]
    fn nan_resolves_every_comparison_to_false_without_raising() {
        // celpy's plain `float` comparison never raises for a
        // `NaN` operand; `cel`'s own comparer does.
        let nan = f64::NAN;
        let env = Arc::new(cel::Env::stdlib());
        let program = env.compile("state.n < 1.0").unwrap();
        let mut tree = program.expression().clone();
        paths::rewrite(&mut tree);
        let mut ctx = Context::with_env(Arc::clone(&env));
        register(&mut ctx);
        ctx.add_variable_from_value("state", {
            let mut map = indexmap::IndexMap::new();
            map.insert(
                cel::objects::Key::String(std::sync::Arc::new("n".to_string())),
                Value::Float(nan),
            );
            Value::Map(cel::objects::Map {
                map: std::sync::Arc::new(map),
            })
        });
        assert_eq!(Value::resolve(&tree, &ctx), Ok(Value::Bool(false)));
    }
}
