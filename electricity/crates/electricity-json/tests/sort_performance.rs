//! `sort_keys=True` must sort by key in O(n log n), not O(n^2): a run
//! state's saved dict (`core/saved_state.py`'s `json.dumps(saved,
//! indent=2, sort_keys=True)`) is written on every `--out --pretty` run
//! and can realistically hold tens of thousands of keys (see
//! `electricity_json`'s crate docs on its sort-algorithm dispatch).

use electricity_json::{WriteMode, dumps};
use electricity_platform::test_support::{assert_grows_at_most, computing_time};
use electricity_value::{Dict, Value};

#[test]
fn sorting_a_large_reverse_ordered_string_keyed_dict_is_not_quadratic() {
    let of_size = |n: usize| {
        let mut dict: Dict = Dict::new();
        for i in (0..n).rev() {
            dict.insert(Value::Str(format!("key-{i:08}")), Value::from(i as i64));
        }
        let value = Value::Dict(dict);
        move || {
            let (text, took) = computing_time(|| dumps(&value, WriteMode::PRETTY));
            let text = text.expect("no NaN or incomparable keys here");
            assert!(text.starts_with("{\n  \"key-00000000\": 0,"));
            took
        }
    };
    // Ten times the keys take about 13 times as long, and 100 times in O(n^2).
    assert_grows_at_most(35.0, of_size(3_000), of_size(30_000));
}
