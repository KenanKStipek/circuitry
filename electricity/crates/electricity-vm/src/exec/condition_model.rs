//! Model-mode `if`/`while` and model-mode `expect:` (`core/
//! conditional.py::_evaluate_model`, `core/loop.py::_evaluate_model`,
//! `core/expect.py::evaluate_expect` mode `model`), filled in by issue
//! #513.
//!
//! Routed from [`super::conditional`] (a named/unnamed `if`),
//! [`super::loop_`] (a named/unnamed `while`) and [`super::tool`]/
//! [`super::use_`] (`expect: {mode: model}`) once
//! [`electricity_bytecode::refusal::Supported::model_condition`]/
//! [`electricity_bytecode::refusal::Supported::model_expect`] are
//! `true`. Every caller passes its own already-[`crate::Frame::
//! effect_path`]-resolved [`EffectPath`] -- this module never resolves
//! one itself (issue #513's settled question 1: resolving twice would
//! double a `use` prefix).

use super::decision::Decision;
use crate::adapter::{CallContext, GenerateOptions, GenerateResult, SetTimeout};
use crate::{CancellationToken, NodeRef, RunContext, VmError};
use electricity_bytecode::{Condition, DecisionDef, EffectPath, Escape, TemplateText};
use electricity_template::ScopeRoot;
use electricity_tools::PyExc;
use electricity_value::Value;
use indexmap::IndexMap;

/// Which prompt suffix/render label/dry-run default a model condition
/// uses -- the one difference between an `if`'s and a `while`'s own
/// `_evaluate_model` (issue #513's own "`if` vs `while`" table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionKind {
    If,
    While,
}

impl ConditionKind {
    /// The condition's own key in the document.
    pub(crate) fn field(self) -> &'static str {
        match self {
            ConditionKind::If => "if",
            ConditionKind::While => "while",
        }
    }

    fn label(self) -> &'static str {
        match self {
            ConditionKind::If => "if.template",
            ConditionKind::While => "while.template",
        }
    }

    fn prompt_suffix(self) -> &'static str {
        match self {
            ConditionKind::If => "Answer (yes/no):",
            ConditionKind::While => {
                "If the condition is true, answer yes: the loop runs again. \
                 If it is not true, answer no: the loop ends.\n\
                 Answer (yes/no):"
            }
        }
    }

    /// `core/conditional.py`'s/`core/loop.py`'s own dry-run shortcut --
    /// `if` answers `True` without a call, `while` answers `False`.
    fn dry_run_default(self) -> bool {
        matches!(self, ConditionKind::If)
    }
}

/// A model-mode `if`'s/`while`'s own outcome -- *generated* is `None`
/// when the template render or the adapter dispatch raised, or in a
/// dry run (no call at all); *verdict* is `Err` for a render failure,
/// an adapter failure or an unparseable reply, carrying that failure's
/// own text and Python exception class -- never raised past this
/// function: the caller (`exec::conditional`/`exec::loop_`) is the one
/// that applies `on_error`, exactly like a CEL condition's own
/// evaluation error.
#[derive(Debug)]
pub struct ModelConditionOutcome {
    pub generated: Option<GenerateResult>,
    pub verdict: Result<bool, ModelConditionFailure>,
}

/// *py_class* is `core/templates.py::TemplateError` for a render
/// failure, the adapter's own class for a dispatch failure, or
/// `core/answers.py::AnswerParseError` for a reply that doesn't
/// unambiguously read as yes/no (`parse_boolean_answer`).
#[derive(Debug, PartialEq, Eq)]
pub struct ModelConditionFailure {
    pub py_class: PyExc,
    pub message: String,
}

/// What the model that judged a condition answered: the chat model of
/// `mode: model`, or the decision model of `mode: decision` (issue
/// #1000). The answer is `None` when there was no usable one, or in a dry
/// run.
pub(crate) enum Judgement<'a> {
    Model(Option<GenerateResult>),
    Decision(&'a DecisionDef, Option<Decision>),
}

/// `core/decision.py::forget_question`: an `if` or a loop begins with the *meta* of an
/// earlier run or pass. What that one was told isn't this one's, also when this one ends
/// before it is told anything, or doesn't ask any more. *keeps_answer*: it goes on after
/// the same question. The tokens aren't spent again either way.
pub(crate) fn forget_question(meta: &NodeRef, keeps_answer: bool) {
    for spent in [
        "tokens_sent",
        "tokens_received",
        "tokens_cached_in",
        "tokens_cache_write",
    ] {
        super::pop_leaf(meta, spent);
        super::pop_leaf(meta, &format!("{spent}_total"));
    }
    if !keeps_answer {
        for told in [
            "condition_result",
            "answer",
            "probability",
            "adapter",
            "model",
        ] {
            super::pop_leaf(meta, told);
        }
    }
}

/// The token counts of one [`Judgement`].
#[derive(Default)]
pub(crate) struct JudgementTokens {
    pub(crate) sent: Option<i64>,
    pub(crate) received: Option<i64>,
    pub(crate) cached_in: Option<i64>,
    pub(crate) cache_write: Option<i64>,
}

