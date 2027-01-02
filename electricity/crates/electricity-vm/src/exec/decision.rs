//! `mode: decision` (issue #1000, `core/decision.py`): an `if` or `while`
//! put to a decision model.
//!
//! It is one `noul` question of the `systemone` tool, asked through the
//! same plugin: the same request, host settings, limits and checks on the
//! answer. So it counts as using that tool, and [`ask_decision`] checks,
//! right before it asks, that using it is allowed.

use super::condition_model::ConditionKind;
use crate::params::{ParamRender, ParamsCtx, RenderParamsError, render_param};
use crate::{CancellationToken, Frame, RunContext, VmError};
use electricity_bytecode::decision::{DECISION_PROVIDER, DecisionDef, QUESTION_ID};
use electricity_bytecode::{Escape, TemplateText};
use electricity_template::TemplateError;
use electricity_tools::{ErrorCause, PyExc, ToolError};
use electricity_value::{Dict, Value};

/// For the server's answer, a few numbers and no written reply, when the
/// run's adapter has no `timeout_seconds`.
const DECISION_TIMEOUT_SECONDS: u32 = 120;

/// A decision model's answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Decision {
    pub(crate) probability: f64,
    /// The model that answered: the name the server reports, or the one
    /// asked.
    pub(crate) model: String,
    pub(crate) tokens_sent: Option<i64>,
    pub(crate) tokens_received: Option<i64>,
}

fn failure(py_class: PyExc, message: impl Into<String>) -> ToolError {
    ToolError {
        py_class,
        message: message.into(),
        cause: ErrorCause::None,
    }
}

/// The three checks a use of the tool passes (`core/decision.py::
/// ask_decision`): the server's tool allowlist, the capabilities the
/// document was consented to, and what a generated document may use.
fn check_allowed(
    effect_label: &str,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
) -> Result<(), ToolError> {
    super::tool::require_tool(DECISION_PROVIDER, run_ctx.runtime_config)
        .map_err(|denial| failure(PyExc::AllowlistError, denial))?;
    electricity_config::require_within_ceiling(
        &format!("tool '{DECISION_PROVIDER}'"),
        &electricity_config::capabilities_of(DECISION_PROVIDER),
        run_ctx.runtime_config,
    )
    .map_err(|refused| failure(PyExc::CapabilityConsentError, refused.message))?;
    let refused = crate::generated_doc::dispatch_errors(
        DECISION_PROVIDER,
        None,
        frame,
        effect_label,
        run_ctx.registry.own_names(),
    );
    if refused.is_empty() {
        Ok(())
    } else {
        Err(failure(PyExc::ValueError, refused.join("; ")))
    }
}

/// The `systemone` params that ask *def*'s question, with everything in
/// them rendered against *ctx*. *field* is the condition's key, named in
/// an error about what the document wrote.
fn request_params<R: ParamsCtx>(
    def: &DecisionDef,
    field: &str,
    ctx: &R,
) -> Result<Value, ToolError> {
    let render = |template: &TemplateText, path: &str| -> Result<String, TemplateError> {
        electricity_template::render_template_with_root_and_escape(
            &template.source,
            ctx,
            path,
            matches!(template.escape, Escape::Html),
        )
    };
    let text = |template: &TemplateText, path: &str| {
        render(template, path)
            .map(Value::Str)
            .map_err(|err| failure(PyExc::TemplateError, err.to_string()))
    };

    let mut question = Dict::new();
    question.insert(Value::from("type"), Value::from("noul"));
    question.insert(
        Value::from("instructions"),
        text(&def.question, &format!("{field}.question"))?,
    );
    if let Some(criteria) = &def.criteria {
        let mut rendered = Dict::new();
        for (key, template) in criteria {
            let value = text(template, &format!("{field}.criteria.{key}"))?;
            rendered.insert(Value::from(key.as_str()), value);
        }
        question.insert(Value::from("criteria"), Value::Dict(rendered));
    }
    let state = render_param(
        &def.state,
        ctx,
        &format!("{field}.state"),
        &ParamRender {
            label: &str::to_string,
            text: &|template, path| render(template, path).map_err(|err| err.to_string()),
        },
    )
    .map_err(|err| {
        let py_class = match &err {
            RenderParamsError::Template(_) => PyExc::TemplateError,
            _ => PyExc::ValueError,
        };
        failure(py_class, err.to_string())
    })?;

    let mut params = Dict::new();
    params.insert(Value::from("model"), Value::from(def.model.as_str()));
    params.insert(Value::from("state"), state);
    params.insert(
        Value::from("questions"),
        Value::Dict(Dict::from([(
            Value::from(QUESTION_ID),
            Value::Dict(question),
        )])),
    );
    Ok(Value::Dict(params))
}

