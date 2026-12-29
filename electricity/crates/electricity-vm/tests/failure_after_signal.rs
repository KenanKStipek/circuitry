//! A step that fails once a signal is there was interrupted, whatever it says
//! itself: the run ends as `cof`'s does, whose main thread the signal reaches in
//! the middle of anything. A tool's own case is in `exec/tool.rs`.

mod support;

use async_trait::async_trait;
use electricity_bytecode::EffectPath;
use electricity_config::ComplexitySettings;
use electricity_tools::PyExc;
use electricity_value::Value;
use electricity_vm::adapter::{
    Adapter, AdapterError, AdapterRegistry, CallContext, CheckResult, GenerateOptions,
    GenerateResult,
};
use electricity_vm::observer::InstanceId;
use electricity_vm::retry::RetryInfo;
use electricity_vm::{CancellationToken, Limiter, RunObserver, Store, VmError};
use std::rc::Rc;

/// When the signal comes.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Never,
    Start(&'static str),
    End(&'static str),
    /// While a model is asked.
    Question,
}

struct Signalling<'a>(At, &'a CancellationToken);

impl RunObserver for Signalling<'_> {
    fn effect_start(&self, path: &EffectPath, _label: Option<&str>) -> InstanceId {
        if matches!(self.0, At::Start(at) if at == path.to_string()) {
            self.1.mark(2);
        }
        InstanceId::default()
    }

    fn effect_complete(&self, path: &EffectPath, _: InstanceId, _: Option<&str>, _: bool) {
        if matches!(self.0, At::End(at) if at == path.to_string()) {
            self.1.mark(2);
        }
    }
}

/// Answers every question with *reply*, or fails.
struct Model {
    reply: Option<&'static str>,
    signal: Option<CancellationToken>,
}

#[async_trait(?Send)]
impl Adapter for Model {
    fn name(&self) -> &str {
        "scripted"
    }

    async fn generate(
        &self,
        _model: &str,
        _prompt: &str,
        _options: &GenerateOptions,
        _call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        if let Some(token) = &self.signal {
            token.mark(2);
        }
        let text = self.reply.ok_or_else(|| AdapterError {
            message: "it failed".to_string(),
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::AdapterCallError,
        })?;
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

    async fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            ..Default::default()
        }
    }
}

async fn run(document: &str, reply: Option<&'static str>, at: At) -> Result<(), VmError> {
    run_with(&ComplexitySettings::default(), document, reply, at).await
}

async fn run_with(
    complexity: &ComplexitySettings,
    document: &str,
    reply: Option<&'static str>,
    at: At,
) -> Result<(), VmError> {
    let document = electricity_yaml::load_yaml(document).unwrap();
    let origin = electricity_compiler::DocumentOrigin::Generated;
    let program = electricity_compiler::compile_document(&document, &origin).unwrap();
    let token = CancellationToken::new();
    let registry = support::json_registry();
    let limiter = Limiter::new();
    let mut adapters = AdapterRegistry::new();
    let unused = |_: &str, _: &Value| unreachable!("it is the default one");
    adapters.register("scripted", Box::new(unused));
    let mut ctx = support::run_ctx(&registry, &limiter);
    ctx.supported = electricity_bytecode::Supported::current(&[]);
    ctx.default_adapter = Rc::new(Model {
        reply,
        signal: (at == At::Question).then(|| token.clone()),
    });
    ctx.adapters = &adapters;
    ctx.model = "m";
    ctx.complexity = complexity;
    let store = Store::new();
    electricity_vm::execute_root(
        &program,
        &store,
        &Value::None,
        &ctx,
        &Signalling(at, &token),
        &token,
        electricity_vm::Resume::No,
    )
    .await
}