impl Judgement<'_> {
    pub(crate) fn tokens(&self) -> JudgementTokens {
        match self {
            Judgement::Model(Some(reply)) => JudgementTokens {
                sent: reply.tokens_sent,
                received: reply.tokens_received,
                cached_in: reply.tokens_cached_in,
                cache_write: reply.tokens_cache_write,
            },
            Judgement::Decision(_, Some(decision)) => JudgementTokens {
                sent: decision.tokens_sent,
                received: decision.tokens_received,
                ..JudgementTokens::default()
            },
            Judgement::Model(None) | Judgement::Decision(_, None) => JudgementTokens::default(),
        }
    }

    /// What the `decision` line of `--events` says decided it.
    pub(crate) fn inputs(&self) -> Vec<(&'static str, Value)> {
        match self {
            Judgement::Model(reply) => vec![(
                "answer",
                reply
                    .as_ref()
                    .map_or(Value::None, |reply| Value::Str(reply.text.clone())),
            )],
            Judgement::Decision(def, decision) => vec![
                (
                    "probability",
                    decision
                        .as_ref()
                        .map_or(Value::None, |decision| Value::Float(decision.probability)),
                ),
                ("threshold", Value::Float(def.threshold)),
            ],
        }
    }

    /// The keys a node's `meta` starts its record of this answer with; its
    /// tokens follow.
    pub(crate) fn meta(&self, run_ctx: &RunContext<'_>) -> Vec<(&'static str, Value)> {
        let mut fields = self.inputs();
        match self {
            Judgement::Model(_) => {
                fields.push(("adapter", Value::from(run_ctx.default_adapter.name())));
                fields.push(("model", Value::from(run_ctx.model)));
            }
            Judgement::Decision(def, decision) => {
                let model = decision.as_ref().map_or(&def.model, |answer| &answer.model);
                fields.push(("model", Value::from(model.as_str())));
            }
        }
        fields
    }
}

/// Puts *cond* to the model that judges it. The outer `Err` is a
/// cancellation; every other failure is the inner verdict's, for the
/// caller's own `on_error`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn judge_condition<'a, R: crate::params::ParamsCtx>(
    kind: ConditionKind,
    cond: &'a Condition,
    effect_name: Option<&str>,
    ctx: &R,
    path: &EffectPath,
    frame: &crate::Frame,
    run_ctx: &RunContext<'_>,
    token: &CancellationToken,
) -> Result<(Judgement<'a>, Result<bool, ModelConditionFailure>), VmError> {
    let judged = match cond {
        Condition::Cel { .. } => unreachable!("no model judges a CEL condition"),
        Condition::Model { template } => {
            let outcome =
                evaluate_model_condition(kind, template, ctx, path, run_ctx, token).await?;
            (Judgement::Model(outcome.generated), outcome.verdict)
        }
        Condition::Decision(def) if run_ctx.dry_run => {
            (Judgement::Decision(def, None), Ok(kind.dry_run_default()))
        }
        Condition::Decision(def) => {
            let label = effect_name.unwrap_or("<unnamed>");
            let asked =
                super::decision::ask_decision(kind, def, label, ctx, frame, run_ctx, token).await?;
            match asked {
                Ok(decision) => {
                    let verdict = decision.probability >= def.threshold;
                    (Judgement::Decision(def, Some(decision)), Ok(verdict))
                }
                Err(err) => (
                    Judgement::Decision(def, None),
                    Err(ModelConditionFailure {
                        py_class: err.py_class,
                        message: err.message,
                    }),
                ),
            }
        }
    };
    // As a tool's failure: once the signal is there, it is the interrupt's.
    match judged {
        (_, Err(_)) if token.is_set() => Err(VmError::Cancelled),
        judged => Ok(judged),
    }
}

/// Renders *template*, dispatches it through *run_ctx*'s own default
/// adapter, and parses the reply as a yes/no answer. `Err` is returned
/// only for a fatal [`VmError`] (a cancellation) -- every other failure
/// (render, dispatch, parse) comes back inside
/// [`ModelConditionOutcome::verdict`] instead, for the caller's own
/// `on_error` handling to decide what to do with.
pub async fn evaluate_model_condition<R: ScopeRoot>(
    kind: ConditionKind,
    template: &TemplateText,
    ctx: &R,
    path: &EffectPath,
    run_ctx: &RunContext<'_>,
    token: &CancellationToken,
) -> Result<ModelConditionOutcome, VmError> {
    if run_ctx.dry_run {
        return Ok(ModelConditionOutcome {
            generated: None,
            verdict: Ok(kind.dry_run_default()),
        });
    }

    let rendered = match electricity_template::render_template_with_root_and_escape(
        &template.source,
        ctx,
        kind.label(),
        matches!(template.escape, Escape::Html),
    ) {
        Ok(text) => text,
        Err(err) => {
            return Ok(ModelConditionOutcome {
                generated: None,
                verdict: Err(ModelConditionFailure {
                    py_class: PyExc::TemplateError,
                    message: err.to_string(),
                }),
            });
        }
    };

    let prompt = format!(
        "Evaluate the following condition and respond with ONLY 'yes' or 'no':\n\n{rendered}\n\n{}",
        kind.prompt_suffix(),
    );

    match dispatch(
        &prompt,
        path,
        run_ctx.adapter_timeout.clone(),
        run_ctx,
        token,
    )
    .await?
    {
        Ok(result) => {
            let verdict =
                super::prompt::answers::parse_boolean_answer(&result.text).map_err(|message| {
                    ModelConditionFailure {
                        py_class: PyExc::AnswerParseError,
                        message,
                    }
                });
            Ok(ModelConditionOutcome {
                generated: Some(result),
                verdict,
            })
        }
        Err(err) => Ok(ModelConditionOutcome {
            generated: None,
            verdict: Err(ModelConditionFailure {
                py_class: err.py_class,
                message: err.message,
            }),
        }),
    }
}

/// A model-mode `expect:`'s own outcome -- *meta* is the Python key
/// order [`evaluate_model_expect`]'s own doc comment pins (`mode,
/// template, answer, tokens_sent, tokens_received, [tokens_cached_in],
/// [tokens_cache_write], [error], result`), what the caller records
/// verbatim at `meta.expect`.
#[derive(Debug)]
pub struct ModelExpectOutcome {
    pub passed: bool,
    pub meta: Value,
}

