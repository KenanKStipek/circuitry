//! What one effect spent, ported from `cli/events.py`'s own
//! `_effect_totals_fields`: an `end` line's fields, a run's totals and what a run
//! that starts from a step of an earlier one reuses are all sums of it.

use electricity_value::{Dict, IntValue, Value};

/// `_int_field_optional(meta, *keys)`: the first of *keys* present
/// on *meta* as a real (non-`bool`) int, else `None` -- `<field>_
/// total` tried before the plain field, so a prompt's own run
/// total (every attempt, not just the one that answered) counts
/// when present; `None` (not `0`) when none of *keys* is present,
/// for a count that is itself absent rather than null/zero when
/// nothing ever reported one (#627).
fn int_field_optional(meta: &Dict, keys: &[&str]) -> Option<i64> {
    for key in keys {
        if let Some(Value::Int(IntValue::Small(n))) = meta.get(&Value::Str((*key).to_string())) {
            return Some(*n);
        }
    }
    None
}

/// Every `expect:` check an effect's own `meta` shows was run, one
/// `Dict` per attempt that had one (#866): `meta.attempts`'s own
/// `expect` entries when there were retries -- the deciding attempt's
/// included, as that list's last entry -- else just `meta.expect` for
/// a node that only ever ran one attempt, which never gets an
/// `attempts` list at all.
fn expect_attempts(meta: &Dict) -> Vec<&Dict> {
    if let Some(Value::List(attempts)) = meta.get(&Value::Str("attempts".to_string())) {
        if !attempts.is_empty() {
            return attempts
                .iter()
                .filter_map(|a| a.as_dict())
                .filter_map(|a| a.get(&Value::Str("expect".to_string())))
                .filter_map(|e| e.as_dict())
                .collect();
        }
    }
    match meta.get(&Value::Str("expect".to_string())) {
        Some(Value::Dict(d)) => vec![d],
        _ => Vec::new(),
    }
}

/// A model-mode `expect:` check's own tokens/cost, summed over every
/// attempt that ran one, retried ones included (#866). `has_any` is
/// `true` once at least one attempt ran a check at all -- `tokens_sent`/
/// `tokens_received` are then part of the effect's own totals fields
/// even when their sum is `0`, the same zero-included presence rule the
/// effect's own base call follows.
struct ExpectTotals {
    has_any: bool,
    sent: i64,
    received: i64,
    cached_in: Option<i64>,
    cache_write: Option<i64>,
    cost: Option<f64>,
}

fn expect_totals(meta: &Dict) -> ExpectTotals {
    let mut totals = ExpectTotals {
        has_any: false,
        sent: 0,
        received: 0,
        cached_in: None,
        cache_write: None,
        cost: None,
    };
    for expect in expect_attempts(meta) {
        let sent_key = Value::Str("tokens_sent".to_string());
        let received_key = Value::Str("tokens_received".to_string());
        if !expect.contains_key(&sent_key) && !expect.contains_key(&received_key) {
            // A `mode: cel` check never spends anything and never sets
            // either key at all -- only `mode: model` always inserts
            // both, even as `None` when the adapter reported neither.
            continue;
        }
        totals.has_any = true;
        if let Some(Value::Int(IntValue::Small(n))) = expect.get(&sent_key) {
            totals.sent += n;
        }
        if let Some(Value::Int(IntValue::Small(n))) = expect.get(&received_key) {
            totals.received += n;
        }
        if let Some(Value::Int(IntValue::Small(n))) =
            expect.get(&Value::Str("tokens_cached_in".to_string()))
        {
            totals.cached_in = Some(totals.cached_in.unwrap_or(0) + n);
        }
        if let Some(Value::Int(IntValue::Small(n))) =
            expect.get(&Value::Str("tokens_cache_write".to_string()))
        {
            totals.cache_write = Some(totals.cache_write.unwrap_or(0) + n);
        }
        let cost = match expect.get(&Value::Str("cost_usd".to_string())) {
            Some(Value::Int(IntValue::Small(n))) => Some(*n as f64),
            Some(Value::Float(f)) => Some(*f),
            _ => None,
        };
        if let Some(cost) = cost {
            totals.cost = Some(totals.cost.unwrap_or(0.0) + cost);
        }
    }
    totals
}

