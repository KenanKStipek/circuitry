//! Regression test for a quadratic slowdown the position-tracking fix
//! (`Composer::byte_offset`, `compose.rs`) introduced: converting a
//! `saphyr_parser::Marker` to a byte offset by walking forward from the
//! line's start on every call made a single long line -- a one-line
//! flow mapping, the shape JSON-like plans models often emit -- cost
//! O(column) per event, O(n^2) overall. `byte_offset` now advances from
//! an incremental cursor instead.
//!
//! Compares *growth*, not a time against a fixed bound: a fixed bound has
//! to be loose enough for `cargo test --workspace`'s debug build (where
//! only this crate itself gets `opt-level = 2` -- `saphyr-parser`,
//! `regex` and `electricity-value` build at 0), and loose enough to
//! survive that is loose enough to miss a real regression. Going from
//! 10k to 100k keys (10x the input) costs about 10x the time if this is
//! linear, about 100x if it's quadratic again; asserting well below 100x
//! catches the regression with headroom to spare on either side.

use electricity_platform::test_support::{assert_grows_at_most, computing_time};

fn flow_mapping(n: usize) -> String {
    let mut text = String::from("{");
    for i in 0..n {
        if i > 0 {
            text.push_str(", ");
        }
        text.push_str(&format!("k{i}: {i}"));
    }
    text.push_str("}\n");
    text
}

#[test]
fn one_line_flow_mapping_scales_linearly_not_quadratically() {
    let of_size = |n: usize| {
        let text = flow_mapping(n);
        move || {
            let (value, took) = computing_time(|| electricity_yaml::load_yaml(&text));
            assert!(
                value
                    .expect("a well-formed flow mapping")
                    .as_dict()
                    .is_some()
            );
            took
        }
    };
    // Over it, `Composer::byte_offset` may have regressed to its old
    // O(column) per-call behaviour.
    assert_grows_at_most(30.0, of_size(10_000), of_size(100_000));
}