/// Whether *meta* (an effect's own `meta.expect`, or one `meta.attempts`
/// entry's own) shows a model-mode `expect:` check ran -- #866. `mode:
/// model` always inserts `tokens_sent`/`tokens_received` into
/// [`ModelExpectOutcome::meta`] above, even as `Value::None` when the
/// adapter reported neither; `mode: cel` inserts neither, so checking
/// either key's mere presence (never its value) tells the two apart
/// without reading `mode` itself.
pub(crate) fn expect_meta_reports_tokens(meta: &Value) -> bool {
    let Some(dict) = meta.as_dict() else {
        return false;
    };
    dict.contains_key(&Value::Str("tokens_sent".to_string()))
        || dict.contains_key(&Value::Str("tokens_received".to_string()))
}

/// Whether any entry of *attempts* (a `tool`/`use` effect's own
/// `meta.attempts` list, retries included) shows a model-mode `expect:`
/// check that ran -- #866, [`expect_meta_reports_tokens`] applied to each
/// entry's own `expect` field.
pub(crate) fn attempts_report_expect_tokens(attempts: &[Value]) -> bool {
    attempts.iter().any(|a| {
        a.as_dict()
            .and_then(|d| d.get(&Value::Str("expect".to_string())))
            .is_some_and(expect_meta_reports_tokens)
    })
}

/// A raised failure out of [`evaluate_model_expect`] -- `core/
/// expect.py::evaluate_expect`'s own render/adapter call sites are
/// *not* wrapped in a `try`, unlike the answer-parse step (which comes
/// back as an ordinary [`ModelExpectOutcome`] instead, never raised):
/// a render or adapter failure propagates to the caller (`core/
/// tool.py`/`core/use.py`), which is what classifies it -- `tool.rs`
/// always retries ([`ExpectCallError::Raised`] turns into an ordinary
/// attempt failure there, `expect_failed: true`), `use_.rs` retries
/// unless *py_class* is a `ValueError`/`RecursionError` (a template
/// render failure's own [`PyExc::TemplateError`] is a `ValueError`
/// subclass, so it counts as one there too).
#[derive(Debug)]
pub enum ExpectCallError {
    Fatal(VmError),
    Raised { message: String, py_class: PyExc },
}

/// A private overlay root for a model-mode `expect:`'s own `value`/
/// `meta` (#778) -- `core/expect.py::evaluate_expect`'s own
/// `{**ctx, "value": value, "meta": meta}` shallow merge, ported the
/// same shape as [`crate::compose`]'s own `HiddenOverlay` and
/// [`crate::exec::yield_::InputsOverlay`]: a `value`/`meta` key shadows
/// a same-named top-level key in *inner*, and every other lookup
/// (bare-fallback chain included) delegates straight through. Replaces
/// the old `ctx.whole()`-then-merge-into-a-plain-`Value` approach, so
/// *inner* stays a frame-carrying [`ScopeRoot`] (a store-backed
/// `LiveRoot`, say) all the way down to the render -- a bare reference
/// inside the template still resolves through *inner*'s own enclosing-
/// container fallback chain, which a plain `Value` snapshot has no way
/// to carry.
struct ExpectOverlay<'a, R> {
    value: &'a Value,
    meta: &'a Value,
    inner: &'a R,
}

impl<R: ScopeRoot> ScopeRoot for ExpectOverlay<'_, R> {
    fn lookup(&self, key: &str) -> Result<Option<Value>, String> {
        let mut parts = key.split('.');
        let first = parts.next().expect("split yields at least one segment");
        let base = match first {
            "value" => Some(self.value.clone()),
            "meta" => Some(self.meta.clone()),
            _ => None,
        };
        if let Some(mut current) = base {
            for part in parts {
                match electricity_template::step(&current, part)? {
                    Some(next) => current = next,
                    None => return Ok(None),
                }
            }
            return Ok(Some(current));
        }
        self.inner.lookup(key)
    }

    fn whole(&self) -> Value {
        let mut base = self.inner.whole();
        if let Value::Dict(dict) = &mut base {
            dict.insert(Value::from("value"), self.value.clone());
            dict.insert(Value::from("meta"), self.meta.clone());
        }
        base
    }

    fn contains(&self, key: &str) -> bool {
        let first = key
            .split('.')
            .next()
            .expect("split yields at least one segment");
        if first == "value" || first == "meta" {
            return matches!(self.lookup(key), Ok(Some(_)));
        }
        self.inner.contains(key)
    }

    /// Forwards to *inner* unchanged -- neither `value` nor `meta` is
    /// ever itself a declared effect name an enclosing container's own
    /// fallback chain would list, so this overlay has no fallback of
    /// its own to add.
    fn bare_fallback(&self, head: &str) -> Option<String> {
        self.inner.bare_fallback(head)
    }
}

