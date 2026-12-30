//! Issue #469: `use` effect execution -- integration tests
//! against real, compiled child documents under `tests/fixtures/use/`
//! (the process cwd for a `cargo test` binary is this crate's own
//! root, confirmed directly: `std::env::current_dir()` -- so a
//! `path:` of `"tests/fixtures/use/child_basic.yml"` resolves exactly
//! the way a real run's own cwd-relative step would).

mod support;

use electricity_bytecode::{
    EffectPath, Escape, ExpectCondition, OnError, PREVIEW_MARKER, ParamNode, RetryPolicy, UseSource,
};
use electricity_value::{Dict, Value};
use electricity_vm::{CancellationToken, Limiter, Store, VmError};
use indexmap::IndexMap;
use support::{CancelOnStart, Event, RecordingObserver, json_registry, run_ctx};

fn root_path() -> EffectPath {
    EffectPath::root()
}

fn get<'a>(dict: &'a indexmap::IndexMap<Value, Value>, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

fn as_dict(value: &Value) -> &indexmap::IndexMap<Value, Value> {
    match value {
        Value::Dict(d) => d,
        other => panic!("expected a dict, got {other:?}"),
    }
}

fn path_source(relative: &str) -> UseSource {
    UseSource::Path(relative.to_string())
}

async fn run_use(
    use_op: electricity_bytecode::UseOp,
    on_error: OnError,
    runtime_config: &Value,
) -> (Store, RecordingObserver, Result<(), VmError>) {
    run_use_with_supported(
        use_op,
        on_error,
        runtime_config,
        electricity_bytecode::Supported::m0(&[]),
    )
    .await
}

