//! `reflector` effect execution (`core/reflector.py`) -- issue #506.
//! A reflector runs an inner planning `dynamic` whose plan
//! step gets a "prime directive" prepended (`render_reflector_prime`,
//! rendered with Mustache -- issue #778), reads the plan step's text as
//! YAML, normalizes it (`extract_done_flag`: the `done:` flag, the
//! `steps:`/`plan:` spellings, a bare list), and runs the parsed
//! document straight as a synthesized `use: inline` child's own source
//! (`UseSource::InlineDocument`, never dumped back to YAML and
//! reparsed) under `<reflector>.<generated_key>.iter_<i>`
//! ([`super::use_::execute_use_or_refuse`]), for up to `max_iterations`
//! cycles.
//!
//! The reflector makes no model call of its own -- the planner is an
//! ordinary `prompt` ([`super::prompt::execute_prompt`], run
//! through [`super::dynamic::execute_dynamic`] like any other nested
//! `dynamic`), and the generated document is an ordinary inline `use`
//! child. This module is the glue between them, plus the
//! pieces only the reflector needs: the prime renderer, the plan
//! normalizer, and [`crate::Frame::rebased`] (the inner dynamic's own
//! paths -- compiled at `<refl>.<step>`, never `<refl>.inner.<step>`,
//! `electricity-compiler::compile::leaves::compile_reflector`'s own
//! scope choice -- have to *report* `<refl>.inner.<step>` at run time).
//!
//! **Node key order, `setdefault` semantics (copied as-is, a documented
//! M1 bug-compatibility item).** `node = store.ensure_dict(name)`, then
//! `value`/`meta`/`generated_key` are every one `setdefault`-shaped: a
//! reused node (an unnamed loop's later pass, a reflector inside an
//! unnamed `if` inside a loop) keeps its own earlier content, so
//! `meta.iterations` keeps growing across passes; `meta.error` is
//! cleared at the top of every run (below), so a stale one from an
//! earlier failed pass never survives a later successful one (#585).
//! Success leaves `meta` as `{"iterations": [...], "completed_at":
//! ...}` -- `completed_at` set like any other effect's (#585), so
//! `--resume` skips a finished reflector whole; never `created_at`,
//! which only the actual run of a generated plan writes.
//!
//! **Fatal errors, never absorbed, never wrapped** (`VmError::is_fatal`).
//! [`VmError::Cancelled`] propagates with no error on the record, balanced
//! only by this effect's own `effect_complete`: during the planning there is no
//! record of that iteration at all, and a plan that was running stays there as
//! it was put before it began, so that a run can go on in it. A [`VmError::Refused`]
//! either the inner planner's own dispatch (an unbuildable `adapter:`)
//! or a generated child's own fresh compile turns up (PR #462)
//! *is* recorded on this effect's own node
//! either way -- the iteration record, `meta.error`, `completed_at`,
//! `value: false` and `effect_complete`'s own error text, exactly like
//! an ordinary failure -- but the bare, unwrapped `Refused` value is
//! what this effect actually returns, never folded into the usual
//! `RuntimeError(rec.error)` wrap, so no enclosing `on_error: continue`
//! can ever absorb it (PR #510: the
//! inner-planner case used to skip every one of those writes, taking
//! the same no-record branch as `VmError::Cancelled`).