/// What one effect's own `meta` added to `runtime.last_run.totals`
/// (issue #855): `<field>_total` before the plain field, each present
/// only when the adapter reported it (zero included), in the order
/// `--events`' `end` line carries them. What an `if` or a loop spent on
/// its question counts also when `--until` ended the run there, before it
/// finished (#1106). A container (`use`, `dynamic`,
/// a plain `loop`/`if`) never sets any of these fields on its own
/// `meta` directly, but a model-mode `expect:` check on a `tool` or
/// `use` alike spends its own tokens on every attempt it ran, retried
/// ones included, and those are summed in here too (#866) -- a `use`'s
/// own line can carry these keys purely from its `expect:` check even
/// though it makes no base call of its own.
pub fn effect_totals_fields(meta: &Dict) -> Vec<(&'static str, Value)> {
    let own_sent = int_field_optional(meta, &["tokens_sent_total", "tokens_sent"]);
    let own_received = int_field_optional(meta, &["tokens_received_total", "tokens_received"]);
    let own_cached_in = int_field_optional(meta, &["tokens_cached_in_total", "tokens_cached_in"]);
    let own_cache_write =
        int_field_optional(meta, &["tokens_cache_write_total", "tokens_cache_write"]);
    let own_cost = match meta.get(&Value::Str("cost_usd".to_string())) {
        Some(Value::Int(IntValue::Small(n))) => Some(*n as f64),
        Some(Value::Float(f)) => Some(*f),
        _ => None,
    };

    let expect = expect_totals(meta);

    let mut fields = Vec::new();
    if own_sent.is_some() || expect.has_any {
        fields.push((
            "tokens_sent",
            Value::from(own_sent.unwrap_or(0) + expect.sent),
        ));
    }
    if own_received.is_some() || expect.has_any {
        fields.push((
            "tokens_received",
            Value::from(own_received.unwrap_or(0) + expect.received),
        ));
    }
    if own_cached_in.is_some() || expect.cached_in.is_some() {
        fields.push((
            "tokens_cached_in",
            Value::from(own_cached_in.unwrap_or(0) + expect.cached_in.unwrap_or(0)),
        ));
    }
    if own_cache_write.is_some() || expect.cache_write.is_some() {
        fields.push((
            "tokens_cache_write",
            Value::from(own_cache_write.unwrap_or(0) + expect.cache_write.unwrap_or(0)),
        ));
    }
    if own_cost.is_some() || expect.cost.is_some() {
        fields.push((
            "cost_usd",
            Value::from(own_cost.unwrap_or(0.0) + expect.cost.unwrap_or(0.0)),
        ));
    }
    fields
}

/// `cli/events.py::model_cost_unknown`: whether a finished step with this
/// *meta* has used a model and says nothing about its cost, which a limit on
/// the run's cost then can't see (#1170).
pub fn model_cost_unknown(meta: &Value) -> bool {
    let Some(meta) = meta.as_dict() else {
        return false;
    };
    let fields = effect_totals_fields(meta);
    let has = |key| fields.iter().any(|(field, _)| *field == key);
    if has("cost_usd") {
        return false;
    }
    if has("tokens_sent") || has("tokens_received") {
        return true;
    }
    // An adapter that reports no tokens either. The parts of a prompt that was
    // split or decomposed are steps of their own.
    let is_there = |key: &str| meta.contains_key(&Value::from(key));
    let failed =
        matches!(meta.get(&Value::from("error")), Some(Value::Str(error)) if !error.is_empty());
    is_there("prompt_type") && !is_there("decomposition") && !failed
}
