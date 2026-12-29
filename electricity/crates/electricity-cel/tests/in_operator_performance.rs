//! Issue #400: both `state.l.filter(x, x in state.l)` and
//! `state.l.filter(x, state.l[0] == 0)` over a wide list rebuilt a fresh
//! `Value::List`/`Value::Map` from the whole container on *every* call
//! `cel` made into this crate's own `in`/`[]`/`==`/`!=`, including every
//! one of the `filter` macro's own `N` iterations -- paid again and
//! again for the same list, rather than once. `in`'s own per-call cost
//! is still a linear scan (unavoidable without an index this crate does
//! not build, and inherent to Circuitry's own `in` too, no less a
//! linear scan there) -- removing the copy only lowers its constant
//! factor, so
//! [`filtering_a_wide_list_by_its_own_membership_stays_well_under_a_generous_deadline`]
//! stays a generous-margin regression guard, not a complexity proof.
//!
//! `[]`'s own per-call cost, unlike `in`'s, is O(1) once the copy is
//! gone: a constant index into the same list on every one of `N` calls
//! is O(N) in total if the container is never copied, O(N²) if it is.
//! The same is true of `in`/`==`/`!=` once the
//! *probe* itself makes every call decide in O(1): `0 in state.l`
//! matches on the very first element scanned every time, and
//! `state.l != 0` decides on the two operands' own [`Kind`](cel::common::types::Kind)s
//! alone (`equality.rs`'s own `spec_eq_from_context`), without ever
//! converting the list at all. The three
//! `*_is_linear_not_quadratic` tests below tell a linear implementation
//! from a quadratic one directly -- quadrupling `N` quadruples a linear
//! implementation's time and multiplies a quadratic one's by 16 -- so
//! comparing the two is a complexity check rather than a fixed deadline
//! that would have to be re-tuned for the machine.

use electricity_cel::evaluate_condition;
use electricity_platform::test_support::{assert_grows_at_most, computing_time};
use electricity_value::{IntValue, Value};
use std::time::Duration;

fn wide_list_state(len: usize) -> Value {
    let items: Vec<Value> = (0..len as i64)
        .map(|i| Value::Int(IntValue::Small(i)))
        .collect();
    let mut state = electricity_value::Dict::new();
    state.insert(Value::Str("l".to_string()), Value::List(items));
    Value::Dict(state)
}

#[test]
fn filtering_a_wide_list_by_its_own_membership_stays_well_under_a_generous_deadline() {
    let state = wide_list_state(5_000);

    let expr = "size(state.l.filter(x, x in state.l)) == 5000";
    let (result, took) = computing_time(|| evaluate_condition(expr, &state, false));
    eprintln!("{took:?}");

    assert_eq!(result, Ok(true));
    assert!(
        took < Duration::from_secs(5),
        "filtering a 5,000-item list by its own membership took {took:?}, \
         well past the deadline this test gives the per-call `Vec<Value>` \
         copy issue #400 removed room to regress back in"
    );
}

/// Fails if *expr_for(n)*, true for a list of *n* items, isn't linear in *n*. A
/// quadratic implementation's ratio for a 4x size increase is 16x; a linear
/// one's is 4x. 10x leaves generous headroom above linear variance while still
/// catching quadratic long before 16x, which it is when the container is copied
/// again on every call.
#[track_caller]
fn assert_linear_not_quadratic(expr_for: impl Fn(usize) -> String) {
    let of_size = |n: usize| {
        let state = wide_list_state(n);
        let expr = expr_for(n);
        move || {
            let (result, took) = computing_time(|| evaluate_condition(&expr, &state, false));
            assert_eq!(result, Ok(true), "{expr}");
            took
        }
    };
    assert_grows_at_most(10.0, [2_000, 8_000], of_size);
}

#[test]
fn indexing_the_same_wide_list_on_every_call_is_linear_not_quadratic() {
    assert_linear_not_quadratic(|n| format!("size(state.l.filter(x, state.l[0] == 0)) == {n}"));
}

/// `0 in state.l`: a probe that matches the very first element scanned,
/// on every one of `N` calls -- O(1) per call without a copy, O(N) with
/// one. A fixed deadline alone would never have caught a regression
/// back to copying here: even the old per-call copy cost stayed under
/// a generous deadline at this test's own list size.
#[test]
fn in_finding_an_immediate_match_is_linear_not_quadratic() {
    assert_linear_not_quadratic(|n| format!("size(state.l.filter(x, 0 in state.l)) == {n}"));
}

/// `state.l != 0`: a list compared against a scalar, decided by
/// `equality.rs`'s own `spec_eq_from_context` from the two operands'
/// `Kind`s alone -- O(1) per call without ever converting the list at
/// all, O(N) if that short-circuit stopped running the full conversion
/// first.
#[test]
fn not_equal_short_circuit_is_linear_not_quadratic() {
    assert_linear_not_quadratic(|n| format!("size(state.l.filter(x, state.l != 0)) == {n}"));
}