/// The answer in a plugin result that says it has one.
fn read_decision(def: &DecisionDef, result: &electricity_tools::ToolResult) -> Option<Decision> {
    fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
        value.as_dict()?.get(&Value::from(key))
    }
    let probability = match get(get(&result.value, QUESTION_ID)?, "noul")? {
        Value::Int(number) => number.to_f64(),
        Value::Float(number) => *number,
        _ => return None,
    };
    Some(Decision {
        probability,
        model: get(&result.raw, "model")
            .and_then(Value::as_str)
            .unwrap_or(&def.model)
            .to_string(),
        tokens_sent: result.tokens_sent,
        tokens_received: result.tokens_received,
    })
}

/// Asks *def*'s question (`core/decision.py::ask_decision`). The outer
/// `Err` is a cancellation. Anything else but a usable answer is the
/// inner one, and the condition's own `on_error` decides what that means.
pub(crate) async fn ask_decision<R: ParamsCtx>(
    kind: ConditionKind,
    def: &DecisionDef,
    effect_label: &str,
    ctx: &R,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    token: &CancellationToken,
) -> Result<Result<Decision, ToolError>, VmError> {
    if token.is_set() {
        return Err(VmError::Cancelled);
    }
    let asked = async {
        check_allowed(effect_label, frame, run_ctx)?;
        let params = request_params(def, kind.field(), ctx)?;
        let plugin = super::tool::resolve_plugin(
            run_ctx.registry,
            DECISION_PROVIDER,
            run_ctx.runtime_config,
        )?;
        let result = super::tool::run_tool(
            &plugin,
            DECISION_PROVIDER,
            params,
            run_ctx.runtime_config,
            run_ctx
                .adapter_timeout
                .as_ref()
                .map_or(DECISION_TIMEOUT_SECONDS, |timeout| timeout.seconds),
            token,
            run_ctx.armed,
            &[],
            None,
            None,
            None,
            1,
            None,
            false,
            None,
        )
        .await?;
        let no_answer = || format!("{DECISION_PROVIDER} gave no answer");
        if !result.ok {
            let message = result.stderr.filter(|text| !text.is_empty());
            return Err(ToolError::message(message.unwrap_or_else(no_answer)));
        }
        read_decision(def, &result).ok_or_else(|| ToolError::message(no_answer()))
    };
    tokio::select! {
        biased;
        () = token.cancelled() => Err(VmError::Cancelled),
        answer = asked => Ok(answer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limiter;
    use crate::adapter::{Adapter, AdapterRegistry};
    use async_trait::async_trait;
    use electricity_bytecode::ParamNode;
    use electricity_config::ComplexitySettings;
    use electricity_tools::{CheckResult, ToolCall, ToolPlugin, ToolRegistry, ToolResult};
    use indexmap::IndexMap;
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    type Calls = Rc<RefCell<Vec<(Value, u32)>>>;

    /// Stands in for the `systemone` tool and answers 0.7 to anything.
    struct FakeSystemOne {
        calls: Calls,
        ok: bool,
        /// Cancels the run once it is asked, and then never answers.
        cancels: Option<CancellationToken>,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Cancelled {
        Never,
        BeforeItAsks,
        WhileItAsks,
    }

    #[async_trait(?Send)]
    impl ToolPlugin for FakeSystemOne {
        fn name(&self) -> &str {
            "systemone"
        }

        async fn execute(
            &self,
            params: Value,
            call: &ToolCall<'_>,
        ) -> Result<ToolResult, ToolError> {
            self.calls.borrow_mut().push((params, call.timeout_seconds));
            if let Some(token) = &self.cancels {
                token.request(2);
                std::future::pending::<()>().await;
            }
            let mut result = ToolResult::new(
                json(r#"{"condition": {"type": "noul", "noul": 0.7}}"#),
                json(r#"{"model": "jev-1.14.0"}"#),
            );
            result.ok = self.ok;
            result.tokens_sent = Some(190);
            result.tokens_received = Some(10);
            Ok(result)
        }

        fn check(&self) -> CheckResult {
            CheckResult {
                ok: true,
                missing: Vec::new(),
                message: None,
            }
        }
    }

    fn json(text: &str) -> Value {
        electricity_json::loads(text).unwrap()
    }

    fn definition() -> DecisionDef {
        DecisionDef {
            model: "jev-latest".to_string(),
            question: TemplateText::new("Is {{input.a}} it?", false, Escape::None),
            state: ParamNode::Map(IndexMap::from([
                (
                    Value::from("typed"),
                    ParamNode::From {
                        path: "input.n".to_string(),
                        default: None,
                        as_json: false,
                    },
                ),
                (
                    Value::from("text"),
                    ParamNode::Template(TemplateText::new("{{input.a}}", false, Escape::None)),
                ),
            ])),
            criteria: Some(IndexMap::from([(
                "true".to_string(),
                TemplateText::new("It is {{input.a}}", false, Escape::None),
            )])),
            threshold: 0.7,
        }
    }

    struct Asked {
        answer: Result<Result<Decision, ToolError>, VmError>,
        calls: Vec<(Value, u32)>,
    }

    async fn ask(runtime_config: Value, frame: &Frame, ok: bool, cancelled: Cancelled) -> Asked {
        let calls = Calls::default();
        let token = CancellationToken::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(FakeSystemOne {
            calls: calls.clone(),
            ok,
            cancels: (cancelled == Cancelled::WhileItAsks).then(|| token.clone()),
        }));
        let limiter = Limiter::new();
        let complexity = ComplexitySettings::default();
        let declared_prompts = IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let default_adapter: Rc<dyn Adapter> = Rc::new(crate::adapter::NoopAdapter);
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "_noop",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter,
            model_locked: false,
            adapter_timeout: Some(42.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir: std::path::Path::new("."),
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        if cancelled == Cancelled::BeforeItAsks {
            token.request(2);
        }
        let answer = ask_decision(
            ConditionKind::If,
            &definition(),
            "gate",
            &json(r#"{"input": {"a": "a < b", "n": [1, 2.5]}}"#),
            frame,
            &run_ctx,
            &token,
        )
        .await;
        Asked {
            answer,
            calls: calls.take(),
        }
    }

    /// *asked* was refused before the tool was reached.
    fn refusal(asked: Asked) -> (PyExc, String) {
        assert!(asked.calls.is_empty(), "nothing may be asked");
        let err = asked.answer.unwrap().unwrap_err();
        (err.py_class, err.message)
    }

    fn generated_frame(providers: &[&str]) -> Frame {
        Frame::root().with_document_tool_providers(
            providers.iter().map(|name| (*name).to_string()).collect(),
            BTreeSet::new(),
            true,
            "prime.plan_it".to_string(),
            true,
        )
    }

    #[tokio::test]
    async fn it_asks_one_unescaped_noul_question_with_the_conditions_own_timeout() {
        let asked = ask(Value::None, &Frame::root(), true, Cancelled::Never).await;
        let expected = json(
            r#"{"model": "jev-latest", "state": {"typed": [1, 2.5], "text": "a < b"},
                "questions": {"condition": {"type": "noul", "instructions": "Is a < b it?",
                "criteria": {"true": "It is a < b"}}}}"#,
        );
        assert_eq!(asked.calls, vec![(expected, 42)]);
        assert_eq!(
            asked.answer.unwrap().unwrap(),
            Decision {
                probability: 0.7,
                model: "jev-1.14.0".to_string(),
                tokens_sent: Some(190),
                tokens_received: Some(10),
            }
        );
    }

    #[tokio::test]
    async fn a_tool_allowlist_without_systemone_refuses_the_question() {
        let config = json(r#"{"_allowlists": {"tools": ["json"]}}"#);
        assert_eq!(
            refusal(ask(config, &Frame::root(), true, Cancelled::Never).await),
            (
                PyExc::AllowlistError,
                "tool 'systemone' not in enabled_tools allowlist (enabled: ['json'])".to_string()
            )
        );
    }

    #[tokio::test]
    async fn a_capability_ceiling_without_network_refuses_the_question() {
        let config = json(r#"{"_capability_ceiling": ["shell"]}"#);
        assert_eq!(
            refusal(ask(config, &Frame::root(), true, Cancelled::Never).await),
            (
                PyExc::CapabilityConsentError,
                "tool 'systemone' needs network, beyond this document's consented \
                 capabilities (shell). To allow it for one run, pass \
                 `--allow-capabilities network`."
                    .to_string()
            )
        );
    }

    #[tokio::test]
    async fn a_generated_document_asks_only_when_it_may_use_systemone() {
        let (py_class, message) = refusal(
            ask(
                Value::None,
                &generated_frame(&["json"]),
                true,
                Cancelled::Never,
            )
            .await,
        );
        assert_eq!(py_class, PyExc::ValueError);
        assert!(
            message.contains("generated effect 'gate' uses tool provider 'systemone'"),
            "{message}"
        );
        let allowed = ask(
            Value::None,
            &generated_frame(&["systemone"]),
            true,
            Cancelled::Never,
        )
        .await;
        assert!(allowed.answer.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_failed_result_without_a_text_says_there_was_no_answer() {
        let err = ask(Value::None, &Frame::root(), false, Cancelled::Never)
            .await
            .answer
            .unwrap()
            .unwrap_err();
        assert_eq!(err.py_class, PyExc::RuntimeError);
        assert_eq!(err.message, "systemone gave no answer");
    }

    #[tokio::test]
    async fn a_cancelled_run_asks_nothing() {
        let asked = ask(Value::None, &Frame::root(), true, Cancelled::BeforeItAsks).await;
        assert!(asked.calls.is_empty());
        assert!(matches!(asked.answer, Err(VmError::Cancelled)));
    }

    #[tokio::test]
    async fn a_run_cancelled_while_it_asks_does_not_wait_for_the_answer() {
        let frame = Frame::root();
        let asking = ask(Value::None, &frame, true, Cancelled::WhileItAsks);
        let asked = tokio::time::timeout(std::time::Duration::from_secs(10), asking)
            .await
            .expect("it waited for the answer");
        assert_eq!(asked.calls.len(), 1);
        assert!(matches!(asked.answer, Err(VmError::Cancelled)));
    }
}