#[tokio::test]
async fn a_failure_once_the_signal_is_there_is_an_interrupt() {
    let question = "{mode: model, template: go}";
    let cel = "{mode: cel, expr: \"1 / 0 == 1\"}";
    let condition = |kind: &str, body: &str, condition: &str| {
        let more = if kind == "loop" {
            "max_iterations: 2, "
        } else {
            ""
        };
        format!(
            "{{name: a, type: {kind}, {more}{}: {condition}, {body}: \
             [{{name: b, type: yield, template: x}}]}}",
            if kind == "loop" { "while" } else { "if" }
        )
    };
    let start = At::Start("prime.a");
    let cases = [
        (
            "{name: a, type: yield, template: \"{{> later}}\"}".into(),
            None,
            start,
        ),
        (
            "{name: a, type: use, inline: \"effects: [\"}".into(),
            None,
            start,
        ),
        // Its list is longer than `max_iterations`.
        (
            "{name: a, type: loop, each: {in: prime.list.value, as: item}, max_iterations: 1, \
             body: [{name: b, type: yield, template: x}]}"
                .into(),
            None,
            start,
        ),
        (condition("if", "then", cel), None, start),
        (condition("loop", "body", cel), None, start),
        (condition("if", "then", question), None, At::Question),
        (
            condition("if", "then", question),
            Some("perhaps"),
            At::Question,
        ),
        (condition("loop", "body", question), None, At::Question),
        (
            "{name: a, type: prompt, template: hi}".into(),
            None,
            At::Question,
        ),
        (
            "{name: a, type: prompt, template: hi, prompt_type: json, schema: {type: object}}"
                .into(),
            Some("no"),
            At::Question,
        ),
        (
            "{name: a, type: reflector, max_iterations: 1, plan_from_step: plan, \
             effects: [{name: plan, type: prompt, template: hi}]}"
                .into(),
            Some("effects: ["),
            At::End("prime.a.inner"),
        ),
    ];
    for (step, reply, at) in cases {
        let step: String = step;
        let document = format!(
            "effects:\n  - {{name: list, type: tool, provider: json, \
             params: {{mode: parse, input: \"[1, 2]\"}}}}\n  - {step}\n  \
             - {{name: later, type: yield, template: x}}\n"
        );
        let failed = run(&document, reply, At::Never).await;
        assert!(
            matches!(&failed, Err(err) if !err.is_fatal()),
            "{step}: {failed:?}"
        );
        let interrupted = run(&document, reply, at).await;
        assert_eq!(interrupted, Err(VmError::Cancelled), "{step}");
    }
}

/// A step of the plan that a prompt was split into failed, and the signal came in
/// the plan's `finally:`. The failure stays the prompt's own (#799).
#[tokio::test]
async fn a_failure_in_a_prompts_plan_before_the_signal_stays_its_own() {
    let plan = r#"{"say": "", "chunks": [{"name": "a", "job": "x"}, {"name": "b", "job": "x"}],
        "yaml": "effects:\n  - {name: a, type: yield, template: x}\n  - {name: b, type: tool, provider: json, params: {mode: parse, input: no}}\n  - {name: merge, type: yield, template: x}\nfinally:\n  - {name: last, type: yield, template: x}\n"}"#;
    let document = "effects:\n  - {name: a, type: prompt, template: hi}\n";
    let mut complexity = ComplexitySettings::default();
    complexity.scoring.enabled = true;
    complexity.decomposition.enabled = true;
    complexity.decomposition.threshold = -1.0;
    complexity.decomposition.max_chunks = 5;
    let in_finally = At::End("prime.a.last");

    complexity.decomposition.on_failure = "fail".to_string();
    for at in [At::Never, in_finally] {
        let failed = run_with(&complexity, document, Some(plan), at).await;
        assert!(
            matches!(&failed, Err(err) if err.to_string().contains("(execution_failed)")),
            "{failed:?}"
        );
    }

    // Otherwise the prompt would be asked as it is now, and that no longer starts.
    complexity.decomposition.on_failure = "route_up".to_string();
    let answered = run_with(&complexity, document, Some(plan), At::Never).await;
    assert_eq!(answered, Ok(()));
    let interrupted = run_with(&complexity, document, Some(plan), in_finally).await;
    assert_eq!(interrupted, Err(VmError::Cancelled));
}
