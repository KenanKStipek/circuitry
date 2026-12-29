//! Which keys an `ask` step takes beside its params (`ask/step.py`).

use crate::Problem;

/// The keys that other tools take beside `params`, and why this one doesn't.
pub const REFUSED_STEP_KEYS: [(&str, &str); 5] = [
    (
        "timeout_ms",
        "it waits as long as it takes; 'countdown' in its params sets a time",
    ),
    ("retries", "a question is asked once"),
    ("group", "it takes no place from other steps"),
    ("prompt", "write 'question' in its params"),
    ("model", "a person answers it"),
];

/// What is wrong with the keys of the step itself; *has* says if it has one.
pub fn refused_step_keys(has: impl Fn(&str) -> bool) -> Vec<Problem> {
    REFUSED_STEP_KEYS
        .iter()
        .filter(|(key, _)| has(key))
        .map(|(key, why)| Problem {
            key: Some(key.to_string()),
            ..Problem::new("", format!("an 'ask' step takes no '{key}': {why}"))
        })
        .collect()
}