use super::live_scope::LiveRoot;
use super::resume::{Level, Resume};
use super::use_::{clean_yaml_fences, execute_use_or_refuse};
use super::{CtxChain, CtxSource, key, store_err};
use crate::exec::dynamic::{ask_again, execute_dynamic, now_iso};
use crate::frame::PlanQuestion;
use crate::{CancellationToken, Frame, NodeRef, RunContext, RunObserver, Slot, Store, VmError};
use electricity_bytecode::{
    Escape, LeafKind, NodeKind, OnError, Op, PromptContent, PromptOp, ReflectorOp, Region,
    RetryPolicy, TemplateText, UseOp, UseSource,
};
use electricity_value::pycompat::{is_py_whitespace, py_strip};
use electricity_value::{Dict, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// `_render_reflector_prime`'s own four fixed lines, verbatim.
const CRITICAL_WARNING: &str = "CRITICAL: The next system will parse your response as YAML. If you include ANY markdown (like **bold**, *italics*, backticks, or headings), parsing fails.\nDo not output any '*' characters except as plain text INSIDE a YAML quoted string.\nNever use *, **, backticks, headings, or bullet prose outside YAML.\nEvery line must be valid YAML.\n";

/// What the question for a repair shows at most: of the refused plan, and of the
/// reasons. The record has all of the plan.
const SHOWN_PLAN_MAX_CHARS: usize = 20_000;
const SHOWN_REASONS_MAX: usize = 20;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_reflector(
    op: &Op,
    reflector: &ReflectorOp,
    store: &Store,
    parent: &NodeRef,
    ctx_chain: &CtxChain,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    // `--from` a step of the planning or of a plan, or `--resume`: that goes on in a
    // plan that hasn't ended (#1230), never in the planning.
    resume: Resume,
) -> Result<(), VmError> {
    let name = op
        .name
        .as_deref()
        .expect("a reflector effect's own Op always carries a name");
    let node = store.ensure_dict(parent, key(name)).map_err(store_err)?;
    if !node.borrow().contains_key(&key("value")) {
        store.set_leaf(&node, key("value"), Value::None);
    }
    let meta_node = store.ensure_dict(&node, key("meta")).map_err(store_err)?;
    let mut start = resume.placed().map(|cursor| match cursor.level() {
        Level::Iteration {
            iteration,
            planning,
        } => Start {
            iteration: *iteration,
            planning: *planning,
            rest: cursor.rest(),
            is_placed: true,
        },
        level => unreachable!("a reflector was given {level:?}"),
    });
    let generated = store
        .ensure_dict(&node, key(&reflector.generated_key))
        .map_err(store_err)?;
    let mut plans = recorded_iterations(store, &meta_node);
    if start.is_none() {
        let generated = store.snapshot(&generated);
        let generated = generated.as_dict();
        if let Some(last) = plans.last().filter(|last| !plan_ended(last, generated)) {
            // The run ended in this plan.
            start = (resume
                .is_saved()
                .then(|| can_go_on(last, generated))
                .flatten())
            .filter(|i| *i < std::cmp::max(1, reflector.max_iterations))
            .map(|iteration| Start {
                iteration,
                planning: false,
                rest: resume.clone(),
                is_placed: false,
            });
            if start.is_none() {
                plans.pop(); // Another one is made.
            }
        }
    }
    // Where the record of the next iteration goes.
    let mut at = plans.len();
    if start.as_ref().is_some_and(|start| !start.planning) {
        at = at.saturating_sub(1);
    }
    store.set_leaf(&meta_node, key("iterations"), Value::List(plans));
    // A rerun (resumed after an earlier failed attempt, or any other
    // reason this reflector runs again) starts with a clean slate --
    // `effect_completed_ok` cares about *this* attempt's own outcome,
    // not a stale `meta.error` a prior one left behind (`core/
    // reflector.py::ReflectorRuntime.execute`'s own matching clear).
    store.set_leaf(&meta_node, key("error"), Value::None);
    super::pop_leaf(&meta_node, "completed_at");

    // An optional label (#861), rendered against exactly the context a
    // sibling effect at this position sees (as `core/reflector.py::
    // ReflectorRuntime.execute` does): the reflector
    // itself takes no `ctx` of its own for its plan templates (each
    // iteration below builds that context fresh), but its label is one
    // context whatever the type, the same `ctx_chain` walk every other
    // effect's own label already uses.
    let live_root = LiveRoot::new(ctx_chain, store, frame);
    let (label, label_warning) = super::render_effect_label(op.label.as_ref(), &live_root);
    if let Some(warning) = label_warning {
        let name_repr = Value::Str(name.to_string()).py_repr();
        log::warn!("Reflector {name_repr}: {warning}");
    }
    if let Some(label) = &label {
        store.set_leaf(&meta_node, key("label"), Value::Str(label.clone()));
    } else {
        super::pop_leaf(&meta_node, "label");
    }

    let effect_path = frame.effect_path(&op.path);
    let instance = observer.effect_start(&effect_path, label.as_deref());

    let iterations = std::cmp::max(1, reflector.max_iterations);
    if let Some(first) = start.as_ref().map(|start| start.iteration) {
        if first >= iterations {
            observer.effect_complete(&effect_path, instance, None, false);
            observer.write();
            return Err(VmError::ChildChanged(format!(
                "There is no iteration {first} of {effect_path} any more. max_iterations is \
                 {iterations} now."
            )));
        }
    }
    let stop = frame.stop_after();

    for i in start.as_ref().map_or(0, |start| start.iteration)..iterations {
        let rec = match run_iteration(
            i,
            op,
            reflector,
            store,
            &node,
            &meta_node,
            parent,
            frame,
            run_ctx,
            observer,
            token,
            start.as_ref().filter(|start| start.iteration == i),
            at,
        )
        .await
        {
            Ok(rec) => rec,
            Err(e) => {
                if matches!(e, VmError::Stopped) {
                    store.set_leaf(&node, key("value"), Value::None);
                }
                // The run ends: see this module's own doc comment on
                // "Fatal errors". The start is still balanced.
                observer.effect_complete(
                    &effect_path,
                    instance,
                    None,
                    super::completed_at_is_truthy(store, &meta_node),
                );
                observer.write();
                return Err(e);
            }
        };

        put_iteration_record(store, &meta_node, at, &rec);
        at += 1;
        observer.write();
        // `--until`: the step was in this plan. Without an error or a next
        // iteration the reflector ends as always, and what is around it stops.
        if let Some(stop) = stop.filter(|stop| stop.take().is_some()) {
            if rec.error.is_none() && !rec.stop && i + 1 < iterations {
                store.set_leaf(&node, key("value"), Value::None);
                observer.effect_complete(&effect_path, instance, None, false);
                observer.write();
                return Err(VmError::Stopped);
            }
            stop.hand_on();
        }

        if let Some(mut error_text) = rec.error.clone() {
            if rec.refused > 1 {
                error_text = format!(
                    "{} plans were refused. The last one: {error_text}",
                    rec.refused
                );
            }
            store.set_leaf(&node, key("value"), Value::Bool(false));
            store.set_leaf(&meta_node, key("error"), Value::Str(error_text.clone()));
            store.set_leaf(&meta_node, key("completed_at"), Value::Str(now_iso()));
            observer.effect_complete(
                &effect_path,
                instance,
                Some(&error_text),
                super::completed_at_is_truthy(store, &meta_node),
            );
            observer.write();
            return match rec.fatal {
                Some(fatal) => Err(fatal),
                None => Err(VmError::tool(error_text)),
            };
        }

        if rec.stop {
            store.set_leaf(&node, key("value"), Value::Bool(true));
            store.set_leaf(&meta_node, key("completed_at"), Value::Str(now_iso()));
            observer.effect_complete(
                &effect_path,
                instance,
                None,
                super::completed_at_is_truthy(store, &meta_node),
            );
            observer.write();
            return Ok(());
        }
    }

    store.set_leaf(&node, key("value"), Value::Bool(true));
    store.set_leaf(&meta_node, key("completed_at"), Value::Str(now_iso()));
    observer.effect_complete(
        &effect_path,
        instance,
        None,
        super::completed_at_is_truthy(store, &meta_node),
    );
    observer.write();
    Ok(())
}

/// One reflector iteration: prime -> plan -> validate -> execute via
/// `use(inline)` -- `ReflectorRuntime._run_iteration`. `Err` only ever
/// carries [`VmError::Cancelled`] (this module's own doc comment,
/// "Fatal errors"); every other failure -- including a generated
/// child's own [`VmError::Refused`] -- comes back as `Ok(rec)` with
/// [`IterationRecord::error`] (and, for `Refused`, [`IterationRecord::fatal`])
/// set, so the caller can still append the record before deciding how
/// to propagate.
#[allow(clippy::too_many_arguments)]
async fn run_iteration(
    i: u32,
    op: &Op,
    reflector: &ReflectorOp,
    store: &Store,
    node: &NodeRef,
    meta_node: &NodeRef,
    parent: &NodeRef,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    start: Option<&Start>,
    at: usize,
) -> Result<IterationRecord, VmError> {
    if token.is_set() {
        return Err(VmError::Cancelled);
    }
    if let Some(start) = start.filter(|start| !start.planning) {
        // Its plan is made: it goes on in there.
        let rec = recorded_iterations(store, meta_node)
            .get(at)
            .and_then(IterationRecord::from_value);
        if let Some((plan, mut rec)) = rec.and_then(|rec| Some((rec.parsed.clone()?, rec))) {
            let reasons = run_plan(
                &mut rec,
                plan,
                op,
                reflector,
                store,
                node,
                parent,
                frame,
                run_ctx,
                observer,
                token,
                start.rest.clone(),
            )
            .await?;
            if start.is_placed || reasons.is_none() {
                return Ok(rec);
            }
            // What is around it has changed (`--force`), and refuses this plan now.
            let mut plans = recorded_iterations(store, meta_node);
            plans.truncate(at);
            store.set_leaf(meta_node, key("iterations"), Value::List(plans));
            let generated = store
                .ensure_dict(node, key(&reflector.generated_key))
                .map_err(store_err)?;
            super::pop_leaf(&generated, &format!("iter_{i}"));
        }
    }
    let mut rec = IterationRecord {
        i,
        plan_from_step: reflector.plan_from_step.clone(),
        done: false,
        stop: false,
        parsed: None,
        error: None,
        fatal: None,
        plan_text: String::new(),
        repairs: Vec::new(),
        refused: 0,
    };

    // ── Phase 1: prime ────────────────────────────────────────────
    let goal = best_effort_goal(store);
    let context = best_effort_context(store);
    let fields: [(&str, Value); 3] = [
        ("goal", Value::Str(goal)),
        ("context", Value::Str(context)),
        ("max_effects", Value::from(i64::from(reflector.max_effects))),
    ];
    let prime_text = match render_reflector_prime(&reflector.prime_template.source, &fields) {
        Ok(text) => text,
        // Unreachable for any `prime_template` that compiled: a
        // malformed Mustache template is a document error at compile
        // time (`electricity-compiler::compile::leaves::compile_reflector`),
        // and goal/context/max_effects are plain scalars no render of
        // theirs can fail on. Recorded the same way as any other phase
        // failure rather than special-cased further.
        Err(e) => {
            return failed_planning(&mut rec, format!("prime_render_failed: {e}"), token)
                .map(|()| rec);
        }
    };

    // ── Phase 2: inner dynamic, with the prime prepended ──────────
    let prepared_inner =
        prepend_prime_to_plan_prompt(&reflector.inner, &reflector.plan_from_step, &prime_text);
    let inner_op = Op {
        path: op.path.clone(),
        name: Some("inner".to_string()),
        kind: NodeKind::Control(prepared_inner),
        on_error: OnError::Fail,
        labels: None,
        enabled: true,
        // Synthesized, with no `resume:` of its own -- never read.
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        // Synthesized -- a reflector's own inner dynamic has no `label:`
        // of its own, same as every other generated field here.
        label: None,
    };
    // Issue #516 §4(c): a reflector's own inner `dynamic` always resets
    // to display depth 0, regardless of the reflector's own ambient
    // depth -- the one case `core/dynamic.py::_execute_effect` never
    // threads `self.depth` into (`ReflectorRuntime` is built with no
    // `depth=` keyword at all, so Python's own default applies).
    let inner_frame = frame
        .rebased(&op.path, &op.path.push_name("inner"))
        .with_display_depth(crate::complexity::depth::REFLECTOR_RESET);
    // Not one in an unnamed `if` or loop, which writes to the same path.
    let planner = plan_prompt(&inner_op, &reflector.plan_from_step);
    let asked = Rc::new(PlanQuestion {
        path: inner_frame.effect_path(&op.path.push_name(reflector.plan_from_step.clone())),
        sent: RefCell::new(None),
    });
    let inner_frame = inner_frame.planning(Rc::clone(&asked));
    let empty_chain: CtxChain = Vec::new();
    // Only `--from` goes into the planning. `--resume` makes a plan from its beginning.
    let inner_result = execute_dynamic(
        &inner_op,
        store,
        node,
        &empty_chain,
        &inner_frame,
        run_ctx,
        observer,
        token,
        (start.filter(|start| start.planning)).map_or(Resume::No, |start| start.rest.clone()),
        true,
    )
    .await;
    let stop = frame.stop_after();
    if let Some(stop) = stop.filter(|_| !matches!(&inner_result, Err(e) if e.is_fatal())) {
        stop.effect_ended(&inner_frame.effect_path(&inner_op.path));
    }
    match inner_result {
        Ok(()) => {}
        Err(e @ (VmError::Cancelled | VmError::Stopped | VmError::ChildChanged(_))) => {
            return Err(e);
        }
        // A `VmError::Refused` the inner planner's own dispatch finds
        // (an unbuildable `adapter:`, `exec::prompt::execute_prompt`'s
        // own up-front `RefusalReason::UnsupportedAdapter` check) is
        // fatal for *control* only (`VmError::is_fatal`'s own doc
        // comment, PR #462) -- recorded here
        // exactly like an ordinary `inner_failed:` (the iteration
        // record, `meta.error`, `completed_at`, `value: false` and
        // `effect_complete`'s own error text, this module's own doc
        // comment on "Fatal errors"), with `IterationRecord::fatal` set
        // so [`execute_reflector`] still re-raises the bare, unwrapped
        // `Refused` afterward rather than folding it into the usual
        // `RuntimeError(rec.error)` wrap -- this branch used to fall
        // into the same arm as `Cancelled` below, skipping every one
        // of those writes and `effect_complete` itself.
        Err(e @ VmError::Refused { .. }) => {
            rec.error = Some(format!("inner_failed: {e}"));
            rec.fatal = Some(e);
            return Ok(rec);
        }
        Err(e) => {
            rec.error = Some(format!("inner_failed: {e}"));
            return Ok(rec);
        }
    }

    // On the record before the plan runs: a run that ends in the plan can be taken
    // up there later.
    put_iteration_record(store, meta_node, at, &rec);
    loop {
        if stop.is_some_and(|stop| stop.take().is_some()) {
            return Err(VmError::Stopped);
        }
        let reasons = check_and_run(
            &mut rec, op, reflector, store, node, meta_node, parent, frame, run_ctx, observer,
            token, at,
        )
        .await?;
        let Some(reasons) = reasons else {
            return Ok(rec);
        };
        // `None`: no prompt of this run wrote the plan, so there is nobody to ask.
        let question = asked.sent.borrow().clone();
        let may_ask = rec.repairs.len() < reflector.max_repairs as usize;
        let (Some(question), Some(planner)) = (question.filter(|_| may_ask), planner) else {
            rec.refused = rec.repairs.len() + 1;
            return Ok(rec);
        };

        // ── The plan was refused: the step that wrote it is asked again ──
        if let Some(stop) = stop {
            stop.take(); // `--until` the plan: the next one, or a step in it.
        }
        let plan_text = std::mem::take(&mut rec.plan_text);
        let again = repair_question(&question, &plan_text, &reasons).map_err(VmError::tool)?;
        let mut refused = Dict::new();
        refused.insert(key("plan_text"), Value::Str(plan_text));
        refused.insert(
            key("error"),
            rec.error.take().map_or(Value::None, Value::Str),
        );
        rec.repairs.push(Value::Dict(refused));
        rec.fatal = None;
        rec.done = false;
        rec.stop = false;
        rec.parsed = None;
        put_iteration_record(store, meta_node, at, &rec);
        // The next plan may end without a step: nothing of this one stays.
        let generated = store
            .ensure_dict(node, key(&reflector.generated_key))
            .map_err(store_err)?;
        super::pop_leaf(&generated, &format!("iter_{i}"));
        // An interrupt or a limit for the whole run ends it here.
        if token.is_set() {
            return Err(VmError::Cancelled);
        }
        let again = plan_prompt_asking(planner, &again);
        match ask_again(
            &inner_op,
            &again,
            store,
            node,
            &inner_frame,
            run_ctx,
            observer,
            token,
        )
        .await
        {
            Ok(()) => {}
            Err(e @ (VmError::Cancelled | VmError::Stopped | VmError::ChildChanged(_))) => {
                return Err(e);
            }
            Err(e) => {
                rec.error = Some(format!("inner_failed: {e}"));
                rec.fatal = matches!(e, VmError::Refused { .. }).then_some(e);
                return Ok(rec);
            }
        }
        // The next repair begins with the first question, not with this one.
        *asked.sent.borrow_mut() = Some(question);
    }
}

/// `ReflectorRuntime._check_and_run`: reads the plan that the planning step wrote,
/// and runs it. The reasons if it was refused: no step of it ran. *rec* has what
/// became of it.
#[allow(clippy::too_many_arguments)]
async fn check_and_run(
    rec: &mut IterationRecord,
    op: &Op,
    reflector: &ReflectorOp,
    store: &Store,
    node: &NodeRef,
    meta_node: &NodeRef,
    parent: &NodeRef,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    at: usize,
) -> Result<Option<Vec<String>>, VmError> {
    // ── Phase 3: plan text ─────────────────────────────────────────
    rec.plan_text = get_plan_text(store, node, &reflector.plan_from_step);
    put_iteration_record(store, meta_node, at, rec);

    if run_ctx.dry_run {
        rec.done = true;
        rec.stop = true;
        return Ok(None);
    }

    // ── Phase 4: done flag + normalize ─────────────────────────────
    let (done, parsed_plan) = match extract_done_flag(&rec.plan_text) {
        Ok(v) => v,
        Err(e) => {
            return failed_planning(rec, format!("parse_failed: {e}"), token)
                .map(|()| Some(vec![e]));
        }
    };
    rec.done = done;

    let Some(parsed_plan) = parsed_plan else {
        rec.stop = true;
        return Ok(None);
    };

    let stopping = done && reflector.stop_on_done;

    let effects_value = match &parsed_plan {
        Value::Dict(d) => d
            .get(&Value::Str("effects".to_string()))
            .cloned()
            .unwrap_or(Value::List(Vec::new())),
        _ => Value::List(Vec::new()),
    };
    rec.parsed = Some(parsed_plan.clone());
    if !py_truthy(&effects_value) {
        rec.stop = true;
        return Ok(None);
    }
    if !stopping {
        if let Value::List(items) = &effects_value {
            if items.len() > reflector.max_effects as usize {
                let too_long = format!(
                    "generated plan has {} top-level effects, exceeds max_effects ({})",
                    items.len(),
                    reflector.max_effects
                );
                return failed_planning(rec, format!("invalid_plan: {too_long}"), token)
                    .map(|()| Some(vec![too_long]));
            }
        }
    }
    if stopping {
        rec.stop = true;
        return Ok(None);
    }

    // ── Phase 5: validate + compile + execute via use(inline) ─────
    put_iteration_record(store, meta_node, at, rec);
    run_plan(
        rec,
        parsed_plan,
        op,
        reflector,
        store,
        node,
        parent,
        frame,
        run_ctx,
        observer,
        token,
        Resume::No,
    )
    .await
}

/// *rec* ends with *error*, which nothing that ran has raised. As a tool's
/// failure: once the signal is there, it is the interrupt's. A limit is asked for
/// before the next step, and this error is on the record then.
fn failed_planning(
    rec: &mut IterationRecord,
    error: String,
    token: &CancellationToken,
) -> Result<(), VmError> {
    if token.is_signalled() {
        return Err(VmError::Cancelled);
    }
    rec.error = Some(error);
    Ok(())
}

/// The step that a plan runs as. *generating_path* is the reflector's own.
pub(crate) fn plan_use_op(
    reflector: &ReflectorOp,
    plan: Value,
    generating_path: Option<String>,
) -> UseOp {
    UseOp {
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        parent_trusted: false,
        source: UseSource::InlineDocument(plan),
        inputs: None,
        outputs: None,
        validate: true,
        retries: RetryPolicy::default(),
        expect: None,
        description: None,
        allow_tools: reflector.allow_tools.clone(),
        // A reflector's plan has no author template of its own to
        // compare against -- it is unconditionally generated (#772).
        force_generated: true,
        // Named in a refusal as the effect to add allow_tools to -- the
        // reflector's own run-absolute path, not the synthetic use's
        // (#811; see `Frame::effect_path`'s own doc comment).
        generating_effect_path_override: generating_path,
        model: None,
        provider: None,
    }
}

/// `core/reflector.py::ReflectorRuntime._run_plan`: validates, compiles and runs
/// *plan* as an inline `use`. The reasons if it was refused before that.
#[allow(clippy::too_many_arguments)]
async fn run_plan(
    rec: &mut IterationRecord,
    parsed_plan: Value,
    op: &Op,
    reflector: &ReflectorOp,
    store: &Store,
    node: &NodeRef,
    parent: &NodeRef,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    resume: Resume,
) -> Result<Option<Vec<String>>, VmError> {
    if token.is_set() {
        return Err(VmError::Cancelled);
    }
    let gen_node = store
        .ensure_dict(node, key(&reflector.generated_key))
        .map_err(store_err)?;
    let iter_name = format!("iter_{}", rec.i);
    let use_op = plan_use_op(
        reflector,
        parsed_plan,
        Some(frame.effect_path(&op.path).to_string()),
    );
    let use_path = op
        .path
        .push_name(reflector.generated_key.clone())
        .push_name(iter_name.clone());
    let use_synth_op = Op {
        path: use_path,
        name: Some(iter_name),
        kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
        on_error: OnError::Fail,
        labels: None,
        enabled: true,
        // `use_op`'s own `resume_mode` lives on the `UseOp` itself --
        // never read here.
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        // Synthesized -- a reflector's own generated `use` step has no
        // `label:` of its own.
        label: None,
    };
    // `_store_root(store)` at the top level: the reflector's own
    // *containing* scope (`parent`), never the inherited `CtxChain` --
    // this module's own doc comment, and the Rust design's own "pass a
    // `ParamsCtx` over the containing parent `NodeRef` alone" rule. A
    // live chain (not a one-shot snapshot) so a later iteration sees
    // whatever the containing scope has written since, matching
    // Python's own live dict reference.
    let gen_ctx_chain: CtxChain = vec![CtxSource::Live(parent.clone())];
    let live_root = LiveRoot::new(&gen_ctx_chain, store, frame);
    // Same reset as the inner `dynamic` above -- the generated `use`
    // (`UseRuntime` built with no `depth=` either) runs at display
    // depth 0, so its own child root `dynamic` ([`Frame::nested`]'s own
    // `+1`) lands at depth 1, matching issue #516 §4(c)'s last row.
    let gen_frame = frame.with_display_depth(crate::complexity::depth::REFLECTOR_RESET);
    let mut refusal = None;
    let use_result = execute_use_or_refuse(
        &use_synth_op,
        &use_op,
        store,
        &gen_node,
        &live_root,
        &gen_frame,
        run_ctx,
        observer,
        token,
        resume,
        &mut refusal,
    )
    .await;
    if let Some(stop) = frame
        .stop_after()
        .filter(|_| !matches!(&use_result, Err(e) if e.is_fatal()))
    {
        stop.effect_ended(&frame.effect_path(&use_synth_op.path));
    }
    match use_result {
        Ok(()) => return Ok(None),
        Err(e @ (VmError::Cancelled | VmError::Stopped | VmError::ChildChanged(_))) => {
            return Err(e);
        }
        Err(e @ VmError::Refused { .. }) => {
            rec.error = Some(format!("generated_exec_failed: {e}"));
            rec.fatal = Some(e);
        }
        Err(e) => {
            rec.error = Some(format!("generated_exec_failed: {e}"));
        }
    }
    Ok(refusal)
}

/// Where a run starts that begins in this reflector.
struct Start {
    iteration: u32,
    /// In the planning, not in the plan.
    planning: bool,
    rest: Resume,
    /// By `--from`, not by `--resume`.
    is_placed: bool,
}

/// `rec = {"i":..., "plan_from_step":..., "done":..., "stop":...,
/// "parsed":..., "error":..., "plan_text":...}` -- key order pinned
/// by [`IterationRecord::to_value`]. `raw_plan_text` (Python's own
/// verbose-only key) is never added -- a documented divergence, M1
/// settled question ("Settled questions" section): electricity has no
/// verbose mode.
struct IterationRecord {
    i: u32,
    plan_from_step: String,
    done: bool,
    stop: bool,
    parsed: Option<Value>,
    error: Option<String>,
    /// `Some` only for a generated child's own [`VmError::Refused`] --
    /// the exact value [`execute_reflector`] re-raises unwrapped
    /// instead of its usual `RuntimeError(rec.error)` wrap. `None`
    /// means an ordinary failure, or no failure at all.
    fatal: Option<VmError>,
    plan_text: String,
    /// The refused plans before the one that counts, `{plan_text, error}` each.
    repairs: Vec<Value>,
    /// How many plans were refused when nobody was asked for another one. Not on
    /// the record.
    refused: usize,
}

impl IterationRecord {
    /// The record of an earlier run, whose plan goes on.
    fn from_value(record: &Value) -> Option<Self> {
        let record = record.as_dict()?;
        let get = |name: &str| record.get(&Value::from(name));
        let text = |name: &str| get(name).and_then(Value::as_str).unwrap_or("").to_string();
        let is_true = |name: &str| matches!(get(name), Some(Value::Bool(true)));
        Some(IterationRecord {
            i: super::loop_::small_int(get("i").cloned())?,
            plan_from_step: text("plan_from_step"),
            done: is_true("done"),
            stop: is_true("stop"),
            parsed: get("parsed").filter(|plan| **plan != Value::None).cloned(),
            error: None,
            fatal: None,
            plan_text: text("plan_text"),
            repairs: get("repairs")
                .and_then(Value::as_list)
                .map(<[Value]>::to_vec)
                .unwrap_or_default(),
            refused: 0,
        })
    }

    fn to_value(&self) -> Value {
        let mut d = Dict::new();
        d.insert(Value::Str("i".to_string()), Value::from(i64::from(self.i)));
        d.insert(
            Value::Str("plan_from_step".to_string()),
            Value::Str(self.plan_from_step.clone()),
        );
        d.insert(Value::Str("done".to_string()), Value::Bool(self.done));
        d.insert(Value::Str("stop".to_string()), Value::Bool(self.stop));
        d.insert(
            Value::Str("parsed".to_string()),
            self.parsed.clone().unwrap_or(Value::None),
        );
        d.insert(
            Value::Str("error".to_string()),
            self.error.clone().map(Value::Str).unwrap_or(Value::None),
        );
        d.insert(
            Value::Str("plan_text".to_string()),
            Value::Str(self.plan_text.clone()),
        );
        if !self.repairs.is_empty() {
            d.insert(key("repairs"), Value::List(self.repairs.clone()));
        }
        Value::Dict(d)
    }
}

fn recorded_iterations(store: &Store, meta_node: &NodeRef) -> Vec<Value> {
    match store.peek(meta_node, &key("iterations")) {
        Some(Slot::Value(v)) => v.as_list().map(<[Value]>::to_vec).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// `core/reflector.py::plan_ended`: whether a plan in `meta.iterations` got to
/// its end, or to an error.
pub(crate) fn plan_ended(record: &Value, generated: Option<&Dict>) -> bool {
    let get = |name: &str| record.as_dict()?.get(&Value::from(name));
    let node = get("i")
        .and_then(|i| generated?.get(&Value::from(format!("iter_{}", i.py_str()))))
        .and_then(|node| node.as_dict()?.get(&Value::from("meta"))?.as_dict());
    super::is_truthy(get("error"))
        || super::is_truthy(get("stop"))
        || crate::rewind::finished_ok(node)
}

/// `ReflectorRuntime._can_go_on`: the iteration of *record* if the state has its plan, and
/// that it hadn't ended. Its node may have no `inputs` yet: the state can be from the moment in
/// which the plan began.
fn can_go_on(record: &Value, generated: Option<&Dict>) -> Option<u32> {
    let i = super::loop_::small_int(record.as_dict()?.get(&key("i")).cloned())?;
    let node = generated?.get(&Value::from(format!("iter_{i}")))?;
    let meta = node.as_dict()?.get(&key("meta"))?.as_dict()?;
    let has_plan = matches!(record.as_dict()?.get(&key("parsed")), Some(Value::Dict(_)));
    (has_plan && !super::is_truthy(meta.get(&key("completed_at")))).then_some(i)
}

/// `core/reflector.py::goes_on_in_a_plan`: whether a resumed run goes on in the last plan of the
/// *reflector* with this *node*. Otherwise it begins again with its first planning.
pub(crate) fn goes_on_in_a_plan(store: &Store, reflector: &ReflectorOp, node: &NodeRef) -> bool {
    let child = |name: &str| store.child(node, &key(name)).ok().flatten();
    let (Some(meta), Some(generated)) = (child("meta"), child(&reflector.generated_key)) else {
        return false;
    };
    let generated = store.snapshot(&generated);
    let generated = generated.as_dict();
    let plans = recorded_iterations(store, &meta);
    let last = plans.last().filter(|last| !plan_ended(last, generated));
    last.and_then(|last| can_go_on(last, generated))
        .is_some_and(|i| i < std::cmp::max(1, reflector.max_iterations))
}

/// Puts *rec* at its place in the reflector's `meta.iterations`.
fn put_iteration_record(store: &Store, meta_node: &NodeRef, at: usize, rec: &IterationRecord) {
    let mut iterations = recorded_iterations(store, meta_node);
    match iterations.get_mut(at) {
        Some(record) => *record = rec.to_value(),
        None => iterations.push(rec.to_value()),
    }
    store.set_leaf(meta_node, key("iterations"), Value::List(iterations));
}

/// `_render_reflector_prime`: the four fixed warning lines, plus
/// *template* rendered with Mustache against exactly `goal`, `context`
/// and `max_effects` (no HTML escaping, the same rule as any other
/// prompt template), stripped, plus `"\n\n"`. There is no fallback to
/// the raw template -- a malformed Mustache `prime_template` is a
/// document error at compile time
/// (`electricity-compiler::compile::leaves::compile_reflector`).
fn render_reflector_prime(template: &str, fields: &[(&str, Value)]) -> Result<String, String> {
    let mut root = Dict::new();
    for (name, value) in fields {
        root.insert(Value::Str((*name).to_string()), value.clone());
    }
    let rendered = electricity_template::render_template_with_escape(
        template,
        &Value::Dict(root),
        "reflector prime_template",
        false,
    )
    .map_err(|e| e.to_string())?;
    Ok(format!("{CRITICAL_WARNING}{}\n\n", py_strip(&rendered)))
}

/// `_best_effort_goal`: `root["prime"]["goal"]["value"]` at *store*'s
/// own root (`store.root` -- the run root, or a `use` child's own
/// store; both match Python's `true_root_state`, this module's own
/// doc comment), if it is a non-blank `str`; `""` otherwise.
fn best_effort_goal(store: &Store) -> String {
    let prime = match store.peek(&store.root, &key("prime")) {
        Some(Slot::Node(n)) => n,
        _ => return String::new(),
    };
    let goal = match store.peek(&prime, &key("goal")) {
        Some(Slot::Node(n)) => n,
        _ => return String::new(),
    };
    match store.peek(&goal, &key("value")) {
        Some(Slot::Value(v)) => match v.as_str() {
            Some(s) => {
                let stripped = py_strip(s);
                if stripped.is_empty() {
                    String::new()
                } else {
                    stripped.to_string()
                }
            }
            None => String::new(),
        },
        _ => String::new(),
    }
}

/// `_best_effort_context`: `{"model", "adapter", "plugins"}` off
/// *store*'s own root's `runtime.effective_settings` (already written
/// into state by the time any effect runs -- `electricity` (lib)'s own
/// run wiring, step 13, before step 14 compiles/dispatches anything),
/// redacted again, `json.dumps(..., indent=2, sort_keys=True)`, capped
/// at 2000 **code points**. `""` on any missing piece or write failure.
fn best_effort_context(store: &Store) -> String {
    let runtime = match store.peek(&store.root, &key("runtime")) {
        Some(Slot::Node(n)) => n,
        _ => return String::new(),
    };
    let effective = match store.peek(&runtime, &key("effective_settings")) {
        Some(Slot::Node(n)) => store.snapshot(&n),
        Some(Slot::Value(v @ Value::Dict(_))) => v,
        _ => return String::new(),
    };
    let Some(eff_dict) = effective.as_dict() else {
        return String::new();
    };
    let mut summary = Dict::new();
    for field in ["model", "adapter", "plugins"] {
        let value = eff_dict
            .get(&Value::Str(field.to_string()))
            .cloned()
            .unwrap_or(Value::None);
        summary.insert(Value::Str(field.to_string()), value);
    }
    let redacted = electricity_redaction::redact(Value::Dict(summary));
    let text = match electricity_json::dumps(&redacted, electricity_json::WriteMode::PRETTY) {
        Ok(t) => t,
        Err(_) => return String::new(),
    };
    if text.chars().count() > 2000 {
        let truncated: String = text.chars().take(2000).collect();
        format!(
            "{}\n... (truncated)",
            truncated.trim_end_matches(electricity_value::pycompat::is_py_whitespace)
        )
    } else {
        text
    }
}

/// `_prepend_prime_to_plan_prompt`: replaces only a **top-level**
/// `prompt` named *plan_from_step* inside *region*'s own ops, setting
/// its `content` to `template = prime_text + (old template source or
/// "")` -- dropping `messages:` entirely, the same as Python's own
/// `replace(s, template=...)` (a dataclass can't carry both). Every
/// other op (a different name, a different leaf kind, a nested
/// container) passes through unchanged.
///
/// *prime_text* is rendered already. The tags that are left in it are for the
/// planner to read, so they go through the prompt's own rendering as text.
fn prepend_prime_to_plan_prompt(region: &Region, plan_from_step: &str, prime_text: &str) -> Region {
    let prime = electricity_template::as_template(prime_text, false);
    let rewrite = |ops: &[Op]| -> Vec<Op> {
        ops.iter()
            .map(|op| {
                if op.name.as_deref() == Some(plan_from_step) {
                    if let NodeKind::Leaf(leaf) = &op.kind {
                        if let LeafKind::Prompt(prompt_op) = leaf.as_ref() {
                            let old_source = match &prompt_op.content {
                                PromptContent::Template(t) => t.source.clone(),
                                PromptContent::TemplateFile(_) | PromptContent::Messages(_) => {
                                    String::new()
                                }
                            };
                            return with_template(op, prompt_op, format!("{prime}{old_source}"));
                        }
                    }
                }
                op.clone()
            })
            .collect()
    };
    match region {
        Region::Block { ops, overlay } => Region::Block {
            ops: rewrite(ops),
            overlay: *overlay,
        },
        Region::Parallel {
            branches,
            max_concurrency,
            stop_on_error,
        } => Region::Parallel {
            branches: rewrite(branches),
            max_concurrency: *max_concurrency,
            stop_on_error: *stop_on_error,
        },
        // `compile_reflector` only ever builds a reflector's own
        // `inner` as `Block`/`Parallel` (one `flow:` choice) -- never
        // reached.
        other => other.clone(),
    }
}

/// *op*, the prompt *prompt_op*, with *template* for its text.
fn with_template(op: &Op, prompt_op: &PromptOp, template: String) -> Op {
    let mut prompt_op = prompt_op.clone();
    prompt_op.content = PromptContent::Template(TemplateText::new(template, true, Escape::None));
    Op {
        kind: NodeKind::Leaf(Box::new(LeafKind::Prompt(prompt_op))),
        ..op.clone()
    }
}

/// `_plan_prompt`: the prompt that writes the plan, among the planning's own steps.
fn plan_prompt<'a>(inner: &'a Op, plan_from_step: &str) -> Option<(&'a Op, &'a PromptOp)> {
    let NodeKind::Control(region) = &inner.kind else {
        unreachable!("a reflector's planning is a dynamic")
    };
    super::dynamic::region_ops(region)
        .iter()
        .find_map(|op| match &op.kind {
            NodeKind::Leaf(leaf) if op.name.as_deref() == Some(plan_from_step) => {
                match leaf.as_ref() {
                    LeafKind::Prompt(prompt_op) => Some((op, prompt_op)),
                    _ => None,
                }
            }
            _ => None,
        })
}

/// The planner, a prompt, which asks *question*.
fn plan_prompt_asking((op, prompt_op): (&Op, &PromptOp), question: &str) -> Op {
    with_template(
        op,
        prompt_op,
        electricity_template::as_template(question, false),
    )
}

/// `_in_one_line`: YAML's own errors point into a line of text with a "^", which
/// needs its lines.
fn in_one_line(reason: &str) -> String {
    reason
        .split(is_py_whitespace)
        .filter(|word| !word.is_empty() && *word != "^")
        .collect::<Vec<_>>()
        .join(" ")
}

/// `_repair_question`: *question* again, with the *plan* that was its answer and why
/// it was refused.
fn repair_question(question: &str, plan: &str, reasons: &[String]) -> Result<String, String> {
    let mut plan = plan.to_string();
    if let Some((end, _)) = plan.char_indices().nth(SHOWN_PLAN_MAX_CHARS) {
        plan.truncate(end);
        plan.push_str("\n... (the rest is not shown)");
    }
    // One that the plan doesn't have, or the plan could end itself.
    let mark = (1..)
        .map(|number: usize| format!("=== REFUSED PLAN {number} ==="))
        .find(|mark| !plan.contains(mark.as_str()))
        .expect("a text has only so many marks");
    let mut shown: Vec<String> = reasons
        .iter()
        .take(SHOWN_REASONS_MAX)
        .map(|reason| format!("- {}", in_one_line(reason)))
        .collect();
    if reasons.len() > shown.len() {
        shown.push(format!("- ... and {} more", reasons.len() - shown.len()));
    }
    let mut fields = Dict::new();
    fields.insert(key("mark"), Value::Str(mark));
    fields.insert(key("plan"), Value::Str(plan));
    fields.insert(key("reasons"), Value::Str(shown.join("\n")));
    let repair = electricity_template::render_template_with_escape(
        electricity_compiler::reflector_prime::REFLECTOR_REPAIR,
        &Value::Dict(fields),
        "reflector repair",
        false,
    )
    .map_err(|e| e.to_string())?;
    let question = question.trim_end_matches(is_py_whitespace);
    Ok(format!("{question}\n\n{repair}"))
}

/// `_get_plan_text`: `node["inner"][plan_from_step]["value"]` if it is
/// a `str`; `""` otherwise (including a `json`/`object` plan prompt, a
/// missing/non-prompt plan step).
fn get_plan_text(store: &Store, node: &NodeRef, plan_from_step: &str) -> String {
    let inner = match store.peek(node, &key("inner")) {
        Some(Slot::Node(n)) => n,
        _ => return String::new(),
    };
    let step = match store.peek(&inner, &Value::Str(plan_from_step.to_string())) {
        Some(Slot::Node(n)) => n,
        _ => return String::new(),
    };
    match store.peek(&step, &key("value")) {
        Some(Slot::Value(v)) => v.as_str().map(str::to_string).unwrap_or_default(),
        _ => String::new(),
    }
}

/// Python truthiness over a [`Value`] -- `_extract_done_flag`'s own
/// `bool(parsed.get("done", False))` and phase 4's own `if not
/// effects`. A private copy of `exec::use_`'s own `is_truthy` (that
/// one takes `Option<&Value>` for a different call shape; not worth
/// sharing a single-line body across modules for this).
fn py_truthy(value: &Value) -> bool {
    match value {
        Value::None => false,
        Value::Bool(b) => *b,
        Value::Int(i) => !i.is_zero(),
        Value::Float(f) => *f != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::Bytes(b) => !b.is_empty(),
        Value::List(items) => !items.is_empty(),
        Value::Dict(d) => !d.is_empty(),
        Value::Date(_) | Value::DateTime(..) => true,
    }
}

/// `_extract_done_flag`: [`clean_yaml_fences`] (now
/// fixed to Python `splitlines`/`strip` semantics), blank -> `(true,
/// None)`. Any YAML parse failure -- ordinary syntax or a calendar-
/// invalid timestamp's own semantic error (issue #528's own comment)
/// alike -- propagates to the caller as `parse_failed: {e}`: there is
/// no raw text left to hand `use(inline)` to diagnose instead, now that
/// this function hands over a parsed document rather than YAML text
/// (#778). A bare list becomes `Some({"effects": parsed})`; any other
/// non-dict is returned as-is, for `use(inline)`'s own validation to
/// reject. A dict gets `done` extracted (Python truthiness), `effects`
/// filled from `steps`/`plan.effects`/`plan` in that order, and `done`
/// popped -- never dumped back to YAML and reparsed, so the plan keeps
/// its keys in the order the model wrote them.
fn extract_done_flag(plan_text: &str) -> Result<(bool, Option<Value>), String> {
    let cleaned = clean_yaml_fences(plan_text);
    if py_strip(&cleaned).is_empty() {
        return Ok((true, None));
    }
    let parsed =
        electricity_yaml::load_yaml_last_key_wins(&cleaned).map_err(|e| e.cof_message())?;

    let mut dict: Dict = if let Some(d) = parsed.as_dict() {
        d.clone()
    } else if let Some(items) = parsed.as_list() {
        let mut wrapper = Dict::new();
        wrapper.insert(
            Value::Str("effects".to_string()),
            Value::List(items.to_vec()),
        );
        return Ok((false, Some(Value::Dict(wrapper))));
    } else {
        return Ok((false, Some(parsed)));
    };

    let done_key = Value::Str("done".to_string());
    let effects_key = Value::Str("effects".to_string());
    let done = py_truthy(&dict.get(&done_key).cloned().unwrap_or(Value::Bool(false)));

    if !dict.contains_key(&effects_key) {
        let steps_key = Value::Str("steps".to_string());
        let plan_key = Value::Str("plan".to_string());
        let steps_list = match dict.get(&steps_key) {
            Some(Value::List(items)) => Some(items.clone()),
            _ => None,
        };
        if let Some(steps) = steps_list {
            dict.shift_remove(&steps_key);
            dict.insert(effects_key.clone(), Value::List(steps));
        } else {
            let plan_dict_effects = match dict.get(&plan_key) {
                Some(Value::Dict(plan_dict)) => plan_dict.get(&effects_key).cloned(),
                _ => None,
            };
            if let Some(effects) = plan_dict_effects {
                dict.shift_remove(&plan_key);
                dict.insert(effects_key.clone(), effects);
            } else {
                let plan_list = match dict.get(&plan_key) {
                    Some(Value::List(items)) => Some(items.clone()),
                    _ => None,
                };
                if let Some(items) = plan_list {
                    dict.shift_remove(&plan_key);
                    dict.insert(effects_key.clone(), Value::List(items));
                } else {
                    return Ok((done, Some(Value::Dict(dict))));
                }
            }
        }
    }

    dict.shift_remove(&done_key);
    Ok((done, Some(Value::Dict(dict))))
}

/// Replays `tests/golden/reflector_corpus.json`
/// (`scripts/generate_reflector_corpus.py`) -- real Circuitry output
/// for `_clean_yaml_fences`/`_extract_done_flag`/`_render_reflector_prime`
/// and the redact/`json.dumps`/truncate transform `_best_effort_context`
/// wraps, compared against this module's own ports.
#[cfg(test)]
mod prime_tests {
    use super::*;

    /// `_render_reflector_prime`'s exact output for the default prime and
    /// the fields below, pinned once (#778) against what the old
    /// `str.format` rendering of the pre-#778 template produced for the
    /// same inputs -- confirmed byte for byte equal to that output, not
    /// just containing its substrings (`tests/core/test_reflector.py`'s
    /// own twin pins the same text).
    const EXPECTED_DEFAULT_PRIME: &str = r##"CRITICAL: The next system will parse your response as YAML. If you include ANY markdown (like **bold**, *italics*, backticks, or headings), parsing fails.
Do not output any '*' characters except as plain text INSIDE a YAML quoted string.
Never use *, **, backticks, headings, or bullet prose outside YAML.
Every line must be valid YAML.
CRITICAL: Your output will be parsed by a YAML parser and then validated as a Circuitry orchestration.

You MUST output ONE valid YAML document, and NOTHING ELSE.
Do NOT wrap in ``` fences.
Do NOT output '---' or multiple YAML documents.
Do NOT include any markdown formatting (no **, *, backticks, headings, bullet prose).

OUTPUT SHAPE (required):
done: <true|false>
effects:
  - type: prompt
    name: <snake_case>
    template: <string>
  - type: dynamic
    name: <snake_case>
    flow: chain
    effects: [ ... ]
  - type: use
    name: <snake_case>
    ref: <library_name>
    inputs: { ... }

HARD RULES:
- The top-level YAML MUST be a dict with these keys: done, effects.
- effects MUST be a YAML list.
- Each effect MUST be a YAML dict containing at minimum:
  - type (one of: prompt, dynamic, loop, if, use, tool)
  - name (snake_case, letters/numbers/underscore only)
  - AND the required fields for that type:
    - prompt: template (non-empty string)
    - dynamic: effects (a list), optional flow (chain|tree)
    - loop: body (a list of effects), plus each or while
    - if: if (condition), then (effects list)
    - use: ref (library name) or path (filesystem) or inline (YAML template)
    - tool: provider (plugin name)
- NEVER emit alternative schemas such as:
  - plan:
  - plan: { effects: ... }
  - step_1:
  - id/action/description-only effects
- NEVER include '*' characters outside of a YAML quoted string (single or double quotes).
- Keep descriptions inside YAML strings only.
- Use only plugin names that you know. One unknown plugin name stops the whole
  plan before its first step.

=== HOW A STEP READS AN EARLIER STEP ===
- Write the path of the step in the `template`: {{prime.<name>.value}}
- For a step in a dynamic, write both names: {{prime.<dynamic>.<name>.value}}
- A step can read only the steps of this plan. It cannot read the goal or the
  context. Write the necessary facts in the `template`.
- With `flow: tree`, the steps of a dynamic run at the same time. They cannot
  read each other.

=== LANGUAGE: SIMPLIFIED TECHNICAL ENGLISH ===
Write the plan's step descriptions and every effect's `template` in
Simplified Technical English (ASD-STE100 style). Small models and humans
read this text next — short, imperative, unambiguous sentences carry
further than free-register prose.
- One instruction per sentence. Do not join two instructions with "and" or
  "then" — write two sentences instead.
- Active voice. Imperative mood for instructions: "Write the summary.",
  not "The summary should be written."
- Procedural sentences (instructions, steps): 20 words or fewer.
- Descriptive sentences (facts, context): 25 words or fewer.
- One meaning per word. Use the same word for the same thing every time —
  never swap "step" for "phase" for "stage".
- No noun cluster longer than 3 words. Write "the user login form", not
  "the user account login authentication form".
- No vague verbs. "handle", "manage", "process", and "deal with" name
  nothing — name the actual action: "validate", "write", "delete", "send".
- Do not drop articles: write "the file", "a question" — never "file" or
  "question" alone as a noun phrase.
These rules govern every `template` you generate, not just this prompt's
own prose.

CONTEXT:
Goal:
Summarize the project.

Additional Context (may be empty):
{
  "adapter": "scripted",
  "model": "test",
  "plugins": []
}

TASK:
Generate Circuitry effects to advance the Goal.
- Keep the total number of top-level effects <= 8.
- Prefer a small number of high-leverage effects.
- Use prompts to ask for missing info or to produce artifacts.
- Use dynamics to group related prompts.
- Use `use` to invoke existing orchestrations by name.

EXAMPLE (this is the exact style you must follow, in Simplified Technical
English; do not copy the content literally):
done: false
effects:
  - type: prompt
    name: clarify_requirements
    template: "Ask 3 short questions about the goal. Ask about the missing constraints."

  - type: dynamic
    name: draft_plan
    flow: chain
    effects:
      - type: prompt
        name: propose_architecture
        template: "Propose a minimal architecture. List the key components."

      - type: prompt
        name: define_milestones
        template: "List 3 milestones. Give one acceptance criterion for each milestone."

  - type: prompt
    name: summarize_next_actions
    template: "Summarize the next actions for these milestones: {{prime.draft_plan.define_milestones.value}} Write 5 bullets in one YAML string."

END. Output YAML only.

"##;

    #[test]
    fn renders_the_default_prime_byte_for_byte() {
        let fields: [(&str, Value); 3] = [
            ("goal", Value::Str("Summarize the project.".to_string())),
            (
                "context",
                Value::Str(
                    "{\n  \"adapter\": \"scripted\",\n  \"model\": \"test\",\n  \"plugins\": []\n}"
                        .to_string(),
                ),
            ),
            ("max_effects", Value::from(8_i64)),
        ];
        let rendered = render_reflector_prime(
            electricity_compiler::reflector_prime::REFLECTOR_PRIME,
            &fields,
        )
        .unwrap();
        assert_eq!(rendered, EXPECTED_DEFAULT_PRIME);
    }

    #[test]
    fn renders_mustache_without_html_escaping() {
        let fields: [(&str, Value); 3] = [
            ("goal", Value::Str("a & b < c".to_string())),
            ("context", Value::Str(String::new())),
            ("max_effects", Value::from(1_i64)),
        ];
        let rendered = render_reflector_prime("Goal: {{goal}}", &fields).unwrap();
        assert!(rendered.contains("Goal: a & b < c"));
    }

    #[test]
    fn has_no_fallback_for_a_malformed_template() {
        let fields: [(&str, Value); 3] = [
            ("goal", Value::Str("g".to_string())),
            ("context", Value::Str("c".to_string())),
            ("max_effects", Value::from(1_i64)),
        ];
        assert!(render_reflector_prime("{{#unclosed", &fields).is_err());
    }
}

#[cfg(test)]
mod corpus_tests {
    use super::*;

    fn json_to_value(j: &serde_json::Value) -> Value {
        match j {
            serde_json::Value::Null => Value::None,
            serde_json::Value::Bool(b) => Value::Bool(*b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::from(i)
                } else {
                    Value::Float(n.as_f64().expect("json number is representable as f64"))
                }
            }
            serde_json::Value::String(s) => Value::Str(s.clone()),
            serde_json::Value::Array(items) => {
                Value::List(items.iter().map(json_to_value).collect())
            }
            serde_json::Value::Object(map) => {
                let mut d = Dict::new();
                for (k, v) in map {
                    d.insert(Value::Str(k.clone()), json_to_value(v));
                }
                Value::Dict(d)
            }
        }
    }

    /// Writes *obj* (a JSON object) into *node* as a real tracked
    /// `Store` tree -- every nested object becomes its own
    /// [`Store::ensure_dict`] node (so a later [`Store::peek`] sees
    /// `Slot::Node`, matching what [`best_effort_goal`]/
    /// [`best_effort_context`] expect for a container), every other
    /// value a plain leaf. A `set_leaf` of the whole object at once
    /// (`Value::Dict`) would instead read back as `Slot::Value`, which
    /// those two functions treat as absent.
    fn populate_tree(store: &Store, node: &NodeRef, obj: &serde_json::Value) {
        let serde_json::Value::Object(map) = obj else {
            return;
        };
        for (k, v) in map {
            if v.is_object() {
                let child = store.ensure_dict(node, Value::Str(k.clone())).unwrap();
                populate_tree(store, &child, v);
            } else {
                store.set_leaf(node, Value::Str(k.clone()), json_to_value(v));
            }
        }
    }

    /// *v* with every `Dict` turned into its own entries, in order, as a
    /// `Vec` -- so two trees that compare equal here compare equal under
    /// [`Value`]'s own `==` *and* agree on every dict's own key order,
    /// which `Value`'s `==` (`py_eq`, set equality) does not check on its
    /// own. Parsed once from the corpus file's own JSON text through
    /// [`electricity_json::load_json`] (whose `Dict` is an `IndexMap`,
    /// insertion-ordered) rather than `serde_json` (whose default `Map`
    /// sorts keys, discarding the file's own order before this test ever
    /// sees it -- never add `serde_json`'s `preserve_order` feature to
    /// recover it instead; see the crate-level docs on why).
    #[derive(Debug, PartialEq)]
    enum OrderedShape {
        Leaf(Value),
        List(Vec<OrderedShape>),
        Dict(Vec<(String, OrderedShape)>),
    }

    /// *key*'s own text for [`ordered_shape`]/[`canonicalize_dict_keys`] --
    /// the JSON text `json.dumps` would write for it (matching how the
    /// corpus file's own JSON necessarily already stringified a non-str
    /// key, e.g. the YAML int key `1`, by the time `serde_json`/
    /// `electricity_json` read it back), falling back to a debug format
    /// for the handful of types that aren't valid JSON keys at all
    /// (`Bytes`/`Date`/`DateTime`/`List`/`Dict`), which can't reach here
    /// from a real YAML-parsed plan's top-level mapping anyway.
    fn key_text(k: &Value) -> String {
        electricity_json::stringify_key(k).unwrap_or_else(|_| format!("{k:?}"))
    }

    fn ordered_shape(v: &Value) -> OrderedShape {
        match v {
            Value::List(items) => OrderedShape::List(items.iter().map(ordered_shape).collect()),
            Value::Dict(d) => OrderedShape::Dict(
                d.iter()
                    .map(|(k, v)| (key_text(k), ordered_shape(v)))
                    .collect(),
            ),
            other => OrderedShape::Leaf(other.clone()),
        }
    }

    /// *v* with every `Dict` key turned into the `Value::Str` holding its
    /// own [`key_text`] -- matching the string-keyed shape a corpus
    /// case's own `parsed` field necessarily has, once it has gone
    /// through the corpus file's JSON round trip (see [`key_text`]), so a
    /// `parsed` value straight from a real YAML parse (which keeps a
    /// non-string key's own type, e.g. `Value::Int`) compares equal to
    /// it when the only difference is that lossless-vs-lossy round trip.
    fn canonicalize_dict_keys(v: &Value) -> Value {
        match v {
            Value::List(items) => Value::List(items.iter().map(canonicalize_dict_keys).collect()),
            Value::Dict(d) => {
                let mut out = Dict::new();
                for (k, v) in d.iter() {
                    out.insert(Value::Str(key_text(k)), canonicalize_dict_keys(v));
                }
                Value::Dict(out)
            }
            other => other.clone(),
        }
    }

    #[test]
    fn matches_circuitrys_own_reflector_helpers() {
        let data = include_str!("../../tests/golden/reflector_corpus.json");
        let cases: Vec<serde_json::Value> = serde_json::from_str(data).unwrap();
        assert!(
            cases.len() > 20,
            "corpus should hold every documented category"
        );
        let ordered_cases = electricity_json::load_json(data).unwrap();
        let ordered_cases = ordered_cases.as_list().unwrap();

        let mut failures = Vec::new();
        for (i, case) in cases.iter().enumerate() {
            match case["kind"].as_str().unwrap() {
                "clean_fences" => {
                    let input = case["input"].as_str().unwrap();
                    let expected = case["cleaned"].as_str().unwrap();
                    let got = clean_yaml_fences(input);
                    if got != expected {
                        failures.push(format!(
                            "case {i} (clean_fences): expected {expected:?}, got {got:?}"
                        ));
                    }
                }
                "extract_done" => {
                    let input = case["input"].as_str().unwrap();
                    let ok = case["ok"].as_bool().unwrap();
                    match extract_done_flag(input) {
                        Ok((done, parsed)) if ok => {
                            let expected_done = case["done"].as_bool().unwrap();
                            let expected_parsed = match &case["parsed"] {
                                serde_json::Value::Null => None,
                                other => Some(json_to_value(other)),
                            };
                            // Canonicalized: the corpus file's own JSON
                            // round trip already stringified any
                            // non-string key the real parse keeps typed
                            // (`key_text`'s own doc comment).
                            let parsed_comparable = parsed.as_ref().map(canonicalize_dict_keys);
                            if done != expected_done || parsed_comparable != expected_parsed {
                                failures.push(format!(
                                    "case {i} (extract_done): expected ({expected_done}, {expected_parsed:?}), got ({done}, {parsed_comparable:?})"
                                ));
                            }
                            let expected_parsed_ordered = ordered_cases[i]
                                .as_dict()
                                .and_then(|d| d.get(&Value::Str("parsed".to_string())))
                                .filter(|v| !matches!(v, Value::None))
                                .map(ordered_shape);
                            let got_parsed_ordered = parsed.as_ref().map(ordered_shape);
                            if got_parsed_ordered != expected_parsed_ordered {
                                failures.push(format!(
                                    "case {i} (extract_done): key order differs: expected {expected_parsed_ordered:?}, got {got_parsed_ordered:?}"
                                ));
                            }
                        }
                        Ok((done, parsed)) => failures.push(format!(
                            "case {i} (extract_done): expected an error, got Ok(({done}, {parsed:?}))"
                        )),
                        Err(e) if ok => failures.push(format!(
                            "case {i} (extract_done): expected success, got Err({e})"
                        )),
                        Err(_) => {}
                    }
                }
                "prime" => {
                    let template = case["template"].as_str().unwrap();
                    let goal = case["goal"].as_str().unwrap().to_string();
                    let context = case["context"].as_str().unwrap().to_string();
                    let max_effects = case["max_effects"].as_i64().unwrap();
                    let fields: [(&str, Value); 3] = [
                        ("goal", Value::Str(goal)),
                        ("context", Value::Str(context)),
                        ("max_effects", Value::from(max_effects)),
                    ];
                    let ok = case["ok"].as_bool().unwrap();
                    match render_reflector_prime(template, &fields) {
                        Ok(got) if ok => {
                            let expected = case["rendered"].as_str().unwrap();
                            if got != expected {
                                failures.push(format!(
                                    "case {i} (prime): expected {expected:?}, got {got:?}"
                                ));
                            }
                        }
                        Ok(got) => failures.push(format!(
                            "case {i} (prime): expected an error, got Ok({got:?})"
                        )),
                        Err(_) if ok => failures
                            .push(format!("case {i} (prime): expected success, got an error")),
                        // Not compared text-for-text: a malformed-template
                        // error's own wording is this module's own
                        // (`core.templates.render_template`'s Python text,
                        // not reproduced verbatim), only that it refuses
                        // the same inputs Python does.
                        Err(_) => {}
                    }
                }
                "context" => {
                    let store = Store::new();
                    let runtime_node = store.ensure_dict(&store.root, key("runtime")).unwrap();
                    let effective = json_to_value(&case["effective_settings"]);
                    store.set_leaf(&runtime_node, key("effective_settings"), effective);
                    let expected = case["context"].as_str().unwrap();
                    let got = best_effort_context(&store);
                    if got != expected {
                        failures.push(format!(
                            "case {i} (context): expected {expected:?}, got {got:?}"
                        ));
                    }
                }
                "goal" => {
                    let store = Store::new();
                    let prime_node = store.ensure_dict(&store.root, key("prime")).unwrap();
                    populate_tree(&store, &prime_node, &case["prime"]);
                    let expected = case["goal"].as_str().unwrap();
                    let got = best_effort_goal(&store);
                    if got != expected {
                        failures.push(format!(
                            "case {i} (goal): expected {expected:?}, got {got:?}"
                        ));
                    }
                }
                "repair" => {
                    let times = case["times"].as_u64().unwrap() as usize;
                    let plan = case["plan"].as_str().unwrap().repeat(times);
                    let reasons: Vec<String> =
                        serde_json::from_value(case["reasons"].clone()).unwrap();
                    let question = case["question"].as_str().unwrap();
                    let got = repair_question(question, &plan, &reasons).unwrap();
                    let chars = got.chars().count();
                    let end: String = got.chars().skip(chars.saturating_sub(1500)).collect();
                    let expected = (case["chars"].as_u64().unwrap(), &case["end"]);
                    if (chars as u64, &serde_json::Value::from(end.as_str())) != expected {
                        failures.push(format!(
                            "case {i} (repair): expected {expected:?}, got {chars} {end:?}"
                        ));
                    }
                }
                other => panic!("unknown corpus case kind {other:?}"),
            }
        }
        assert!(
            failures.is_empty(),
            "{} of {} cases failed:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n")
        );
    }
}
