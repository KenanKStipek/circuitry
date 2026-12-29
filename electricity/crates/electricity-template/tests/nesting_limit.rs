//! Section nesting must be bounded by
//! [`electricity_template::MAX_SECTION_DEPTH`], rejected at tokenize
//! time, before the tree-building or rendering stage ever sees it
//! (`lib.rs`'s own docs on `MAX_SECTION_DEPTH`) -- a plain `#[test]` is
//! enough for that, since a rejection never recurses at all, but the
//! point this module exists to pin is the *measurement* behind why this
//! crate needs its own, much smaller limit than
//! [`electricity_value::MAX_DEPTH`] (512): rendering 512 levels of
//! nested sections overflows a 2 MiB debug-build stack (somewhere
//! between 350 and 400 levels), and its render time grows faster than
//! linearly with depth, since a lookup inside a section clones the child
//! subtree it resolves at each level. Before #477 the renderer also
//! cloned its whole scope stack on every section push, which made
//! render time cubic in depth: 100 matching levels took ~0.3 seconds,
//! 200 took ~2.3 and 300 took ~8.3 on the machine those were measured
//! on. `MAX_SECTION_DEPTH` (64) keeps a render at the limit cheap
//! rather than merely stack-safe.

use electricity_platform::test_support::{assert_grows_at_most, computing_time};
use electricity_template::{MAX_SECTION_DEPTH, Value, render_template, template_syntax_error};

fn run_on_2mib_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

fn nested_template(n: usize) -> String {
    let open: String = (0..n).map(|_| "{{#a}}").collect();
    let close: String = (0..n).map(|_| "{{/a}}").collect();
    format!("{open}x{close}")
}

/// Nested `n` levels deep so the whole template resolves and renders
/// `"x"` when `n` is within the limit.
fn nested_ctx(n: usize) -> Value {
    let mut v = Value::from("x");
    for _ in 0..n {
        let mut outer = Value::Dict(Default::default());
        outer
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("a".into()), v);
        v = outer;
    }
    v
}

#[test]
fn exactly_at_the_limit_renders_on_a_2mib_stack() {
    run_on_2mib_stack(|| {
        let template = nested_template(MAX_SECTION_DEPTH);
        let ctx = nested_ctx(MAX_SECTION_DEPTH);
        let out = render_template(&template, &ctx, "t")
            .expect("nesting at exactly MAX_SECTION_DEPTH must still render");
        assert_eq!(out, "x");
    });
}

#[test]
fn one_past_the_limit_is_a_distinct_nesting_error_on_a_2mib_stack() {
    run_on_2mib_stack(|| {
        let template = nested_template(MAX_SECTION_DEPTH + 1);
        let ctx = nested_ctx(MAX_SECTION_DEPTH + 1);
        let err = render_template(&template, &ctx, "t").unwrap_err();
        assert!(err.is_too_deeply_nested(), "got: {err}");
        assert_eq!(
            err.to_string(),
            format!(
                "t: template nesting too deep ({} levels, max {MAX_SECTION_DEPTH}).",
                MAX_SECTION_DEPTH + 1,
            )
        );
    });
}

#[test]
fn inverted_sections_count_toward_the_same_limit_on_a_2mib_stack() {
    run_on_2mib_stack(|| {
        let n = MAX_SECTION_DEPTH + 1;
        let open: String = (0..n).map(|_| "{{^a}}").collect();
        let close: String = (0..n).map(|_| "{{/a}}").collect();
        let template = format!("{open}x{close}");
        let err = render_template(&template, &Value::Bool(false), "t").unwrap_err();
        assert!(err.is_too_deeply_nested(), "got: {err}");
        assert_eq!(
            err.to_string(),
            format!(
                "t: template nesting too deep ({} levels, max {MAX_SECTION_DEPTH}).",
                MAX_SECTION_DEPTH + 1,
            )
        );
    });
}

/// `core/templates.py` has no section-depth limit at all, so its own
/// `template_syntax_error` passes a too-deep template -- `cof check`
/// never rejects it, only an eventual render does (`lib.rs`'s own docs
/// on `template_syntax_error`). This port's `template_syntax_error`
/// must agree, even though it tokenizes with its own `MAX_SECTION_DEPTH`
/// check in the loop: reporting `Depth` here would make this crate's
/// compile-time check stricter than Circuitry's own.
#[test]
fn template_syntax_error_does_not_reject_a_too_deep_template() {
    let template = nested_template(MAX_SECTION_DEPTH + 1);
    assert_eq!(template_syntax_error(&template), None);
}

/// A too-deep template is rejected during tokenizing, before
/// `render_template` would ever reach the costly deep rendering walk --
/// so to reject one costs less than to render the deepest template that
/// is allowed.
#[test]
fn rejection_is_cheap_even_though_rendering_at_this_depth_would_not_be() {
    let n = 400; // measured elsewhere in this module's docs at ~18s to render
    let render = |n: usize| {
        let (template, ctx) = (nested_template(n), nested_ctx(n));
        move || computing_time(|| render_template(&template, &ctx, "t"))
    };
    let (deepest, too_deep) = (render(MAX_SECTION_DEPTH), render(n));
    assert_grows_at_most(
        1.0,
        || {
            let (rendered, took) = deepest();
            assert_eq!(rendered.unwrap(), "x");
            took
        },
        || {
            let (rejected, took) = too_deep();
            let err = rejected.unwrap_err();
            assert!(err.is_too_deeply_nested(), "got: {err}");
            took
        },
    );
}

/// `_get_key`'s dotted-name walk (`render::walk_dotted`) is a plain loop
/// over `key.split('.')`, never recursion -- so unlike section nesting,
/// an arbitrarily long dotted name is bounded only by memory, not stack
/// depth, and needs no limit of its own. Exercised here at a length
/// `MAX_SECTION_DEPTH` make no sense pretending to bound.
#[test]
fn an_extremely_long_dotted_name_does_not_overflow_the_stack() {
    let segments = 200_000;
    let key = (0..segments).map(|_| "a").collect::<Vec<_>>().join(".");
    let template = format!("{{{{{key}}}}}");
    let ctx = Value::Dict(Default::default());
    let out = render_template(&template, &ctx, "t")
        .expect("a missing, arbitrarily long dotted path renders empty, not an error");
    assert_eq!(out, "");
}