/// `core/expect.py::evaluate_expect`'s own `mode: model` half.
/// *timeout* is the caller's own choice (issue #513 Scope §7:
/// the tool's own resolved timeout for a `tool` expect, the run
/// adapter budget for a `use` expect) -- this function has no opinion
/// of its own about which. *ctx* is the effect's own live state
/// (`exec::tool`/`exec::use_`'s own `ctx.whole()`); *value*/*meta* are
/// merged into a shallow copy of it under their own keys before
/// rendering, `core/expect.py`'s own `{**ctx, "value": value, "meta":
/// meta}` -- *meta* is the effect's own live `meta` snapshot at this
/// call (`meta.expect` already popped by the caller before the
/// snapshot was taken).
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_model_expect<R: ScopeRoot>(
    template: &TemplateText,
    value: &Value,
    meta: &Value,
    ctx: &R,
    path: &EffectPath,
    timeout: Option<SetTimeout>,
    run_ctx: &RunContext<'_>,
    token: &CancellationToken,
) -> Result<ModelExpectOutcome, ExpectCallError> {
    let overlay = ExpectOverlay {
        value,
        meta,
        inner: ctx,
    };

    let rendered = electricity_template::render_template_with_root_and_escape(
        &template.source,
        &overlay,
        "expect.template",
        matches!(template.escape, Escape::Html),
    )
    .map_err(|err| ExpectCallError::Raised {
        message: err.to_string(),
        py_class: PyExc::TemplateError,
    })?;

    let prompt = format!(
        "Evaluate the following and respond with ONLY 'yes' or 'no':\n\n{rendered}\n\nAnswer (yes/no):"
    );

    let result = dispatch(&prompt, path, timeout, run_ctx, token)
        .await
        .map_err(ExpectCallError::Fatal)?
        .map_err(|err| ExpectCallError::Raised {
            message: err.message,
            py_class: err.py_class,
        })?;

    let summary = expect_model_summary(&template.source);
    let mut meta_map: IndexMap<Value, Value> = IndexMap::new();
    meta_map.insert(Value::from("mode"), Value::from("model"));
    meta_map.insert(Value::from("template"), Value::from(summary.as_str()));
    meta_map.insert(Value::from("answer"), Value::from(result.text.as_str()));
    meta_map.insert(
        Value::from("tokens_sent"),
        result.tokens_sent.map(Value::from).unwrap_or(Value::None),
    );
    meta_map.insert(
        Value::from("tokens_received"),
        result
            .tokens_received
            .map(Value::from)
            .unwrap_or(Value::None),
    );
    if let Some(cached_in) = result.tokens_cached_in {
        meta_map.insert(Value::from("tokens_cached_in"), Value::from(cached_in));
    }
    if let Some(cache_write) = result.tokens_cache_write {
        meta_map.insert(Value::from("tokens_cache_write"), Value::from(cache_write));
    }
    if let Some(cost_usd) = result.cost_usd {
        meta_map.insert(Value::from("cost_usd"), Value::from(cost_usd));
    }

    match super::prompt::answers::parse_boolean_answer(&result.text) {
        Ok(passed) => {
            meta_map.insert(Value::from("result"), Value::Bool(passed));
            Ok(ModelExpectOutcome {
                passed,
                meta: Value::Dict(meta_map),
            })
        }
        Err(err) => {
            meta_map.insert(Value::from("error"), Value::from(err.as_str()));
            meta_map.insert(Value::from("result"), Value::Bool(false));
            Ok(ModelExpectOutcome {
                passed: false,
                meta: Value::Dict(meta_map),
            })
        }
    }
}

