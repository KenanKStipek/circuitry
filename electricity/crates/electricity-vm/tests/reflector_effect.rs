//! Issue #506: `reflector` effect execution -- integration
//! tests against a real, compiled-by-hand document (`execute_root`),
//! the same convention `tests/prompt_effect.rs`/`tests/use_effect.rs`
//! use. The inner planner prompt runs through a fake adapter (this
//! file's own copy of `prompt_effect.rs`'s `FakeAdapter`, a queued-
//! reply stand-in for the scripted adapter); the generated plan is an
//! ordinary `tool: json` effect, so these tests need only one queued
//! model reply per iteration.

mod support;

use async_trait::async_trait;
use electricity_bytecode::effects::{PromptContent, PromptOp, PromptType, ReflectorOp};
use electricity_bytecode::template::{Escape, TemplateText};
use electricity_bytecode::{EffectPath, LeafKind, NodeKind, OnError, Op, Region};
use electricity_value::Value;
use electricity_vm::adapter::{
    Adapter, AdapterError, AdapterRegistry, CallContext, CheckResult, GenerateOptions,
    GenerateResult, PyExc,
};
use electricity_vm::observer::InstanceId;
use electricity_vm::retry::RetryInfo;
use electricity_vm::{CancellationToken, Limiter, RunObserver, Store, VmError};
use indexmap::IndexMap;
use std::rc::Rc;
use support::{Event, RecordingObserver, chain_dynamic, json_registry, program, run_ctx};

fn root_path() -> EffectPath {
    EffectPath::root()
}

struct FakeAdapter {
    name: String,
    replies: std::cell::RefCell<std::collections::VecDeque<Result<GenerateResult, AdapterError>>>,
}

impl FakeAdapter {
    fn new(name: &str, replies: Vec<&str>) -> Self {
        FakeAdapter {
            name: name.to_string(),
            replies: std::cell::RefCell::new(replies.into_iter().map(FakeAdapter::text).collect()),
        }
    }

    fn text(text: &str) -> Result<GenerateResult, AdapterError> {
        Ok(GenerateResult {
            text: text.to_string(),
            raw: Value::None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            finish_reason: None,
            warnings: Vec::new(),
            cost_usd: None,
            citations: None,
        })
    }
}

#[async_trait(?Send)]
impl Adapter for FakeAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    async fn generate(
        &self,
        _model: &str,
        _prompt: &str,
        _options: &GenerateOptions,
        _call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        self.replies.borrow_mut().pop_front().unwrap_or_else(|| {
            Err(AdapterError {
                message: "FakeAdapter: no reply queued".to_string(),
                retry: RetryInfo::not_retryable(),
                py_class: PyExc::RuntimeError,
            })
        })
    }

    async fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            ..Default::default()
        }
    }
}

fn registry_with_scripted() -> AdapterRegistry {
    let mut adapters = AdapterRegistry::new();
    adapters.register(
        "scripted",
        Box::new(|_name, _cfg| {
            Ok(Box::new(FakeAdapter::new("scripted", Vec::new())) as Box<dyn Adapter>)
        }),
    );
    adapters
}

fn get<'a>(dict: &'a IndexMap<Value, Value>, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

fn as_dict(value: &Value) -> &IndexMap<Value, Value> {
    match value {
        Value::Dict(d) => d,
        other => panic!("expected a dict, got {other:?}"),
    }
}