/// [`run_use`], with an explicit [`electricity_bytecode::Supported`]
/// (every fixture a nested `use` effect of its own needs `use_: true`
/// for -- `support::run_ctx`'s own default is `Supported::m0`, which
/// has `use_: false`: `first_unsupported`'s own per-child runtime
/// check judges a child's *own* content against this value, so a
/// child whose content is itself a `use` effect is refused outright
/// under the plain default, for a reason that has nothing to do with
/// whatever that test is actually probing).
async fn run_use_with_supported(
    use_op: electricity_bytecode::UseOp,
    on_error: OnError,
    runtime_config: &Value,
    supported: electricity_bytecode::Supported<'_>,
) -> (Store, RecordingObserver, Result<(), VmError>) {
    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let mut ctx = run_ctx(&registry, &limiter);
    ctx.runtime_config = runtime_config;
    ctx.supported = supported;
    let observer = RecordingObserver::new();
    let op = support::use_leaf(
        root_path().push_name("step"),
        "step",
        use_op.source,
        use_op.inputs,
        use_op.outputs,
        use_op.validate,
        use_op.retries,
        use_op.expect,
        on_error,
    );
    let root = support::chain_dynamic(root_path(), "prime", OnError::Fail, vec![op]);
    let result = electricity_vm::execute_root(
        &support::program(root),
        &store,
        &Value::None,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await;
    (store, observer, result)
}

fn base_use_op(source: UseSource) -> electricity_bytecode::UseOp {
    electricity_bytecode::UseOp {
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        parent_trusted: false,
        source,
        inputs: None,
        outputs: None,
        validate: true,
        retries: RetryPolicy::default(),
        expect: None,
        description: None,
        allow_tools: std::collections::BTreeSet::new(),
        force_generated: false,
        generating_effect_path_override: None,
        model: None,
        provider: None,
    }
}

#[tokio::test]
async fn a_path_child_runs_in_full_passthrough_mode() {
    let use_op = base_use_op(path_source("tests/fixtures/use/child_basic.yml"));
    let (store, _observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    result.expect("a basic path child must succeed");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    // Full passthrough: the use node's own `value` stays null, and the
    // child's own `step` tool effect is copied directly onto it.
    assert_eq!(get(use_node, "value"), Some(&Value::None));
    let child_step = as_dict(get(use_node, "step").unwrap());
    assert_eq!(
        get(child_step, "value"),
        Some(&Value::from("\"hello-from-child\""))
    );
    let meta = as_dict(get(use_node, "meta").unwrap());
    assert_eq!(get(meta, "inline"), Some(&Value::Bool(false)));
    assert!(matches!(get(meta, "resolved_path"), Some(Value::Str(_))));
    assert!(matches!(
        get(meta, "orchestration_sha256"),
        Some(Value::Str(_))
    ));
    assert_eq!(get(meta, "child_errors"), Some(&Value::None));
}

#[tokio::test]
async fn a_path_child_with_explicit_outputs_maps_the_value() {
    let mut outputs = IndexMap::new();
    outputs.insert("greeting".to_string(), "prime.step.value".to_string());
    let mut use_op = base_use_op(path_source("tests/fixtures/use/child_basic.yml"));
    use_op.outputs = Some(outputs);
    let (store, _observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    result.expect("explicit-outputs mode must succeed");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    let value = as_dict(get(use_node, "value").unwrap());
    assert_eq!(
        get(value, "greeting"),
        Some(&Value::from("\"hello-from-child\""))
    );
    // Explicit-outputs mode without `record_children` grafts nothing
    // extra onto the node.
    assert!(get(use_node, "step").is_none());
}

#[tokio::test]
async fn an_interface_declared_required_input_is_rendered_and_a_default_fills_the_rest() {
    let mut inputs = IndexMap::new();
    inputs.insert(
        Value::from("name"),
        ParamNode::Template(electricity_bytecode::TemplateText::new(
            "Ada".to_string(),
            true,
            Escape::Html,
        )),
    );
    let mut use_op = base_use_op(path_source("tests/fixtures/use/child_with_interface.yml"));
    use_op.inputs = Some(ParamNode::Map(inputs));
    let (store, _observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    result.expect("a satisfied required input must succeed");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    let value = as_dict(get(use_node, "value").unwrap());
    assert_eq!(get(value, "greeting"), Some(&Value::from("\"Ada\"")));
    let meta = as_dict(get(use_node, "meta").unwrap());
    let recorded_inputs = as_dict(get(meta, "inputs").unwrap());
    assert_eq!(get(recorded_inputs, "name"), Some(&Value::from("Ada")));
    // `times` has no corresponding entry in `use.inputs:` at all -- the
    // interface's own `default: 1` fills it in.
    assert_eq!(get(recorded_inputs, "times"), Some(&Value::from(1i64)));
}

#[tokio::test]
async fn a_missing_required_input_fails_with_the_exact_text_and_is_never_retried() {
    let mut use_op = base_use_op(path_source("tests/fixtures/use/child_with_interface.yml"));
    use_op.retries = RetryPolicy {
        max_attempts: 3,
        backoff_ms: 0,
    };
    let (store, _observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    let err = result.expect_err("a missing required input must fail the run");
    let VmError::Raised { message, .. } = err else {
        panic!("expected a VmError::Raised, got {err:?}");
    };
    assert!(
        message.contains("missing required input 'name' declared in orchestration interface"),
        "got: {message}"
    );

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    let meta = as_dict(get(use_node, "meta").unwrap());
    // A `ValueError`-class failure is never retried, whatever
    // `retries.max_attempts` says -- `retries_used` stays absent.
    assert!(get(meta, "retries_used").is_none());
}

#[tokio::test]
async fn a_cycle_between_two_path_children_is_detected_with_the_exact_arrow_text() {
    let use_op = base_use_op(path_source("tests/fixtures/use/cycle_a.yml"));
    let supported = electricity_bytecode::Supported {
        use_: true,
        ..electricity_bytecode::Supported::m0(&[])
    };
    let (_store, _observer, result) =
        run_use_with_supported(use_op, OnError::Fail, &Value::None, supported).await;
    let err = result.expect_err("a cycle must fail the run");
    let VmError::Raised { message, .. } = err else {
        panic!("expected a VmError::Raised, got {err:?}");
    };
    // PR #472: this used to only check `contains("
    // → ")`, but the PR body calls this "exact arrow text" -- so check
    // the full, real message, both resolved identities included.
    let identity_a = electricity_platform::paths::canonical(std::path::Path::new(
        "tests/fixtures/use/cycle_a.yml",
    ))
    .expect("cycle_a.yml must exist")
    .display()
    .to_string();
    let identity_b = electricity_platform::paths::canonical(std::path::Path::new(
        "tests/fixtures/use/cycle_b.yml",
    ))
    .expect("cycle_b.yml must exist")
    .display()
    .to_string();
    let cycle_a = "tests/fixtures/use/cycle_a.yml".replace('/', std::path::MAIN_SEPARATOR_STR);
    let expected = format!(
        "prime.step: use 'step' -> {cycle_a}: prime.to_b: use 'to_b' -> \
         {identity_b}: prime.to_a: use 'to_a' -> {identity_a}: use 'to_a': cycle detected — \
         {identity_a} → {identity_b} → {identity_a}"
    );
    assert_eq!(message, expected);
}

#[tokio::test]
async fn record_children_grafts_the_childs_own_effects_alongside_an_explicit_output() {
    let mut outputs = IndexMap::new();
    outputs.insert("greeting".to_string(), "prime.step.value".to_string());
    let mut use_op = base_use_op(path_source("tests/fixtures/use/child_basic.yml"));
    use_op.outputs = Some(outputs);

    let mut state_cfg = Dict::new();
    state_cfg.insert(Value::from("record_children"), Value::Bool(true));
    let mut runtime = Dict::new();
    runtime.insert(Value::from("state"), Value::Dict(state_cfg));
    let runtime_config = Value::Dict(runtime);

    let (store, _observer, result) = run_use(use_op, OnError::Fail, &runtime_config).await;
    result.expect("record_children must not itself fail the run");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    let value = as_dict(get(use_node, "value").unwrap());
    assert_eq!(
        get(value, "greeting"),
        Some(&Value::from("\"hello-from-child\""))
    );
    // `record_children` also grafts the child's own `step` tool node
    // onto the use node, alongside the mapped `value`.
    let child_step = as_dict(get(use_node, "step").unwrap());
    assert_eq!(
        get(child_step, "value"),
        Some(&Value::from("\"hello-from-child\""))
    );
}

#[tokio::test]
async fn a_failed_expect_is_retried_and_retries_used_is_recorded_on_final_failure() {
    let mut use_op = base_use_op(path_source("tests/fixtures/use/child_basic.yml"));
    use_op.retries = RetryPolicy {
        max_attempts: 2,
        backoff_ms: 0,
    };
    use_op.expect = Some(ExpectCondition::Cel {
        expr: "false".to_string(),
    });
    let (store, _observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    let err = result.expect_err("a failed expect must fail the run once retries are exhausted");
    let VmError::Raised { message, .. } = err else {
        panic!("expected a VmError::Raised, got {err:?}");
    };
    assert!(message.contains("expect failed: false"), "got: {message}");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    let meta = as_dict(get(use_node, "meta").unwrap());
    assert_eq!(get(meta, "retries_used"), Some(&Value::from(1i64)));
}

#[tokio::test]
async fn on_error_skip_absorbs_a_final_failure_and_clears_the_value() {
    let mut use_op = base_use_op(path_source("tests/fixtures/use/child_basic.yml"));
    use_op.expect = Some(ExpectCondition::Cel {
        expr: "false".to_string(),
    });
    let (store, _observer, result) = run_use(use_op, OnError::Skip, &Value::None).await;
    result.expect("on_error: skip must absorb the failure");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    assert_eq!(get(use_node, "value"), Some(&Value::None));
    let meta = as_dict(get(use_node, "meta").unwrap());
    assert!(matches!(get(meta, "error"), Some(Value::Str(_))));
}

/// `meta.attempts` (issue #659): one entry per attempt, oldest first,
/// `attempts` always `meta`'s last key. The use effect's own `expect`
/// reads `meta.attempts` off its own node (`has(meta.attempts)` is
/// only true once an earlier attempt has already been written), so a
/// fixed child needs no external counter to fail exactly twice before
/// succeeding on the third attempt.
#[tokio::test]
async fn attempts_lists_every_attempt_oldest_first_and_is_metas_last_key() {
    let inline_yaml = "\
effects:\n  - type: tool\n    name: first\n    provider: json\n    params: {mode: stringify, input: ok}\n";
    let mut use_op = base_use_op(UseSource::Inline(electricity_bytecode::TemplateText::new(
        inline_yaml.to_string(),
        true,
        Escape::Html,
    )));
    use_op.retries = RetryPolicy {
        max_attempts: 3,
        backoff_ms: 0,
    };
    use_op.expect = Some(ExpectCondition::Cel {
        expr: "has(meta.attempts) && size(meta.attempts) >= 2".to_string(),
    });
    let (store, _observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    result.expect("the third attempt must satisfy its own expect");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    let meta = as_dict(get(use_node, "meta").unwrap());

    assert_eq!(meta.keys().last(), Some(&Value::from("attempts")));
    assert_eq!(get(meta, "retries_used"), Some(&Value::from(2i64)));

    let Some(Value::List(attempts)) = get(meta, "attempts") else {
        panic!("expected meta.attempts to be a list");
    };
    assert_eq!(attempts.len(), 3);
    for entry in &attempts[..2] {
        let entry = as_dict(entry);
        assert!(matches!(get(entry, "error"), Some(Value::Str(_))));
        assert_eq!(
            as_dict(get(entry, "expect").unwrap()).get(&Value::from("result")),
            Some(&Value::Bool(false))
        );
    }
    let last_entry = as_dict(&attempts[2]);
    assert_eq!(get(last_entry, "error"), Some(&Value::None));
    assert_eq!(get(last_entry, "value"), get(use_node, "value"));
    assert_eq!(get(last_entry, "expect"), get(meta, "expect"));
}

/// Rule 5 (issue #659): each retry starts from a clean node. With
/// `record_children`, a step the first attempt alone ran (gated on
/// this use's own `{from: prime.step.meta.attempts}` self-reference,
/// `null` only before any attempt has finished) is gone from the node
/// once a later attempt succeeds, but still there in that first
/// attempt's own `children` entry.
#[tokio::test]
async fn attempts_record_children_keeps_the_stale_step_only_in_its_own_entry() {
    let inline_yaml = "\
interface:\n  inputs:\n    earlier: {required: false, default: []}\n\
effects:\n  - type: tool\n    name: first\n    provider: json\n    params: {mode: stringify, input: ok}\n  - type: if\n    if: {mode: cel, expr: \"size(state.input.earlier) == 0\"}\n    then:\n      - type: tool\n        name: stale\n        provider: json\n        params: {mode: stringify, input: stale}\n";
    let mut inputs = IndexMap::new();
    inputs.insert(
        Value::Str("earlier".to_string()),
        ParamNode::From {
            path: "prime.step.meta.attempts".to_string(),
            default: None,
            as_json: false,
        },
    );
    let mut outputs = IndexMap::new();
    outputs.insert("first".to_string(), "prime.first.value".to_string());
    let mut use_op = base_use_op(UseSource::Inline(electricity_bytecode::TemplateText::new(
        inline_yaml.to_string(),
        true,
        Escape::Html,
    )));
    use_op.inputs = Some(ParamNode::Map(inputs));
    use_op.outputs = Some(outputs);
    use_op.retries = RetryPolicy {
        max_attempts: 2,
        backoff_ms: 0,
    };
    use_op.expect = Some(ExpectCondition::Cel {
        expr: "has(meta.attempts)".to_string(),
    });

    let mut state_cfg = Dict::new();
    state_cfg.insert(Value::from("record_children"), Value::Bool(true));
    let mut runtime = Dict::new();
    runtime.insert(Value::from("state"), Value::Dict(state_cfg));
    let runtime_config = Value::Dict(runtime);

    let (store, _observer, result) = run_use(use_op, OnError::Fail, &runtime_config).await;
    result.expect("the second attempt must succeed");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    // The clean-node fix: attempt 1's `stale` never ran on attempt 2, and
    // is no longer under the node itself once attempt 2 succeeds.
    assert!(get(use_node, "stale").is_none());

    let meta = as_dict(get(use_node, "meta").unwrap());
    let Some(Value::List(attempts)) = get(meta, "attempts") else {
        panic!("expected meta.attempts to be a list");
    };
    assert_eq!(attempts.len(), 2);
    let first_children = as_dict(get(as_dict(&attempts[0]), "children").unwrap());
    assert!(get(first_children, "stale").is_some());
    let second_children = as_dict(get(as_dict(&attempts[1]), "children").unwrap());
    assert!(get(second_children, "stale").is_none());
}

/// Rule 7 (issue #659): retries exhausted with `on_error: continue`
/// clears the node's own `value`, but each entry keeps what that
/// attempt itself mapped, as a record.
#[tokio::test]
async fn attempts_kept_on_continue_after_retries_exhausted() {
    let inline_yaml = "\
effects:\n  - type: tool\n    name: first\n    provider: json\n    params: {mode: stringify, input: ok}\n";
    let mut outputs = IndexMap::new();
    outputs.insert("first".to_string(), "prime.first.value".to_string());
    let mut use_op = base_use_op(UseSource::Inline(electricity_bytecode::TemplateText::new(
        inline_yaml.to_string(),
        true,
        Escape::Html,
    )));
    use_op.outputs = Some(outputs);
    use_op.retries = RetryPolicy {
        max_attempts: 2,
        backoff_ms: 0,
    };
    use_op.expect = Some(ExpectCondition::Cel {
        expr: "false".to_string(),
    });
    let (store, _observer, result) = run_use(use_op, OnError::Continue, &Value::None).await;
    result.expect("on_error: continue must absorb the exhausted-retries failure");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    assert_eq!(get(use_node, "value"), Some(&Value::None));

    let meta = as_dict(get(use_node, "meta").unwrap());
    let Some(Value::List(attempts)) = get(meta, "attempts") else {
        panic!("expected meta.attempts to be a list");
    };
    assert_eq!(attempts.len(), 2);
    for entry in attempts {
        let entry = as_dict(entry);
        assert!(matches!(get(entry, "error"), Some(Value::Str(_))));
        let value = as_dict(get(entry, "value").unwrap());
        assert_eq!(get(value, "first"), Some(&Value::from("\"ok\"")));
    }
}

#[tokio::test]
async fn the_child_roots_own_pair_is_suppressed_and_every_other_hook_forwards_namespaced() {
    let use_op = base_use_op(path_source("tests/fixtures/use/child_basic.yml"));
    let (_store, observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    result.expect("a basic path child must succeed");

    let events = observer.events();
    // The use node's own pair (fired by `execute_use` itself) is the
    // only `prime.step` start/complete pair -- the child's own root
    // (which would otherwise resolve to the exact same path) never
    // fires a second one.
    let starts_at_step = events
        .iter()
        .filter(|e| matches!(e, Event::Start(p) if p == "prime.step"))
        .count();
    assert_eq!(starts_at_step, 1, "got {events:?}");
    let completes_at_step = events
        .iter()
        .filter(|e| matches!(e, Event::Complete(p, _) if p == "prime.step"))
        .count();
    assert_eq!(completes_at_step, 1, "got {events:?}");

    // The child's own `step` tool effect fires its own pair, correctly
    // namespaced under the use node's own path.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Start(p) if p == "prime.step.step")),
        "got {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Complete(p, None) if p == "prime.step.step")),
        "got {events:?}"
    );

    // Every child write grafts under the use node's own path, and the
    // graft is cleared once the child finishes, before the run ends.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Graft(p, _) if p == "prime.step")),
        "got {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ClearGraft(p) if p == "prime.step")),
        "got {events:?}"
    );
}

/// PR #472: every existing refused-child test used
/// an *inline* child (`support::refused_use_leaf`); this one is a real
/// `path:` child, with an ordinary `json` step placed *before* the
/// unsupported `prompt` step in the same chain -- `first_unsupported`
/// runs on the whole freshly-compiled child program before
/// `run_isolated_inner` ever starts it, so the refusal must stop the
/// `json` step from running too, not just the `prompt` step that
/// triggers it.
#[tokio::test]
async fn a_refused_path_child_never_runs_its_own_earlier_json_step() {
    let use_op = base_use_op(path_source(
        "tests/fixtures/use/child_refused_after_json.yml",
    ));
    let (store, observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    let err = result.expect_err("a child naming an unsupported effect must be refused");
    assert!(matches!(err, VmError::Refused { .. }), "got {err:?}");

    let events = observer.events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Start(p) if p.contains("ran"))),
        "the child's own earlier json step must never start: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Complete(p, _) if p.contains("ran"))),
        "the child's own earlier json step must never complete: {events:?}"
    );

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    assert!(
        get(use_node, "ran").is_none(),
        "a refused child's own json step must never be merged onto the use node: {use_node:?}"
    );
    let meta = as_dict(get(use_node, "meta").unwrap());
    let Some(Value::Str(error_text)) = get(meta, "error") else {
        panic!("expected meta.error to carry the refusal text, got {meta:?}");
    };
    assert!(error_text.contains(PREVIEW_MARKER), "got {error_text:?}");
}

/// PR #472 (issue #469's own test
/// plan: "A use inside a tree dynamic ... no false cycle between
/// sibling passes"). Not a conformance case: a named `dynamic`
/// container's own `meta.adapter` picks up the same use-triggered
/// real-adapter heuristic the root document's does, and the
/// conformance harness's `known_divergence` can only ever name one
/// location -- a Rust test avoids the cross-engine comparison
/// entirely while still exercising `Frame::push_use`'s own fresh
/// `Vec` per branch (this module's own doc comment on why a shared
/// stack would be wrong here).
#[tokio::test]
async fn use_inside_a_tree_dynamic_has_no_false_cycle_between_sibling_branches() {
    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let ctx = run_ctx(&registry, &limiter);
    let observer = RecordingObserver::new();

    let branch_path = root_path().push_name("fan");
    let first = support::use_leaf(
        branch_path.push_name("first"),
        "first",
        path_source("tests/fixtures/use/child_basic.yml"),
        None,
        None,
        true,
        RetryPolicy::default(),
        None,
        OnError::Fail,
    );
    let second = support::use_leaf(
        branch_path.push_name("second"),
        "second",
        path_source("tests/fixtures/use/child_basic.yml"),
        None,
        None,
        true,
        RetryPolicy::default(),
        None,
        OnError::Fail,
    );
    let fan = support::tree_dynamic(
        branch_path,
        "fan",
        OnError::Fail,
        None,
        false,
        vec![first, second],
    );
    let root = support::chain_dynamic(root_path(), "prime", OnError::Fail, vec![fan]);

    let result = electricity_vm::execute_root(
        &support::program(root),
        &store,
        &Value::None,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await;
    result.expect("two tree-dynamic siblings using the identical child must never false-cycle");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let fan_node = as_dict(get(prime, "fan").unwrap());
    for name in ["first", "second"] {
        let use_node = as_dict(get(fan_node, name).unwrap());
        let meta = as_dict(get(use_node, "meta").unwrap());
        assert_eq!(get(meta, "error"), Some(&Value::None), "{name}: {meta:?}");
    }
}

/// #483: a `use` child's own tree `dynamic` dispatch event carries
/// the same absolute path its own start/end events use, namespaced
/// under the use node like every other child effect (this test used
/// to pin the opposite, unnamespaced behaviour per a now-superseded
/// case from PR #472). Also a Rust test, not a conformance
/// case, for the same `known_divergence` single-location reason as
/// the sibling test above (the child's own dynamic container also
/// picks up the use-triggered real-adapter heuristic).
#[tokio::test]
async fn use_child_containing_a_tree_dynamic_dispatch_is_namespaced_under_the_use_node() {
    let inline_yaml = "\
effects:
  - type: dynamic
    name: fan
    flow: tree
    max_concurrency: 2
    effects:
      - type: tool
        name: a
        provider: json
        params: {mode: stringify, input: 1}
      - type: tool
        name: b
        provider: json
        params: {mode: stringify, input: 2}
";
    let use_op = base_use_op(UseSource::Inline(electricity_bytecode::TemplateText::new(
        inline_yaml.to_string(),
        true,
        Escape::Html,
    )));
    let (_store, observer, result) = run_use(use_op, OnError::Fail, &Value::None).await;
    result.expect("a child containing a tree dynamic must succeed");

    let events = observer.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Dispatch(p, _, _) if p == "prime.step.fan")),
        "the child's dispatch event must carry the same path its start/end events use, \
         prime.step.fan: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Dispatch(p, _, _) if p == "prime.fan")),
        "the child's dispatch event must never carry its own unnamespaced prime.<loop> path: \
         {events:?}"
    );

    // Issue #465: the child's own nested tree registers its branches,
    // and clears them at merge, under that same namespaced path --
    // `ChildObserver`'s own `register_tree_branches`/`clear_tree_
    // branches` forward unchanged, exactly like `dispatch` above.
    assert!(
        events.iter().any(
            |e| matches!(e, Event::RegisterTreeBranches(p, n) if p == "prime.step.fan" && *n == 2)
        ),
        "the child's own tree must register both branches under its namespaced path: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ClearTreeBranches(p) if p == "prime.step.fan")),
        "the child's own tree must clear its branches once it merges: {events:?}"
    );
}

/// Issue #662: the child's own live root is registered
/// ([`RunObserver::register_child_graft`]) exactly once, before the
/// child's own execution starts; a later write inside the child only
/// ever marks a change pending (`Event::Write`), never a second
/// `Event::Graft` call -- the #472 bound this must keep: a long loop
/// inside a `use` child must not pay a snapshot per leaf write. A
/// multi-step child (several leaf writes) proves this isn't merely
/// "throttled down to one register call still happens per write";
/// exactly one `Event::Graft` call lands regardless of how many times
/// the child itself writes.
#[tokio::test]
async fn a_use_childs_write_never_triggers_a_second_graft_registration() {
    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let ctx = run_ctx(&registry, &limiter);
    let observer = RecordingObserver::new();

    let inline_yaml = "\
effects:
  - type: tool
    name: a
    provider: json
    params: {mode: stringify, input: 1}
  - type: tool
    name: b
    provider: json
    params: {mode: stringify, input: 2}
  - type: tool
    name: c
    provider: json
    params: {mode: stringify, input: 3}
";
    let use_op = base_use_op(UseSource::Inline(electricity_bytecode::TemplateText::new(
        inline_yaml.to_string(),
        true,
        Escape::Html,
    )));
    let op = support::use_leaf(
        root_path().push_name("step"),
        "step",
        use_op.source,
        use_op.inputs,
        use_op.outputs,
        use_op.validate,
        use_op.retries,
        use_op.expect,
        OnError::Fail,
    );
    let root = support::chain_dynamic(root_path(), "prime", OnError::Fail, vec![op]);
    let result = electricity_vm::execute_root(
        &support::program(root),
        &store,
        &Value::None,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await;
    result.expect("a child with several ordinary steps must succeed");
    // The step itself, those of its child, and the end of the last one of these: whoever
    // saves the state hears of each.
    assert_eq!(observer.steps_begun.get(), 5);

    let events = observer.events();
    let grafts = events
        .iter()
        .filter(|e| matches!(e, Event::Graft(p, _) if p == "prime.step"))
        .count();
    assert_eq!(
        grafts, 1,
        "the child's own root is registered exactly once, however many times it writes: \
         {events:?}"
    );
    let writes = events.iter().filter(|e| matches!(e, Event::Write)).count();
    assert!(
        writes >= 3,
        "each of the child's own three tool writes must still mark a change pending: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ClearGraft(p) if p == "prime.step")),
        "got {events:?}"
    );
}

/// Issue #662: a `use` effect nested inside a `use` child
/// registers its own live root, forwarded unchanged through the outer
/// child's own `ChildObserver` -- both grafts land at their own,
/// correctly nested paths, and both clear once their own child
/// finishes.
#[tokio::test]
async fn a_nested_use_child_registers_its_own_graft_at_its_own_nested_path() {
    let supported = electricity_bytecode::Supported {
        use_: true,
        ..electricity_bytecode::Supported::m0(&[])
    };
    let inline_yaml = "\
effects:
  - type: use
    name: inner
    inline: |
      effects:
        - type: tool
          name: leaf
          provider: json
          params: {mode: stringify, input: 1}
";
    let use_op = base_use_op(UseSource::Inline(electricity_bytecode::TemplateText::new(
        inline_yaml.to_string(),
        true,
        Escape::Html,
    )));
    let (_store, observer, result) =
        run_use_with_supported(use_op, OnError::Fail, &Value::None, supported).await;
    result.expect("a use effect nested inside a use child must succeed");

    let events = observer.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Graft(p, _) if p == "prime.step")),
        "the outer child's own root must be registered at prime.step: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Graft(p, _) if p == "prime.step.inner")),
        "the inner child's own root must be registered at its own nested path, forwarded \
         unchanged through the outer child's own ChildObserver: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ClearGraft(p) if p == "prime.step")),
        "got {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ClearGraft(p) if p == "prime.step.inner")),
        "got {events:?}"
    );
}