/// `core/expect.py::expect_failure_summary`'s own model-mode half --
/// shared by `tool.rs`'s and `use_.rs`'s own `expect failed: ...`
/// message, and by [`evaluate_model_expect`]'s own `meta.expect.
/// template`. Whitespace-collapsed under Python's own `str.split()`
/// rule ([`electricity_value::pycompat::is_py_whitespace`], not
/// Rust's `split_whitespace` -- issue #513's settled question 12: the
/// gap is `\x1c`-`\x1f`, which Rust's own `char::is_whitespace` does
/// not count), then capped at 80 *code points* (`collapsed[:80]` is a
/// codepoint slice in Python, matched here with `chars()` rather than
/// a byte slice).
pub(crate) fn expect_model_summary(source: &str) -> String {
    let collapsed = source
        .split(electricity_value::pycompat::is_py_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= 80 {
        collapsed
    } else {
        let truncated: String = collapsed.chars().take(80).collect();
        format!("{truncated}...")
    }
}

/// Dispatches *prompt* through *run_ctx*'s own default adapter, with
/// no options and no retries -- `adapter.generate(model=..., prompt=...,
/// timeout_seconds=...)`, called directly, never through `execute_
/// prompt`/`generate_with_fallbacks`: those build attempt chains,
/// options, retries, `fallback_attempts` and limiter slots, none of
/// which exist for a condition or an `expect:` (issue #513's own
/// Interfaces §1). The outer `Err` is a fatal [`VmError`] (a
/// cancellation, checked both before dispatch and raced against it
/// with `biased;`, `exec/prompt.rs`'s own pattern) -- nothing is
/// written on that path. The inner `Result` is the adapter's own
/// [`crate::adapter::AdapterError`], for the caller to turn into
/// whatever its own failure shape is.
async fn dispatch(
    prompt: &str,
    path: &EffectPath,
    timeout: Option<SetTimeout>,
    run_ctx: &RunContext<'_>,
    token: &CancellationToken,
) -> Result<Result<GenerateResult, crate::adapter::AdapterError>, VmError> {
    if token.is_set() {
        return Err(VmError::Cancelled);
    }
    let call = CallContext {
        path,
        timeout,
        token,
        on_progress: None,
    };
    let options = GenerateOptions::default();
    tokio::select! {
        biased;
        () = token.cancelled() => Err(VmError::Cancelled),
        result = run_ctx.default_adapter.generate(
            electricity_config::default_models::model_argument(
                run_ctx.default_adapter.name(),
                run_ctx.model,
                run_ctx.runtime_config,
            ),
            prompt,
            &options,
            &call,
        ) => Ok(result.map_err(|mut err| {
            err.message = super::error_for_document(run_ctx.runtime_config, err.message);
            err
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limiter;
    use crate::adapter::{Adapter, AdapterError, AdapterRegistry, CheckResult};
    use crate::retry::RetryInfo;
    use async_trait::async_trait;
    use electricity_config::ComplexitySettings;
    use electricity_tools::ToolRegistry;
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::rc::Rc;
    use std::time::Duration;

    type Call = (String, String, GenerateOptions, Option<SetTimeout>);

    /// Records every call it was given and answers however the test
    /// configured it to -- a reply, an error, or (for the cancellation
    /// test) hangs until its caller is dropped.
    struct FakeAdapter {
        reply: RefCell<Option<Result<GenerateResult, AdapterError>>>,
        pending: bool,
        calls: RefCell<Vec<Call>>,
    }

    impl FakeAdapter {
        fn replying(result: Result<GenerateResult, AdapterError>) -> Self {
            FakeAdapter {
                reply: RefCell::new(Some(result)),
                pending: false,
                calls: RefCell::new(Vec::new()),
            }
        }

        fn pending() -> Self {
            FakeAdapter {
                reply: RefCell::new(None),
                pending: true,
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    #[async_trait(?Send)]
    impl Adapter for FakeAdapter {
        fn name(&self) -> &str {
            "fake"
        }

        async fn generate(
            &self,
            model: &str,
            prompt: &str,
            options: &GenerateOptions,
            call: &CallContext<'_>,
        ) -> Result<GenerateResult, AdapterError> {
            self.calls.borrow_mut().push((
                model.to_string(),
                prompt.to_string(),
                options.clone(),
                call.timeout.clone(),
            ));
            if self.pending {
                std::future::pending::<()>().await;
                unreachable!("a pending FakeAdapter never resolves its own generate() call");
            }
            self.reply
                .borrow_mut()
                .take()
                .expect("FakeAdapter::replying called more than once")
        }

        async fn check(&self) -> CheckResult {
            CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

    fn reply(text: &str, tokens_sent: i64, tokens_received: i64) -> GenerateResult {
        GenerateResult {
            text: text.to_string(),
            raw: Value::None,
            tokens_sent: Some(tokens_sent),
            tokens_received: Some(tokens_received),
            tokens_cached_in: None,
            tokens_cache_write: None,
            finish_reason: None,
            warnings: vec!["ignored".to_string()],
            cost_usd: Some(9.0),
            citations: None,
        }
    }

    fn reply_with_cache(
        text: &str,
        tokens_sent: i64,
        tokens_received: i64,
        tokens_cached_in: Option<i64>,
        tokens_cache_write: Option<i64>,
    ) -> GenerateResult {
        GenerateResult {
            tokens_cached_in,
            tokens_cache_write,
            ..reply(text, tokens_sent, tokens_received)
        }
    }

    /// The compiler's own shape for a model-mode `if`/`while`/`expect:`
    /// template: non-composable, unescaped prompt text (#925).
    fn plain_template(source: &str) -> TemplateText {
        TemplateText::new(source, false, Escape::None)
    }

    /// Mirrors `exec::prompt::tests::test_run_ctx` -- built fresh here
    /// since it is a module-private helper there, and this module
    /// needs its own *default_adapter*/*dry_run*/*adapter_timeout_
    /// seconds* control per test.
    #[allow(clippy::too_many_arguments)]
    fn test_run_ctx<'a>(
        registry: &'a ToolRegistry,
        limiter: &'a Limiter,
        runtime_config: &'a Value,
        complexity: &'a ComplexitySettings,
        declared_prompts: &'a IndexMap<String, String>,
        effect_names: &'a BTreeSet<String>,
        adapters: &'a AdapterRegistry,
        default_adapter: Rc<dyn Adapter>,
        dry_run: bool,
    ) -> RunContext<'a> {
        RunContext {
            registry,
            limiter,
            model: "m",
            adapter: "fake",
            runtime_config,
            dry_run,
            armed: false,
            adapters,
            default_adapter,
            model_locked: false,
            adapter_timeout: Some(42.into()),
            complexity,
            decomposition_depth: 0,
            orchestration_dir: Path::new("."),
            declared_prompts,
            effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        }
    }

    macro_rules! with_run_ctx {
        ($adapter:expr, $dry_run:expr, |$run_ctx:ident| $body:block) => {{
            let registry = ToolRegistry::new();
            let limiter = Limiter::new();
            let runtime_config = Value::None;
            let complexity = ComplexitySettings::default();
            let declared_prompts = IndexMap::new();
            let effect_names = BTreeSet::new();
            let adapters = AdapterRegistry::new();
            let $run_ctx = test_run_ctx(
                &registry,
                &limiter,
                &runtime_config,
                &complexity,
                &declared_prompts,
                &effect_names,
                &adapters,
                $adapter,
                $dry_run,
            );
            $body
        }};
    }

    #[tokio::test]
    async fn if_prompt_bytes_match_the_reference_exactly() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("yes", 1, 2))));
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("go {{x}}?");
            let ctx = Value::Dict(IndexMap::from([(Value::from("x"), Value::from("ahead"))]));
            let token = CancellationToken::new();
            let path = EffectPath::root();
            evaluate_model_condition(ConditionKind::If, &template, &ctx, &path, &run_ctx, &token)
                .await
                .expect("not cancelled");
            let calls = adapter.calls.borrow();
            assert_eq!(calls.len(), 1);
            assert_eq!(
                calls[0].1,
                "Evaluate the following condition and respond with ONLY 'yes' or 'no':\n\n\
                 go ahead?\n\nAnswer (yes/no):"
            );
            assert_eq!(calls[0].2, GenerateOptions::default());
        });
    }

    #[tokio::test]
    async fn a_model_if_resolves_a_bare_reference_through_the_frames_fallback_chain() {
        // #778: a model-mode `if` template renders against
        // a frame-carrying root now, not a plain `Value` snapshot --
        // `{{x.value}}` here misses the ctx's own normal top level
        // (its only child is "outer", not "x" directly), so it must
        // resolve through `Frame::bare_effect_chain`'s own fallback:
        // "outer" names an effect "x", so the retry looks up
        // "outer.x.value" against the same live chain instead.
        use crate::Frame;
        use crate::Store;
        use crate::exec::live_scope::LiveRoot;
        use crate::exec::{CtxChain, CtxSource};

        let store = Store::new();
        let outer = store
            .ensure_dict(&store.root, Value::from("outer"))
            .unwrap();
        let x = store.ensure_dict(&outer, Value::from("x")).unwrap();
        store.set_leaf(&x, Value::from("value"), Value::from("ahead"));
        let chain: CtxChain = vec![CtxSource::Live(std::rc::Rc::clone(&store.root))];
        let frame = Frame::root().with_bare_effect_scope(
            "outer",
            std::iter::once("x".to_string()).collect(),
            true,
        );
        let live_root = LiveRoot::new(&chain, &store, &frame);

        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("yes", 1, 2))));
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("go {{x.value}}?");
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_condition(
                ConditionKind::If,
                &template,
                &live_root,
                &path,
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            assert_eq!(outcome.verdict, Ok(true));
            let calls = adapter.calls.borrow();
            assert!(calls[0].1.contains("go ahead?"), "{}", calls[0].1);
        });
    }

    #[tokio::test]
    async fn while_prompt_bytes_match_the_reference_exactly() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("no", 1, 2))));
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("more?");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            evaluate_model_condition(
                ConditionKind::While,
                &template,
                &ctx,
                &path,
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            let calls = adapter.calls.borrow();
            assert_eq!(
                calls[0].1,
                "Evaluate the following condition and respond with ONLY 'yes' or 'no':\n\n\
                 more?\n\nIf the condition is true, answer yes: the loop runs again. \
                 If it is not true, answer no: the loop ends.\nAnswer (yes/no):"
            );
        });
    }

    /// #925: the question a model-mode `if`/`while` asks is prompt
    /// text -- `{{x}}` inserts `&`, `<` and `"` as written.
    #[tokio::test]
    async fn a_model_if_and_while_render_double_braces_unescaped() {
        for kind in [ConditionKind::If, ConditionKind::While] {
            let adapter = Rc::new(FakeAdapter::replying(Ok(reply("no", 1, 2))));
            with_run_ctx!(adapter.clone(), false, |run_ctx| {
                let template = plain_template("Is {{x}} a change?");
                let ctx = Value::Dict(IndexMap::from([(
                    Value::from("x"),
                    Value::from("\"drop <users> & logs\""),
                )]));
                let token = CancellationToken::new();
                let path = EffectPath::root();
                evaluate_model_condition(kind, &template, &ctx, &path, &run_ctx, &token)
                    .await
                    .expect("not cancelled");
                let calls = adapter.calls.borrow();
                assert!(
                    calls[0].1.contains("Is \"drop <users> & logs\" a change?"),
                    "{}",
                    calls[0].1
                );
            });
        }
    }

    #[tokio::test]
    async fn a_dry_run_if_answers_true_without_a_call() {
        let adapter = Rc::new(FakeAdapter::pending());
        with_run_ctx!(adapter.clone(), true, |run_ctx| {
            let template = plain_template("whatever");
            let ctx = Value::None;
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_condition(
                ConditionKind::If,
                &template,
                &ctx,
                &path,
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            assert_eq!(outcome.verdict, Ok(true));
            assert!(outcome.generated.is_none());
            assert!(adapter.calls.borrow().is_empty());
        });
    }

    /// With no `systemone` server configured, a question that was asked
    /// would fail.
    #[tokio::test]
    async fn a_dry_run_puts_no_question_to_a_decision_model() {
        for (kind, verdict) in [(ConditionKind::If, true), (ConditionKind::While, false)] {
            with_run_ctx!(Rc::new(FakeAdapter::pending()), true, |run_ctx| {
                let cond = Condition::Decision(Box::new(DecisionDef {
                    model: "jev-latest".to_string(),
                    question: plain_template("whatever"),
                    state: electricity_bytecode::ParamNode::Literal(Value::None),
                    criteria: None,
                    threshold: 0.7,
                }));
                let (judgement, judged) = judge_condition(
                    kind,
                    &cond,
                    None,
                    &Value::None,
                    &EffectPath::root(),
                    &crate::Frame::root(),
                    &run_ctx,
                    &CancellationToken::new(),
                )
                .await
                .expect("not cancelled");
                assert_eq!(judged, Ok(verdict));
                assert_eq!(
                    judgement.meta(&run_ctx),
                    vec![
                        ("probability", Value::None),
                        ("threshold", Value::Float(0.7)),
                        ("model", Value::from("jev-latest")),
                    ]
                );
            });
        }
    }

    #[tokio::test]
    async fn a_dry_run_while_answers_false_without_a_call() {
        let adapter = Rc::new(FakeAdapter::pending());
        with_run_ctx!(adapter.clone(), true, |run_ctx| {
            let template = plain_template("whatever");
            let ctx = Value::None;
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_condition(
                ConditionKind::While,
                &template,
                &ctx,
                &path,
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            assert_eq!(outcome.verdict, Ok(false));
            assert!(adapter.calls.borrow().is_empty());
        });
    }

    #[tokio::test]
    async fn a_parse_failure_keeps_the_answer_and_tokens() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("maybe", 3, 4))));
        with_run_ctx!(adapter, false, |run_ctx| {
            let template = plain_template("go?");
            let ctx = Value::None;
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_condition(
                ConditionKind::If,
                &template,
                &ctx,
                &path,
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            assert_eq!(
                outcome.verdict,
                Err(ModelConditionFailure {
                    py_class: PyExc::AnswerParseError,
                    message: "could not parse a yes/no answer from 'maybe'".to_string(),
                })
            );
            let generated = outcome.generated.expect("reply kept on a parse failure");
            assert_eq!(generated.text, "maybe");
            assert_eq!(generated.tokens_sent, Some(3));
            assert_eq!(generated.tokens_received, Some(4));
        });
    }

    #[tokio::test]
    async fn a_render_failure_has_no_answer() {
        let adapter = Rc::new(FakeAdapter::pending());
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("{{#bad");
            let ctx = Value::None;
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_condition(
                ConditionKind::If,
                &template,
                &ctx,
                &path,
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            assert!(outcome.verdict.is_err());
            assert!(outcome.generated.is_none());
            assert!(adapter.calls.borrow().is_empty());
        });
    }

    #[tokio::test]
    async fn an_adapter_failure_has_no_answer() {
        let adapter = Rc::new(FakeAdapter::replying(Err(AdapterError {
            message: "scripted adapter: server_error".to_string(),
            retry: RetryInfo::retryable(),
            py_class: PyExc::AdapterCallError,
        })));
        with_run_ctx!(adapter, false, |run_ctx| {
            let template = plain_template("go?");
            let ctx = Value::None;
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_condition(
                ConditionKind::If,
                &template,
                &ctx,
                &path,
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            assert_eq!(
                outcome.verdict,
                Err(ModelConditionFailure {
                    py_class: PyExc::AdapterCallError,
                    message: "scripted adapter: server_error".to_string(),
                })
            );
            assert!(outcome.generated.is_none());
        });
    }

    #[tokio::test]
    async fn cancellation_mid_call_returns_cancelled_and_writes_nothing() {
        let adapter = Rc::new(FakeAdapter::pending());
        with_run_ctx!(adapter, false, |run_ctx| {
            let template = plain_template("go?");
            let ctx = Value::None;
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let eval = evaluate_model_condition(
                ConditionKind::If,
                &template,
                &ctx,
                &path,
                &run_ctx,
                &token,
            );
            let cancel = async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                token.request(2);
            };
            let (result, ()) = tokio::join!(eval, cancel);
            assert!(matches!(result, Err(VmError::Cancelled)));
        });
    }

    #[tokio::test]
    async fn a_model_expect_resolves_a_bare_reference_through_the_frames_fallback_chain() {
        // #778: a model-mode `expect:` template renders
        // against `ExpectOverlay` wrapping a frame-carrying root now,
        // not a plain `Value` snapshot -- same shape as the `if` test
        // above, plus `value`/`meta` still shadow a same-named bare
        // top-level key exactly as before this issue.
        use crate::Frame;
        use crate::Store;
        use crate::exec::live_scope::LiveRoot;
        use crate::exec::{CtxChain, CtxSource};

        let store = Store::new();
        let outer = store
            .ensure_dict(&store.root, Value::from("outer"))
            .unwrap();
        let x = store.ensure_dict(&outer, Value::from("x")).unwrap();
        store.set_leaf(&x, Value::from("value"), Value::from("ahead"));
        let chain: CtxChain = vec![CtxSource::Live(std::rc::Rc::clone(&store.root))];
        let frame = Frame::root().with_bare_effect_scope(
            "outer",
            std::iter::once("x".to_string()).collect(),
            true,
        );
        let live_root = LiveRoot::new(&chain, &store, &frame);

        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("yes", 1, 1))));
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("go {{x.value}}?");
            let token = CancellationToken::new();
            let path = EffectPath::root();
            evaluate_model_expect(
                &template,
                &Value::None,
                &Value::None,
                &live_root,
                &path,
                Some(7.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect("not raised");
            let calls = adapter.calls.borrow();
            assert!(calls[0].1.contains("go ahead?"), "{}", calls[0].1);
        });
    }

    /// #925: the question a model-mode `expect:` asks is prompt text --
    /// `{{value}}` inserts `&`, `<` and `"` as written.
    #[tokio::test]
    async fn a_model_expect_renders_double_braces_unescaped() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("yes", 1, 1))));
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("Is {{value}} a change?");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            evaluate_model_expect(
                &template,
                &Value::from("\"drop <users> & logs\""),
                &Value::None,
                &ctx,
                &path,
                Some(7.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect("not raised");
            let calls = adapter.calls.borrow();
            assert!(
                calls[0].1.contains("Is \"drop <users> & logs\" a change?"),
                "{}",
                calls[0].1
            );
        });
    }

    #[tokio::test]
    async fn an_expect_raised_adapter_failure_carries_its_py_class() {
        let adapter = Rc::new(FakeAdapter::replying(Err(AdapterError {
            message: "unauthorized".to_string(),
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::AdapterCallError,
        })));
        with_run_ctx!(adapter, false, |run_ctx| {
            let template = plain_template("ok?");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let err = evaluate_model_expect(
                &template,
                &Value::None,
                &Value::None,
                &ctx,
                &path,
                Some(7.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect_err("expected the adapter failure to be raised");
            match err {
                ExpectCallError::Raised { message, py_class } => {
                    assert_eq!(message, "unauthorized");
                    assert_eq!(py_class, PyExc::AdapterCallError);
                }
                ExpectCallError::Fatal(e) => panic!("expected Raised, got Fatal({e})"),
            }
        });
    }

    #[tokio::test]
    async fn an_expect_render_failure_is_raised_as_a_template_error() {
        let adapter = Rc::new(FakeAdapter::pending());
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("{{#bad");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let err = evaluate_model_expect(
                &template,
                &Value::None,
                &Value::None,
                &ctx,
                &path,
                Some(7.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect_err("expected the render failure to be raised");
            match err {
                ExpectCallError::Raised { py_class, .. } => {
                    assert_eq!(py_class, PyExc::TemplateError);
                }
                ExpectCallError::Fatal(e) => panic!("expected Raised, got Fatal({e})"),
            }
            assert!(adapter.calls.borrow().is_empty());
        });
    }

    #[tokio::test]
    async fn an_expect_parse_failure_is_not_raised() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("maybe", 1, 1))));
        with_run_ctx!(adapter, false, |run_ctx| {
            let template = plain_template("ok?");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_expect(
                &template,
                &Value::None,
                &Value::None,
                &ctx,
                &path,
                Some(7.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect("a parse failure is not raised");
            assert!(!outcome.passed);
            let meta = outcome.meta.as_dict().expect("a dict");
            assert_eq!(
                meta.keys().cloned().collect::<Vec<_>>(),
                vec![
                    Value::from("mode"),
                    Value::from("template"),
                    Value::from("answer"),
                    Value::from("tokens_sent"),
                    Value::from("tokens_received"),
                    Value::from("cost_usd"),
                    Value::from("error"),
                    Value::from("result"),
                ]
            );
        });
    }

    #[tokio::test]
    async fn an_expect_reply_with_cache_fields_carries_them_right_after_tokens_received() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply_with_cache(
            "yes",
            103,
            4,
            Some(100),
            Some(20),
        ))));
        with_run_ctx!(adapter, false, |run_ctx| {
            let template = plain_template("ok?");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_expect(
                &template,
                &Value::None,
                &Value::None,
                &ctx,
                &path,
                Some(7.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect("a passing answer is not raised");
            assert!(outcome.passed);
            let meta = outcome.meta.as_dict().expect("a dict");
            assert_eq!(
                meta.keys().cloned().collect::<Vec<_>>(),
                vec![
                    Value::from("mode"),
                    Value::from("template"),
                    Value::from("answer"),
                    Value::from("tokens_sent"),
                    Value::from("tokens_received"),
                    Value::from("tokens_cached_in"),
                    Value::from("tokens_cache_write"),
                    Value::from("cost_usd"),
                    Value::from("result"),
                ]
            );
            assert_eq!(
                meta.get(&Value::from("tokens_cached_in")),
                Some(&Value::from(100))
            );
            assert_eq!(
                meta.get(&Value::from("tokens_cache_write")),
                Some(&Value::from(20))
            );
        });
    }

    #[tokio::test]
    async fn an_expect_reply_with_no_cache_fields_omits_them() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("yes", 1, 1))));
        with_run_ctx!(adapter, false, |run_ctx| {
            let template = plain_template("ok?");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            let outcome = evaluate_model_expect(
                &template,
                &Value::None,
                &Value::None,
                &ctx,
                &path,
                Some(7.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect("a passing answer is not raised");
            let meta = outcome.meta.as_dict().expect("a dict");
            assert!(!meta.contains_key(&Value::from("tokens_cached_in")));
            assert!(!meta.contains_key(&Value::from("tokens_cache_write")));
        });
    }

    #[tokio::test]
    async fn the_tools_own_timeout_is_passed_through_unchanged() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("yes", 1, 1))));
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("ok?");
            let ctx = Value::Dict(IndexMap::new());
            let token = CancellationToken::new();
            let path = EffectPath::root();
            evaluate_model_expect(
                &template,
                &Value::None,
                &Value::None,
                &ctx,
                &path,
                Some(99.into()),
                &run_ctx,
                &token,
            )
            .await
            .expect("not cancelled");
            // 99, the tool's own resolved timeout -- not `run_ctx.
            // adapter_timeout` (42), which a model `if`/`while`
            // uses instead (issue #513 Scope §7).
            assert_eq!(adapter.calls.borrow()[0].3, Some(99.into()));
        });
    }

    #[tokio::test]
    async fn a_condition_uses_the_run_adapter_budget_not_a_fixed_number() {
        let adapter = Rc::new(FakeAdapter::replying(Ok(reply("yes", 1, 1))));
        with_run_ctx!(adapter.clone(), false, |run_ctx| {
            let template = plain_template("ok?");
            let ctx = Value::None;
            let token = CancellationToken::new();
            let path = EffectPath::root();
            evaluate_model_condition(ConditionKind::If, &template, &ctx, &path, &run_ctx, &token)
                .await
                .expect("not cancelled");
            assert_eq!(adapter.calls.borrow()[0].3, run_ctx.adapter_timeout);
        });
    }

    #[test]
    fn expect_model_summary_collapses_python_whitespace_and_caps_at_80() {
        assert_eq!(expect_model_summary("a   b\tc"), "a b c");
        assert_eq!(expect_model_summary("a\u{1c}b"), "a b");
        let long = "x".repeat(81);
        assert_eq!(
            expect_model_summary(&long),
            format!("{}...", "x".repeat(80))
        );
        let exactly_80 = "x".repeat(80);
        assert_eq!(expect_model_summary(&exactly_80), exactly_80);
    }

    #[test]
    fn expect_meta_reports_tokens_is_true_for_model_mode_even_with_no_tokens_reported() {
        let mut model_meta: IndexMap<Value, Value> = IndexMap::new();
        model_meta.insert(Value::from("mode"), Value::from("model"));
        model_meta.insert(Value::from("tokens_sent"), Value::None);
        model_meta.insert(Value::from("tokens_received"), Value::None);
        assert!(expect_meta_reports_tokens(&Value::Dict(model_meta)));
    }

    #[test]
    fn expect_meta_reports_tokens_is_false_for_cel_mode_and_absent_expect() {
        let mut cel_meta: IndexMap<Value, Value> = IndexMap::new();
        cel_meta.insert(Value::from("mode"), Value::from("cel"));
        cel_meta.insert(Value::from("expr"), Value::from("true"));
        cel_meta.insert(Value::from("result"), Value::Bool(true));
        assert!(!expect_meta_reports_tokens(&Value::Dict(cel_meta)));
        assert!(!expect_meta_reports_tokens(&Value::None));
    }

    #[test]
    fn attempts_report_expect_tokens_finds_an_earlier_retried_attempts_own_check() {
        let mut failed_expect: IndexMap<Value, Value> = IndexMap::new();
        failed_expect.insert(Value::from("mode"), Value::from("model"));
        failed_expect.insert(Value::from("tokens_sent"), Value::from(5_i64));
        let mut failed_attempt: IndexMap<Value, Value> = IndexMap::new();
        failed_attempt.insert(Value::from("expect"), Value::Dict(failed_expect));
        let mut passing_attempt: IndexMap<Value, Value> = IndexMap::new();
        passing_attempt.insert(Value::from("expect"), Value::None);
        let attempts = vec![Value::Dict(failed_attempt), Value::Dict(passing_attempt)];
        assert!(attempts_report_expect_tokens(&attempts));
        assert!(!attempts_report_expect_tokens(&[]));
    }
}