fn plan_prompt(name: &str) -> Op {
    Op {
        path: root_path().push_name("plan_it").push_name(name),
        name: Some(name.to_string()),
        kind: NodeKind::Leaf(Box::new(LeafKind::Prompt(PromptOp {
            content: PromptContent::Template(TemplateText::new("", true, Escape::None)),
            prompt_type: PromptType::Text,
            schema: None,
            model: None,
            provider: None,
            provider_fallbacks: Vec::new(),
            routing_override: None,
            model_params: None,
            timeout_ms: None,
            deterministic: false,
            inputs: None,
            assets: Vec::new(),
            needs: Default::default(),
            retries: None,
            description: None,
            group: None,
            split_budget_tokens: None,
            split_enabled: None,
            split_max_parts: None,
            split_separator: None,
            split_merge_template: None,
        }))),
        on_error: OnError::Fail,
        labels: None,
        enabled: true,
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        label: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn reflector_leaf(
    name: &str,
    plan_from_step: &str,
    max_iterations: u32,
    generated_key: &str,
    stop_on_done: bool,
    prime_template: &str,
    max_effects: u32,
) -> Op {
    reflector_leaf_with_inner(
        name,
        plan_from_step,
        max_iterations,
        generated_key,
        stop_on_done,
        prime_template,
        max_effects,
        plan_prompt(plan_from_step),
    )
}

fn with_repairs(mut op: Op, max_repairs: u32) -> Op {
    if let NodeKind::Leaf(leaf) = &mut op.kind {
        if let LeafKind::Reflector(reflector) = leaf.as_mut() {
            reflector.max_repairs = max_repairs;
        }
    }
    op
}

/// A reflector leaf's own literal `allow_tools:` (#772), set after the
/// fact rather than threading one more parameter through every
/// [`reflector_leaf`] call site -- only the handful of tests whose
/// generated plan uses a tool its enclosing document (here, the bare
/// reflector leaf itself) doesn't use need one at all.
fn with_allow_tools(mut op: Op, names: &[&str]) -> Op {
    if let NodeKind::Leaf(leaf) = &mut op.kind {
        if let LeafKind::Reflector(reflector) = leaf.as_mut() {
            reflector.allow_tools = names.iter().map(|n| n.to_string()).collect();
        }
    }
    op
}

/// [`reflector_leaf`], with *inner_prompt* (normally [`plan_prompt`])
/// given by the caller instead -- lets a test build a plan step with
/// non-default fields (e.g. `provider:`) without duplicating every
/// other `ReflectorOp` field.
#[allow(clippy::too_many_arguments)]
fn reflector_leaf_with_inner(
    name: &str,
    plan_from_step: &str,
    max_iterations: u32,
    generated_key: &str,
    stop_on_done: bool,
    prime_template: &str,
    max_effects: u32,
    inner_prompt: Op,
) -> Op {
    let op = ReflectorOp {
        inner: Box::new(Region::Block {
            ops: vec![inner_prompt],
            overlay: false,
        }),
        plan_from_step: plan_from_step.to_string(),
        max_iterations,
        generated_key: generated_key.to_string(),
        stop_on_done,
        prime_template: TemplateText::new(prime_template, false, Escape::None),
        max_effects,
        max_repairs: 0,
        allow_tools: std::collections::BTreeSet::new(),
    };
    Op {
        path: root_path().push_name(name),
        name: Some(name.to_string()),
        kind: NodeKind::Leaf(Box::new(LeafKind::Reflector(op))),
        on_error: OnError::Fail,
        labels: None,
        enabled: true,
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        label: None,
    }
}

async fn run_reflector(
    reflector_op: Op,
    replies: Vec<&str>,
) -> (Store, RecordingObserver, Result<(), VmError>) {
    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let mut ctx = run_ctx(&registry, &limiter);
    let adapters = registry_with_scripted();
    ctx.default_adapter = Rc::new(FakeAdapter::new("scripted", replies));
    ctx.adapters = &adapters;
    ctx.model = "m";
    ctx.supported = electricity_bytecode::Supported::current(&[]);

    let root = chain_dynamic(root_path(), "prime", OnError::Fail, vec![reflector_op]);
    let observer = RecordingObserver::new();
    let result = electricity_vm::execute_root(
        &program(root),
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

#[tokio::test]
async fn a_basic_plan_runs_through_the_generated_use_child() {
    let plan_reply = "done: false\n\
         effects:\n  \
           - type: tool\n    \
             name: check\n    \
             provider: json\n    \
             params:\n      \
               mode: parse\n      \
               input: '{\"ok\": true}'\n";
    let leaf = with_allow_tools(
        reflector_leaf(
            "plan_it",
            "propose_steps",
            1,
            "generated",
            true,
            "plan it",
            8,
        ),
        &["json"],
    );
    let (store, observer, result) = run_reflector(leaf, vec![plan_reply]).await;
    result.unwrap();

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    assert_eq!(get(refl, "value"), Some(&Value::Bool(true)));

    let meta = as_dict(get(refl, "meta").unwrap());
    let iterations = match get(meta, "iterations").unwrap() {
        Value::List(items) => items,
        other => panic!("expected a list, got {other:?}"),
    };
    assert_eq!(iterations.len(), 1);
    let rec = as_dict(&iterations[0]);
    assert_eq!(get(rec, "done"), Some(&Value::Bool(false)));
    assert_eq!(get(rec, "stop"), Some(&Value::Bool(false)));
    assert_eq!(get(rec, "error"), Some(&Value::None));

    // The inner planner prompt wrote its own node under `plan_it.inner`,
    // the `Frame::rebased` run-time path -- never `plan_it.propose_steps`.
    let inner = as_dict(get(refl, "inner").unwrap());
    assert!(get(inner, "propose_steps").is_some());

    // The generated plan actually ran, under `plan_it.generated.iter_0`.
    let generated = as_dict(get(refl, "generated").unwrap());
    let iter0 = as_dict(get(generated, "iter_0").unwrap());
    let check = as_dict(get(iter0, "check").unwrap());
    assert_eq!(get(check, "value"), Some(&Value::Dict(check_value_ok())));

    assert!(
        observer
            .events()
            .iter()
            .any(|e| matches!(e, Event::Start(p) if p == "prime.plan_it.inner.propose_steps"))
    );
    assert!(
        observer
            .events()
            .iter()
            .any(|e| matches!(e, Event::Complete(p, None) if p == "prime.plan_it"))
    );
}

fn check_value_ok() -> IndexMap<Value, Value> {
    let mut d = IndexMap::new();
    d.insert(Value::Str("ok".to_string()), Value::Bool(true));
    d
}

/// A reused node (an unnamed loop's later pass, a `--resume`/`--state`
/// carryover) keeps no earlier pass's own label once a later render
/// comes back empty, as on `core/reflector.py`'s side (#861): the
/// reflector's own node pops `meta.label` instead of
/// leaving it. Two `execute_root` calls over the same `Store`, the
/// second with an empty `input.tag`, stand in for a reused node's
/// second pass.
#[tokio::test]
async fn a_reused_node_drops_its_stale_label_when_a_later_render_is_empty() {
    let mut reflector_op = reflector_leaf(
        "plan_it",
        "propose_steps",
        1,
        "generated",
        true,
        "plan it",
        8,
    );
    reflector_op.label = Some(TemplateText::new("{{input.tag}}", false, Escape::None));

    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let mut ctx = run_ctx(&registry, &limiter);
    let adapters = registry_with_scripted();
    ctx.default_adapter = Rc::new(FakeAdapter::new(
        "scripted",
        vec!["done: true\neffects: []", "done: true\neffects: []"],
    ));
    ctx.adapters = &adapters;
    ctx.model = "m";
    ctx.supported = electricity_bytecode::Supported::current(&[]);

    let root = chain_dynamic(root_path(), "prime", OnError::Fail, vec![reflector_op]);
    let observer = RecordingObserver::new();

    let mut first_input = IndexMap::new();
    first_input.insert(
        Value::Str("tag".to_string()),
        Value::Str("first".to_string()),
    );
    let mut first_dict = IndexMap::new();
    first_dict.insert(Value::Str("input".to_string()), Value::Dict(first_input));
    let first_ctx = Value::Dict(first_dict);

    electricity_vm::execute_root(
        &program(root.clone()),
        &store,
        &first_ctx,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await
    .unwrap();

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    let meta = as_dict(get(refl, "meta").unwrap());
    assert_eq!(get(meta, "label"), Some(&Value::Str("first".to_string())));

    let mut second_input = IndexMap::new();
    second_input.insert(Value::Str("tag".to_string()), Value::Str(String::new()));
    let mut second_dict = IndexMap::new();
    second_dict.insert(Value::Str("input".to_string()), Value::Dict(second_input));
    let second_ctx = Value::Dict(second_dict);

    electricity_vm::execute_root(
        &program(root),
        &store,
        &second_ctx,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await
    .unwrap();

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    let meta = as_dict(get(refl, "meta").unwrap());
    assert_eq!(get(meta, "label"), None);
}

#[tokio::test]
async fn done_true_with_stop_on_done_never_runs_the_generated_plan() {
    let plan_reply = "done: true\neffects:\n  - type: tool\n    name: check\n    provider: json\n";
    let leaf = reflector_leaf(
        "plan_it",
        "propose_steps",
        1,
        "generated",
        true,
        "plan it",
        8,
    );
    let (store, _observer, result) = run_reflector(leaf, vec![plan_reply]).await;
    result.unwrap();

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    assert_eq!(get(refl, "value"), Some(&Value::Bool(true)));

    let generated = as_dict(get(refl, "generated").unwrap());
    assert!(
        generated.is_empty(),
        "no plan should have run, got {generated:?}"
    );

    let meta = as_dict(get(refl, "meta").unwrap());
    // Success writes completed_at, like any other effect (#585) --
    // never created_at, which only the actual run of a generated plan
    // writes.
    assert!(get(meta, "created_at").is_none());
    assert!(get(meta, "completed_at").is_some());
}

#[tokio::test]
async fn an_inner_refusal_is_recorded_on_the_reflector_node_and_returned_unwrapped() {
    // A `VmError::Refused`
    // from the inner planner's own dispatch (an unbuildable
    // `adapter:`, `exec::prompt`'s own `is_unbuildable` check) used to
    // take the same no-record branch as `VmError::Cancelled` --
    // skipping the iteration record, `meta.error`, `completed_at`,
    // `value: false` and `effect_complete`'s own error text entirely.
    // PR #462 requires it recorded like an
    // ordinary failure, with the bare `Refused` value still returned
    // unwrapped so no enclosing `on_error: continue` ever absorbs it.
    let mut inner_prompt = plan_prompt("propose_steps");
    if let NodeKind::Leaf(leaf) = &mut inner_prompt.kind {
        if let LeafKind::Prompt(prompt_op) = leaf.as_mut() {
            // `litellm` has no electricity builder yet (#504) --
            // still an unbuildable, Circuitry-known adapter name, unlike
            // `openai`, which became real in that same change.
            prompt_op.provider = Some("litellm".to_string());
        }
    }
    let leaf = reflector_leaf_with_inner(
        "plan_it",
        "propose_steps",
        1,
        "generated",
        true,
        "plan it",
        8,
        inner_prompt,
    );
    let (store, _observer, result) = run_reflector(leaf, vec![]).await;
    let err = result.unwrap_err();
    assert!(
        matches!(err, VmError::Refused { .. }),
        "expected VmError::Refused, got {err:?}"
    );

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    assert_eq!(get(refl, "value"), Some(&Value::Bool(false)));

    let meta = as_dict(get(refl, "meta").unwrap());
    let error_text = match get(meta, "error").unwrap() {
        Value::Str(s) => s.clone(),
        other => panic!("expected a string error, got {other:?}"),
    };
    assert!(
        error_text.starts_with("inner_failed: "),
        "got {error_text:?}"
    );
    assert!(get(meta, "completed_at").is_some());

    let iterations = match get(meta, "iterations").unwrap() {
        Value::List(items) => items,
        other => panic!("expected a list, got {other:?}"),
    };
    assert_eq!(iterations.len(), 1);
    let rec = as_dict(&iterations[0]);
    assert_eq!(get(rec, "error"), Some(&Value::Str(error_text)));
}

#[tokio::test]
async fn an_oversized_plan_fails_with_the_exact_invalid_plan_text() {
    let plan_reply = "done: false\neffects:\n  \
        - {type: tool, name: a, provider: json}\n  \
        - {type: tool, name: b, provider: json}\n  \
        - {type: tool, name: c, provider: json}\n";
    let leaf = reflector_leaf(
        "plan_it",
        "propose_steps",
        1,
        "generated",
        true,
        "plan it",
        2,
    );
    let (store, _observer, result) = run_reflector(leaf, vec![plan_reply]).await;
    let err = result.unwrap_err();
    assert_eq!(
        err.to_string(),
        "prime.plan_it: invalid_plan: generated plan has 3 top-level effects, exceeds max_effects (2)"
    );

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    assert_eq!(get(refl, "value"), Some(&Value::Bool(false)));
    let meta = as_dict(get(refl, "meta").unwrap());
    assert_eq!(
        get(meta, "error"),
        Some(&Value::Str(
            "invalid_plan: generated plan has 3 top-level effects, exceeds max_effects (2)"
                .to_string()
        ))
    );
    assert!(get(meta, "completed_at").is_some());
}

#[tokio::test]
async fn a_generated_prompt_with_an_unbuildable_provider_is_refused_and_never_absorbed() {
    // Issue #506's own "Rust-only tests" list: a generated plan with a
    // `prompt` effect naming a provider this build has never built
    // (`provider: litellm` -- Circuitry-known, `electricity_vm::
    // adapter_names::ADAPTER_NAMES`, but absent from `electricity_
    // adapters::build_registry()`, issue #498's own
    // `is_unbuildable` check) is a mid-run `VmError::Refused`,
    // recorded on both the generated `use` node and this reflector's
    // own node (PR #462), and returned
    // unwrapped so an enclosing `on_error: continue` never absorbs it
    // (this test's own chain `dynamic` -- built by `run_reflector`'s
    // own `chain_dynamic` helper with `OnError::Fail` -- fails the
    // whole run exactly because of that). Not a model-mode `if`
    // anymore (issue #513 flipped `Supported::
    // model_condition` to `true`, so that construct no longer stays
    // refused): this one does, since #513 never touches adapter
    // buildability.
    let plan_reply = "done: false\neffects:\n  \
        - type: prompt\n    \
          name: check\n    \
          provider: litellm\n    \
          template: 'go?'\n";
    let leaf = reflector_leaf(
        "plan_it",
        "propose_steps",
        1,
        "generated",
        true,
        "plan it",
        8,
    );
    let (store, _observer, result) = run_reflector(leaf, vec![plan_reply]).await;
    let err = result.unwrap_err();
    assert!(
        matches!(err, VmError::Refused { .. }),
        "expected VmError::Refused, got {err:?}"
    );

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    assert_eq!(get(refl, "value"), Some(&Value::Bool(false)));

    let meta = as_dict(get(refl, "meta").unwrap());
    let error_text = match get(meta, "error").unwrap() {
        Value::Str(s) => s.clone(),
        other => panic!("expected a string error, got {other:?}"),
    };
    assert!(
        error_text.starts_with("generated_exec_failed: "),
        "got {error_text:?}"
    );
    assert!(get(meta, "completed_at").is_some());

    let generated = as_dict(get(refl, "generated").unwrap());
    let iter0 = as_dict(get(generated, "iter_0").unwrap());
    let use_meta = as_dict(get(iter0, "meta").unwrap());
    assert!(
        get(use_meta, "error").is_some(),
        "the generated use node's own meta.error must be set too"
    );
    assert!(get(use_meta, "completed_at").is_some());
}

#[tokio::test]
async fn a_generated_model_mode_if_now_runs() {
    // Issue #513: once `Supported::model_condition` is
    // `true`, a generated plan's own model-mode `if` is no longer a
    // refusal (the construct the test above used to probe before
    // #513 landed) -- it runs, through the same default adapter the
    // planner's own prompt used, consuming the next queued reply.
    let plan_reply = "done: false\neffects:\n  \
        - type: if\n    \
          name: check\n    \
          if:\n      \
            mode: model\n      \
            template: 'go?'\n    \
          then:\n      \
            - type: tool\n        \
              name: inner_tool\n        \
              provider: json\n        \
              params:\n          \
                mode: parse\n          \
                input: '{\"ok\": true}'\n    \
          else: []\n";
    let leaf = with_allow_tools(
        reflector_leaf(
            "plan_it",
            "propose_steps",
            1,
            "generated",
            true,
            "plan it",
            8,
        ),
        &["json"],
    );
    let (store, _observer, result) = run_reflector(leaf, vec![plan_reply, "yes"]).await;
    result.expect("a model-mode if inside a generated plan must now run, not refuse");

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    assert_eq!(get(refl, "value"), Some(&Value::Bool(true)));

    let generated = as_dict(get(refl, "generated").unwrap());
    let iter0 = as_dict(get(generated, "iter_0").unwrap());
    let use_meta = as_dict(get(iter0, "meta").unwrap());
    assert_eq!(get(use_meta, "error"), Some(&Value::None));
}

#[tokio::test]
async fn cancellation_during_the_planner_leaves_no_record() {
    // Issue #506's own "Rust-only tests" list, and this module's own
    // doc comment on "Fatal errors": a `VmError::Cancelled` observed
    // while the inner planner is running propagates with no value/meta
    // write at all -- not even the iteration record that was in
    // flight -- balanced only by this effect's own `effect_complete`.
    let leaf = reflector_leaf(
        "plan_it",
        "propose_steps",
        1,
        "generated",
        true,
        "plan it",
        8,
    );
    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let mut ctx = run_ctx(&registry, &limiter);
    let adapters = registry_with_scripted();
    ctx.default_adapter = Rc::new(FakeAdapter::new("scripted", Vec::new()));
    ctx.adapters = &adapters;
    ctx.model = "m";
    ctx.supported = electricity_bytecode::Supported::current(&[]);

    let root = chain_dynamic(root_path(), "prime", OnError::Fail, vec![leaf]);
    let inner = RecordingObserver::new();
    let observer = support::CancelOnStart {
        inner,
        token: &token,
        target: "prime.plan_it.inner.propose_steps",
    };
    let result = electricity_vm::execute_root(
        &program(root),
        &store,
        &Value::None,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await;
    assert_eq!(result.unwrap_err(), VmError::Cancelled);

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    // No real completed write at all for the reflector's own node --
    // only whatever `store.ensure_dict`'s own initial `setdefault`-
    // shaped writes (`value`, `meta.iterations`) and the unconditional
    // `meta.error` clear (#585) left behind at the very top of
    // `execute_reflector`, before the loop ever starts.
    assert_eq!(get(refl, "value"), Some(&Value::None));
    let meta = as_dict(get(refl, "meta").unwrap());
    assert_eq!(
        get(meta, "iterations"),
        Some(&Value::List(Vec::new())),
        "no iteration record for the cancelled pass"
    );
    assert_eq!(
        get(meta, "error"),
        Some(&Value::None),
        "cleared at the top of the run, not merely absent"
    );
    assert!(get(meta, "completed_at").is_none());

    assert!(
        observer
            .inner
            .events()
            .iter()
            .any(|e| matches!(e, Event::Complete(p, None) if p == "prime.plan_it")),
        "effect_complete must still fire, balanced, for the reflector's own start"
    );
}

/// The signal comes at the *nth* time that *event* happens.
struct SignalAt<'a> {
    inner: RecordingObserver,
    token: &'a CancellationToken,
    event: Event,
    nth: usize,
}

impl SignalAt<'_> {
    fn look(&self) {
        let events = self.inner.events();
        let times = events.iter().filter(|event| **event == self.event).count();
        if times == self.nth && events.last() == Some(&self.event) {
            self.token.request(2);
        }
    }
}

impl RunObserver for SignalAt<'_> {
    fn effect_start(&self, path: &EffectPath, label: Option<&str>) -> InstanceId {
        let instance = self.inner.effect_start(path, label);
        self.look();
        instance
    }

    fn effect_complete(
        &self,
        path: &EffectPath,
        instance: InstanceId,
        error: Option<&str>,
        completed_at_is_truthy: bool,
    ) {
        self.inner
            .effect_complete(path, instance, error, completed_at_is_truthy);
        self.look();
    }
}

/// Runs a reflector whose plans are all refused, with a signal at the *nth* time that
/// *event* happens. Gives the reflector's node, and how often the planner was asked.
async fn signalled_between_repairs(event: Event, nth: usize) -> (Value, usize) {
    let refused = "effects: [{type: tool, name: look, provider: telescope}]";
    let leaf = reflector_leaf(
        "plan_it",
        "propose_steps",
        2,
        "generated",
        true,
        "plan it",
        8,
    );
    let store = Store::new();
    let token = CancellationToken::new();
    let registry = json_registry();
    let limiter = Limiter::new();
    let mut ctx = run_ctx(&registry, &limiter);
    let adapters = registry_with_scripted();
    ctx.default_adapter = Rc::new(FakeAdapter::new("scripted", vec![refused; 8]));
    ctx.adapters = &adapters;
    ctx.model = "m";
    ctx.supported = electricity_bytecode::Supported::current(&[]);
    let root = chain_dynamic(
        root_path(),
        "prime",
        OnError::Fail,
        vec![with_repairs(leaf, 3)],
    );
    let observer = SignalAt {
        inner: RecordingObserver::new(),
        token: &token,
        event,
        nth,
    };
    let result = electricity_vm::execute_root(
        &program(root),
        &store,
        &Value::None,
        &ctx,
        &observer,
        &token,
        electricity_vm::Resume::No,
    )
    .await;
    assert_eq!(result.unwrap_err(), VmError::Cancelled);

    let events = observer.inner.events();
    let asked = Event::Start("prime.plan_it.inner.propose_steps".to_string());
    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    (
        get(prime, "plan_it").unwrap().clone(),
        events.iter().filter(|event| **event == asked).count(),
    )
}

/// The one record of a planning that a signal ended: how many plans were refused.
/// The reflector and its planning have no value.
fn repairs_when_the_signal_came(reflector: &Value) -> usize {
    let reflector = as_dict(reflector);
    assert_eq!(get(reflector, "value"), Some(&Value::None));
    let meta = as_dict(get(reflector, "meta").unwrap());
    let [record] = get(meta, "iterations").unwrap().as_list().unwrap() else {
        panic!("one record for one planning: {meta:?}");
    };
    let record = as_dict(record);
    assert_eq!(get(record, "error"), Some(&Value::None));
    get(record, "repairs").unwrap().as_list().unwrap().len()
}

#[tokio::test]
async fn a_signal_between_two_repairs_asks_nobody_again() {
    // The second plan has just been refused.
    let error = "Unknown plugin: 'telescope'";
    let (_, observer, result) = run_reflector(
        reflector_leaf("plan_it", "propose_steps", 1, "generated", true, "", 8),
        vec!["effects: [{type: tool, name: look, provider: telescope}]"; 8],
    )
    .await;
    assert!(result.unwrap_err().to_string().contains(error));
    let refused = observer
        .events()
        .into_iter()
        .find(|event| {
            matches!(event, Event::Complete(path, Some(_)) if path == "prime.plan_it.generated.iter_0")
        })
        .expect("a refused plan ends with its error");
    let (reflector, asked) = signalled_between_repairs(refused, 2).await;
    assert_eq!(asked, 2);
    assert_eq!(repairs_when_the_signal_came(&reflector), 2);
}

#[tokio::test]
async fn a_signal_while_a_repair_is_asked_for_ends_the_run() {
    let question = Event::Start("prime.plan_it.inner.propose_steps".to_string());
    let (reflector, asked) = signalled_between_repairs(question, 3).await;
    assert_eq!(asked, 3);
    assert_eq!(repairs_when_the_signal_came(&reflector), 2);
}

#[tokio::test]
async fn a_plan_with_a_ref_that_leads_nowhere_is_refused_before_its_first_step() {
    // Whether the `ref:` is a step of the plan or one inside its `inline:`
    // child (#1020).
    let child = "- {type: use, name: child, ref: something}";
    let in_inline = format!(
        "- {{type: use, name: outer, inline: 'effects: [{}]'}}",
        &child[2..]
    );
    for step in [child, &in_inline] {
        assert_a_plan_with_a_missing_ref_is_refused(step).await;
    }
}

async fn assert_a_plan_with_a_missing_ref_is_refused(step: &str) {
    let plan_reply = format!(
        "done: false\neffects:\n  - {{type: yield, name: first, template: hello}}\n  {step}\n"
    );
    let leaf = reflector_leaf(
        "plan_it",
        "propose_steps",
        1,
        "generated",
        true,
        "plan it",
        8,
    );
    let (store, observer, result) = run_reflector(leaf, vec![&plan_reply]).await;
    let started = |path: &str| {
        let events = observer.events();
        events
            .iter()
            .any(|e| matches!(e, Event::Start(p) if p == path))
    };
    assert!(started("prime.plan_it.generated.iter_0"));
    assert!(!started("prime.plan_it.generated.iter_0.first"));
    let err = result.unwrap_err();
    let text = err.to_string();
    assert!(
        text.starts_with("prime.plan_it: generated_exec_failed: use 'iter_0' -> inline: "),
        "got {text:?}"
    );
    assert!(
        text.contains(
            "Use effect 'child': ref 'something' did not resolve in any configured library \
             source (curation). Run `cof list` to see available entries."
        ),
        "got {text:?}"
    );

    let snapshot = store.snapshot(&store.root);
    let prime = as_dict(get(as_dict(&snapshot), "prime").unwrap());
    let refl = as_dict(get(prime, "plan_it").unwrap());
    assert_eq!(get(refl, "value"), Some(&Value::Bool(false)));
}