#[tokio::test]
async fn a_cancelled_use_pairs_its_own_start_and_end_and_records_the_interrupt() {
    // issue #796: a cancelled `use` used to leave its own
    // `effect_start` unanswered -- no `end` event at all in `--events`,
    // and no `meta.error`/`meta.completed_at` on its node -- unlike an
    // interrupted `dynamic`, which records both. `CancelOnStart` fires
    // the real signal the moment the child's own `first` tool starts;
    // `first` itself still finishes normally (nothing mid-step polls
    // the token), but the child's own chain then refuses to dispatch
    // `second` at all -- its own pre-step check already sees the token
    // set -- so the `use` effect's own `attempt_once` sees
    // `VmError::Cancelled` while this is still its first (and only)
    // attempt, the shape this fix actually targets. A token already
    // cancelled *before* `execute_root` ever runs instead stops the
    // outer chain before ever reaching the `use` leaf at all, the
    // unrelated case `an_already_cancelled_token_stops_the_chain_
    // before_its_first_effect` already covers.
    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let ctx = run_ctx(&registry, &limiter);
    let observer = CancelOnStart {
        inner: RecordingObserver::new(),
        token: &token,
        target: "prime.step.first",
    };

    let inline_yaml = "effects:\n  - type: tool\n    name: first\n    provider: json\n    params: {mode: stringify, input: 1}\n  - type: tool\n    name: second\n    provider: json\n    params: {mode: stringify, input: 2}\n";
    let use_op = base_use_op(UseSource::Inline(electricity_bytecode::TemplateText::new(
        inline_yaml.to_string(),
        true,
        Escape::Html,
    )));
    let op = support::use_leaf(
        root_path().push_name("step"),
        "step",
        use_op.source,
        use_op.inputs,
        use_op.outputs,
        use_op.validate,
        use_op.retries,
        use_op.expect,
        OnError::Fail,
    );
    let root = support::chain_dynamic(root_path(), "prime", OnError::Fail, vec![op]);
    let result = electricity_vm::execute_root(
        &support::program(root),
        &store,
        &Value::None,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await;
    assert!(matches!(result, Err(VmError::Cancelled)), "got {result:?}");

    let events = observer.inner.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Start(p) if p == "prime.step")),
        "got {events:?}"
    );
    let end = events
        .iter()
        .find(|e| matches!(e, Event::Complete(p, _) if p == "prime.step"))
        .unwrap_or_else(|| panic!("prime.step's own start must be answered by an end: {events:?}"));
    assert_eq!(
        end,
        &Event::Complete(
            "prime.step".to_string(),
            Some("Interrupted (Ctrl-C/SIGINT)".to_string()),
        ),
    );

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let use_node = as_dict(get(prime, "step").unwrap());
    let meta = as_dict(get(use_node, "meta").unwrap());
    assert_eq!(
        get(meta, "error"),
        Some(&Value::Str("Interrupted (Ctrl-C/SIGINT)".to_string()))
    );
    assert!(
        matches!(get(meta, "completed_at"), Some(Value::Str(_))),
        "got {meta:?}"
    );
}
