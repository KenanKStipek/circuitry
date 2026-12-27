//! Compiles `dynamic`, `if`/`conditional` and `loop` into
//! [`electricity_bytecode::Region`] -- names and scopes, duplicate-name
//! checks per scope, `finally:` sharing the body's scope, and the
//! `if`/`while` mode checks.

use crate::CompileError;
use crate::compile::Ctx;
use crate::compile::coerce::{first_truthy, get_bool_default, get_truthy, py_float, py_int};
use crate::compile::names::validate_name;
use crate::compile::params::build_decision_state;
use crate::compile::secrets::check_no_secrets;
use crate::compile::templates::{compile_effect_label, template_text};
use crate::finding::Code;
use crate::state_ns::{validate_cel_expr, validate_cel_syntax, validate_each_in_path};
use electricity_bytecode::decision::DEFAULT_THRESHOLD;
use electricity_bytecode::path::EffectPath;
use electricity_bytecode::{
    Condition, ConditionMode, DecisionDef, Escape, LoopFlow, LoopSpec, NodeKind, OnError, Op,
    Region, TemplateText, condition_mode,
};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

fn normalize_on_error_dyn(dict: &Dict) -> OnError {
    match crate::compile::coerce::normalize_choice(
        dict,
        "on_error",
        "fail",
        &["fail", "skip", "continue"],
        "fail",
    )
    .as_str()
    {
        "skip" => OnError::Skip,
        "continue" => OnError::Continue,
        _ => OnError::Fail,
    }
}

fn normalize_on_error_conditional(dict: &Dict) -> OnError {
    match crate::compile::coerce::normalize_choice(
        dict,
        "on_error",
        "fail",
        &["fail", "continue", "skip"],
        "fail",
    )
    .as_str()
    {
        "continue" => OnError::Continue,
        "skip" => OnError::Skip,
        _ => OnError::Fail,
    }
}

fn normalize_on_error_loop(dict: &Dict) -> OnError {
    match crate::compile::coerce::normalize_choice(
        dict,
        "on_error",
        "fail",
        &["fail", "break", "continue"],
        "fail",
    )
    .as_str()
    {
        "break" => OnError::Break,
        "continue" => OnError::Continue,
        _ => OnError::Fail,
    }
}

const VALID_FLOWS: [(&str, &str); 6] = [
    ("chain", "chain"),
    ("chain_of_thought", "chain"),
    ("cot", "chain"),
    ("tree", "tree"),
    ("tree_of_thought", "tree"),
    ("tot", "tree"),
];

/// Ports `core/compiler.py::_normalize_flow`.
pub(crate) fn normalize_flow(raw: Option<&str>) -> Result<LoopFlow, CompileError> {
    // Python reprs the *un*-trimmed, un-lowercased argument it was
    // called with (`flow!r`), not the normalized `key` the match below
    // uses.
    let flow = raw.unwrap_or("chain");
    let key = flow.trim().to_lowercase();
    for (alias, canonical) in VALID_FLOWS {
        if key == alias {
            return Ok(if canonical == "tree" {
                LoopFlow::Tree
            } else {
                LoopFlow::Chain
            });
        }
    }
    let mut valid: Vec<&str> = VALID_FLOWS.iter().map(|(a, _)| *a).collect();
    valid.sort_unstable();
    Err(CompileError::new(
        Code::InvalidValue,
        "flow",
        format!(
            "Unknown flow value {}. Valid values are: {}.",
            Value::Str(flow.to_string()).py_repr(),
            valid.join(", ")
        ),
    ))
}

fn labels_of(dict: &Dict) -> Option<Value> {
    match dict.get(&Value::Str("labels".to_string())) {
        Some(value @ Value::Dict(_)) => Some(value.clone()),
        _ => None,
    }
}

/// Ports `core/compiler.py::_scope_child`.
pub(crate) fn scope_child(scope_path: &str, child_name: &str) -> String {
    if scope_path.is_empty() {
        child_name.to_string()
    } else {
        format!("{scope_path}.{child_name}")
    }
}

/// How many levels deep [`compile_effects_in_scope`] recurses into
/// itself (through `dynamic`/`if`/`loop`/a reflector's inner effects)
/// before bailing with a distinct error instead of risking a stack
/// overflow -- see [`Ctx`]'s own docs for how this number was chosen.
/// Comfortably below both the ~210-level debug-build overflow point a
/// 2 MiB stack hits in practice, and `electricity_yaml::MAX_DEPTH`
/// (512, which already bounds how deep a *parsed* document's effect
/// containers can possibly nest at roughly half that many levels, two
/// YAML-structural-depth units per level).
///
/// Circuitry itself has no fixed limit of its own kind: its YAML
/// loader and its schema-instance check each raise Python's own
/// `RecursionError` first, at a caller-dependent depth -- a documented
/// divergence (this crate's own `lib.rs`, DESIGN.md's divergence
/// table), not a parity gap.
const MAX_COMPILE_DEPTH: usize = 128;

/// Ports `core/compiler.py::_compile_effects_in_scope`. Increments/
/// decrements [`Ctx`]'s own nesting-depth counter around
/// [`compile_effects_in_scope_inner`]'s own body -- a plain wrapper
/// rather than an RAII guard borrowing `ctx.depth` specifically, since
/// that borrow would outlive the inner call's own (separate) uses of
/// `ctx` as a whole.
pub(crate) fn compile_effects_in_scope(
    ctx: &mut Ctx,
    effects: &Value,
    path: &EffectPath,
    scope_path: &str,
    container_path: &str,
    loop_names: &BTreeSet<String>,
    seen_names: &mut BTreeMap<String, String>,
) -> Result<Vec<Op>, CompileError> {
    ctx.depth += 1;
    if ctx.depth > MAX_COMPILE_DEPTH {
        ctx.depth -= 1;
        return Err(CompileError::new(
            Code::Other,
            "",
            format!(
                "{container_path}: effect nesting is too deep to compile \
             (over {MAX_COMPILE_DEPTH} levels)."
            ),
        )
        .in_step(container_path));
    }
    let around = ctx.at.clone();
    let result = compile_effects_in_scope_inner(
        ctx,
        effects,
        path,
        scope_path,
        container_path,
        loop_names,
        seen_names,
    );
    if result.is_ok() {
        ctx.at = around;
    }
    ctx.depth -= 1;
    result
}

fn compile_effects_in_scope_inner(
    ctx: &mut Ctx,
    effects: &Value,
    path: &EffectPath,
    scope_path: &str,
    container_path: &str,
    loop_names: &BTreeSet<String>,
    seen_names: &mut BTreeMap<String, String>,
) -> Result<Vec<Op>, CompileError> {
    let Value::List(items) = effects else {
        return Err(CompileError::new(
            Code::WrongType,
            "",
            format!("{container_path} must be a list of effects."),
        )
        .in_step(container_path));
    };

    let mut compiled = Vec::with_capacity(items.len());
    for (idx, effect) in items.iter().enumerate() {
        let effect_path = format!("{container_path}[{idx}]");
        ctx.at = Some(effect_path.clone());
        let Value::Dict(dict) = effect else {
            return Err(CompileError::new(
                Code::WrongType,
                "",
                format!(
                    "Effect at '{effect_path}' must be an object/mapping, got {}.",
                    effect.type_name()
                ),
            ));
        };

        let effect_type = dict
            .get(&Value::Str("type".to_string()))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if effect_type.is_empty() {
            return Err(CompileError::new(
                Code::MissingKey,
                "",
                format!("Effect at '{effect_path}' is missing required field 'type'."),
            ));
        }

        if let Some(raw_name) = dict
            .get(&Value::Str("name".to_string()))
            .filter(|v| !v.is_none())
        {
            let valid_name = validate_name(raw_name, &effect_type, scope_path, &effect_path)?;
            if let Some(first_seen) = seen_names.get(&valid_name) {
                return Err(CompileError::new(
                    Code::DuplicateName,
                    "name",
                    format!(
                        "Duplicate effect name '{valid_name}' in scope '{scope_path}'. \
                     Seen at '{first_seen}' and '{effect_path}'."
                    ),
                ));
            }
            seen_names.insert(valid_name, effect_path.clone());
        }

        compiled.push(compile_effect(
            ctx,
            dict,
            &effect_type,
            path,
            scope_path,
            &effect_path,
            loop_names,
        )?);
    }
    Ok(compiled)
}

fn compile_effect(
    ctx: &mut Ctx,
    effect: &Dict,
    effect_type: &str,
    path: &EffectPath,
    scope_path: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<Op, CompileError> {
    // Python's `effect.get("name")` is `None` for both an absent key
    // and an explicit `name: null` -- either way, "no name was given",
    // not "a non-string name was given" (`validate_name`'s own error).
    let name = effect
        .get(&Value::Str("name".to_string()))
        .filter(|v| !v.is_none());

    if effect_type != "dynamic" && effect.contains_key(&Value::Str("finally".to_string())) {
        let label = if effect_type.is_empty() {
            "unknown"
        } else {
            effect_type
        };
        return Err(CompileError::new(
            Code::MisplacedKey,
            "",
            format!(
                "{label} effect at '{effect_path}': 'finally' is \
             only allowed on a 'dynamic' effect or the document root."
            ),
        )
        .with_key("finally"));
    }

    if effect_type != "dynamic"
        && effect_type != "use"
        && effect.contains_key(&Value::Str("resume".to_string()))
    {
        let label = if effect_type.is_empty() {
            "unknown"
        } else {
            effect_type
        };
        return Err(CompileError::new(
            Code::MisplacedKey,
            "",
            format!(
                "{label} effect at '{effect_path}': 'resume' is \
             only allowed on a 'dynamic' or 'use' effect."
            ),
        )
        .with_key("resume"));
    }

    match effect_type {
        "prompt" => {
            let Some(name) = name else {
                return Err(CompileError::new(
                    Code::MissingKey,
                    "",
                    format!("Prompt effect at '{effect_path}' is missing required field 'name'."),
                ));
            };
            let valid_name = validate_name(name, "prompt", scope_path, effect_path)?;
            crate::compile::leaves::compile_prompt(
                effect,
                &path.push_name(&valid_name),
                &valid_name,
                effect_path,
                &ctx.origin,
                loop_names,
            )
        }
        "dynamic" => {
            let Some(name) = name else {
                return Err(CompileError::new(
                    Code::MissingKey,
                    "",
                    format!("Dynamic effect at '{effect_path}' is missing required field 'name'."),
                ));
            };
            let valid_name = validate_name(name, "dynamic", scope_path, effect_path)?;
            compile_dynamic(
                ctx,
                effect,
                path,
                scope_path,
                effect_path,
                &valid_name,
                loop_names,
            )
        }
        "conditional" | "if" => {
            compile_conditional(ctx, effect, path, scope_path, effect_path, loop_names)
        }
        "loop" => compile_loop(ctx, effect, path, scope_path, effect_path, loop_names),
        "tool" => {
            let Some(name) = name else {
                return Err(CompileError::new(
                    Code::MissingKey,
                    "",
                    format!("Tool effect at '{effect_path}' is missing required field 'name'."),
                ));
            };
            let valid_name = validate_name(name, "tool", scope_path, effect_path)?;
            crate::compile::leaves::compile_tool(
                effect,
                &path.push_name(&valid_name),
                &valid_name,
                effect_path,
                &ctx.origin,
                loop_names,
            )
        }
        "use" => {
            let Some(name) = name else {
                return Err(CompileError::new(
                    Code::MissingKey,
                    "",
                    format!("Use effect at '{effect_path}' is missing required field 'name'."),
                ));
            };
            let valid_name = validate_name(name, "use", scope_path, effect_path)?;
            crate::compile::leaves::compile_use(
                effect,
                &path.push_name(&valid_name),
                &valid_name,
                effect_path,
                loop_names,
                &ctx.origin,
                ctx.refuse_refs,
            )
        }
        "yield" => {
            let Some(name) = name else {
                return Err(CompileError::new(
                    Code::MissingKey,
                    "",
                    format!("Yield effect at '{effect_path}' is missing required field 'name'."),
                ));
            };
            let valid_name = validate_name(name, "yield", scope_path, effect_path)?;
            crate::compile::leaves::compile_yield(
                effect,
                &path.push_name(&valid_name),
                &valid_name,
                effect_path,
                &ctx.origin,
            )
        }
        "reflector" => {
            let Some(name) = name else {
                return Err(CompileError::new(
                    Code::MissingKey,
                    "",
                    format!(
                        "Reflector effect at '{effect_path}' is missing required field 'name'."
                    ),
                ));
            };
            let valid_name = validate_name(name, "reflector", scope_path, effect_path)?;
            crate::compile::leaves::compile_reflector(
                ctx,
                effect,
                path,
                scope_path,
                effect_path,
                &valid_name,
                loop_names,
            )
        }
        "report" => crate::compile::leaves::compile_report(
            effect,
            path,
            scope_path,
            effect_path,
            loop_names,
        ),
        other => Err(CompileError::new(
            Code::UnknownType,
            "type",
            format!(
                "Unsupported effect type at '{effect_path}': {}",
                Value::Str(other.to_string()).py_repr()
            ),
        )),
    }
}

/// `core/compiler.py::_resume_mode` (#590): a `dynamic`'s or `use`'s
/// `resume:`, when present, is `continue` or `restart` -- returned as
/// an [`electricity_bytecode::ResumeMode`] (issue #727), absent meaning
/// its default, `Continue`. `UseOp` carries the result; a `dynamic`'s
/// own `Op` does not yet (DESIGN.md §13) -- this function still
/// validates one for a `dynamic` the same way (so a document checks the
/// same on both engines), its caller there just discards the value.
pub(crate) fn check_resume_mode(
    effect: &Dict,
    label: &str,
    effect_path: &str,
) -> Result<electricity_bytecode::ResumeMode, CompileError> {
    match effect.get(&Value::Str("resume".to_string())) {
        None => Ok(electricity_bytecode::ResumeMode::Continue),
        Some(Value::Str(mode)) if mode == "continue" => {
            Ok(electricity_bytecode::ResumeMode::Continue)
        }
        Some(Value::Str(mode)) if mode == "restart" => {
            Ok(electricity_bytecode::ResumeMode::Restart)
        }
        Some(other) => Err(CompileError::new(
            Code::InvalidValue,
            "resume",
            format!(
                "{label} effect at '{effect_path}': 'resume' must be 'continue' or \
             'restart', got {}.",
                other.py_repr()
            ),
        )),
    }
}

fn compile_dynamic(
    ctx: &mut Ctx,
    effect: &Dict,
    path: &EffectPath,
    scope_path: &str,
    effect_path: &str,
    valid_name: &str,
    loop_names: &BTreeSet<String>,
) -> Result<Op, CompileError> {
    // A `dynamic`'s own `resume:` (#590/#727) -- `Op::resume_mode`
    // carries the result into execution (`exec::dynamic::execute_
    // dynamic`), the same way `UseOp::resume_mode` already does for a
    // `use`.
    let resume_mode = check_resume_mode(effect, "Dynamic", effect_path)?;
    let flow = normalize_flow(
        first_truthy(&[get_truthy(effect, "flow"), get_truthy(effect, "strategy")])
            .map(Value::py_str)
            .as_deref(),
    )?;

    let own_path = path.push_name(valid_name);
    let child_scope = scope_child(scope_path, valid_name);
    let child_effects = first_truthy(&[get_truthy(effect, "effects"), get_truthy(effect, "steps")]);
    let empty = Value::List(Vec::new());
    let child_effects = child_effects.unwrap_or(&empty);

    let mut seen = BTreeMap::new();
    let compiled_children = compile_effects_in_scope(
        ctx,
        child_effects,
        &own_path,
        &child_scope,
        &format!("{effect_path}.effects"),
        loop_names,
        &mut seen,
    )?;

    let finally_val = effect.get(&Value::Str("finally".to_string()));
    let finally_present = finally_val.is_some_and(crate::state_ns::is_truthy);
    let compiled_finally = if finally_present {
        compile_effects_in_scope(
            ctx,
            finally_val.unwrap(),
            &own_path,
            &child_scope,
            &format!("{effect_path}.finally"),
            loop_names,
            &mut seen,
        )?
    } else {
        Vec::new()
    };

    let max_concurrency = crate::compile::coerce::get_present(effect, "max_concurrency")
        .map(py_int)
        .map(|n| n.clamp(0, i64::from(u32::MAX)) as u32);
    let stop_on_error = get_bool_default(effect, "stop_on_error", false);
    let on_error = normalize_on_error_dyn(effect);
    let labels = labels_of(effect);

    let body_region = match flow {
        LoopFlow::Tree => Region::Parallel {
            branches: compiled_children,
            max_concurrency,
            stop_on_error,
        },
        LoopFlow::Chain => Region::Block {
            ops: compiled_children,
            overlay: false,
        },
    };
    let region = if compiled_finally.is_empty() {
        body_region
    } else {
        Region::TryFinally {
            body: Box::new(body_region),
            finally: Box::new(Region::Block {
                ops: compiled_finally,
                overlay: false,
            }),
        }
    };

    Ok(Op {
        path: own_path,
        name: Some(valid_name.to_string()),
        kind: NodeKind::Control(region),
        on_error,
        labels,
        enabled: true,
        resume_mode,
        label: compile_effect_label(effect, effect_path)?,
    })
}

fn compile_conditional(
    ctx: &mut Ctx,
    effect: &Dict,
    path: &EffectPath,
    scope_path: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<Op, CompileError> {
    let validated_name = match effect
        .get(&Value::Str("name".to_string()))
        .filter(|v| !v.is_none())
    {
        Some(name) => Some(validate_name(name, "conditional", scope_path, effect_path)?),
        None => None,
    };

    let Some(Value::Dict(if_def)) = effect.get(&Value::Str("if".to_string())) else {
        return Err(CompileError::new(
            Code::MissingKey,
            "if",
            format!(
                "Conditional at '{effect_path}' must have an 'if' field with \
             condition definition."
            ),
        ));
    };
    check_condition_keys(if_def, "Conditional", effect_path, "if")?;
    if condition_mode(if_def) == ConditionMode::Decision
        && effect.contains_key(&Value::Str("threshold".to_string()))
    {
        return Err(CompileError::new(
            Code::MisplacedKey,
            "",
            format!(
                "Conditional at '{effect_path}': with mode 'decision', 'threshold' goes \
             inside 'if', next to 'mode'."
            ),
        )
        .with_key("threshold"));
    }
    // The field label for the mode-check error messages is "Conditional",
    // the "if." prefix is applied inside `compile_condition` via `field`.
    let condition = compile_condition_labeled(
        if_def,
        effect_path,
        "Conditional",
        "if",
        "CEL expression",
        loop_names,
        validated_name.as_deref(),
    )?;

    let own_path = match &validated_name {
        Some(n) => path.push_name(n),
        None => path.clone(),
    };
    let branch_scope = match &validated_name {
        Some(n) => scope_child(scope_path, n),
        None => scope_path.to_string(),
    };

    let then_val = effect.get(&Value::Str("then".to_string()));
    let then_present = then_val.is_some_and(crate::state_ns::is_truthy);
    let empty = Value::List(Vec::new());
    let then_list = if then_present {
        then_val.unwrap()
    } else {
        &empty
    };
    let mut then_seen = BTreeMap::new();
    let compiled_then = compile_effects_in_scope(
        ctx,
        then_list,
        &own_path,
        &branch_scope,
        &format!("{effect_path}.then"),
        loop_names,
        &mut then_seen,
    )?;

    let else_val = effect.get(&Value::Str("else".to_string()));
    let else_present = else_val.is_some_and(crate::state_ns::is_truthy);
    let compiled_else = if else_present {
        let mut else_seen = BTreeMap::new();
        compile_effects_in_scope(
            ctx,
            else_val.unwrap(),
            &own_path,
            &branch_scope,
            &format!("{effect_path}.else"),
            loop_names,
            &mut else_seen,
        )?
    } else {
        Vec::new()
    };

    let threshold = get_truthy(effect, "threshold").map(py_float).unwrap_or(0.5);
    let on_error = normalize_on_error_conditional(effect);
    let labels = labels_of(effect);

    let region = Region::If {
        cond: condition,
        then_: Box::new(Region::Block {
            ops: compiled_then,
            overlay: true,
        }),
        else_: if compiled_else.is_empty() && !else_present {
            None
        } else {
            Some(Box::new(Region::Block {
                ops: compiled_else,
                overlay: true,
            }))
        },
        threshold,
    };

    Ok(Op {
        path: own_path,
        name: validated_name,
        kind: NodeKind::Control(region),
        on_error,
        labels,
        enabled: true,
        // An `if`/`conditional` has no `resume:` of its own on either
        // engine -- never read.
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        label: compile_effect_label(effect, effect_path)?,
    })
}

/// Refuses a `mode: decision` condition's keys under another mode, and
/// theirs under it (issue #1000, `core/compiler.py::
/// _check_condition_keys`). `template` beside `mode: cel`, and `expr`
/// beside `mode: model`, are let through and ignored, as they always were.
fn check_condition_keys(
    condition: &Dict,
    message_prefix: &str,
    effect_path: &str,
    field: &str,
) -> Result<(), CompileError> {
    const DECISION_KEYS: &[&str] = &["model", "question", "state", "threshold", "criteria"];
    let mode = condition_mode(condition);
    let foreign: &[(ConditionMode, &[&str])] = if mode == ConditionMode::Decision {
        &[
            (ConditionMode::Model, &["template"]),
            (ConditionMode::Cel, &["expr", "strict"]),
        ]
    } else {
        &[(ConditionMode::Decision, DECISION_KEYS)]
    };
    for (owner, keys) in foreign {
        for key in *keys {
            if condition.contains_key(&Value::Str((*key).to_string())) {
                return Err(CompileError::new(
                    Code::MisplacedKey,
                    field,
                    format!(
                        "{message_prefix} at '{effect_path}': '{key}' belongs to mode '{}', \
                     not '{}'.",
                        owner.as_str(),
                        mode.as_str()
                    ),
                )
                .with_key(*key));
            }
        }
    }
    Ok(())
}

/// A condition's `mode: decision` (issue #1000, `core/compiler.py::
/// _compile_decision`). *message_prefix* and *field* are
/// [`compile_condition_labeled`]'s own.
fn compile_decision(
    def: &Dict,
    effect_path: &str,
    message_prefix: &str,
    field: &str,
    loop_names: &BTreeSet<String>,
) -> Result<DecisionDef, CompileError> {
    let where_ = format!("{message_prefix} at '{effect_path}'");
    let get = |key: &str| def.get(&Value::Str(key.to_string()));
    let missing = |key: &str| {
        CompileError::new(
            Code::MissingKey,
            field,
            format!("{where_}: mode 'decision' requires a '{key}' field."),
        )
    };
    let required_text = |key: &str| {
        get(key)
            .and_then(Value::as_str)
            .filter(|text| !py_strip(text).is_empty())
            .ok_or_else(|| missing(key))
    };
    let model = required_text("model")?;
    let question = required_text("question")?;
    let state = get("state")
        .filter(|state| !state.is_none())
        .ok_or_else(|| missing("state"))?;

    // A model reads both, so `{{x}}` does not HTML-escape (#925).
    let question = template_text(
        question,
        effect_path,
        &format!("{field}.question"),
        false,
        Escape::None,
    )?;
    let state_field = format!("{field}.state");
    check_no_secrets(state, state_field.clone(), &where_)?;
    let owner = if field == "if" { "Conditional" } else { "Loop" };
    let state = build_decision_state(state, owner, effect_path, &state_field, loop_names)?;
    let criteria = get("criteria")
        .filter(|criteria| crate::state_ns::is_truthy(criteria))
        .map(|criteria| compile_criteria(criteria, &where_, effect_path, field))
        .transpose()?;
    let threshold = match get("threshold").filter(|threshold| !threshold.is_none()) {
        None => DEFAULT_THRESHOLD,
        Some(threshold) => from_zero_to_one(threshold).ok_or_else(|| {
            CompileError::new(
                Code::InvalidValue,
                format!("{field}.threshold"),
                format!("{where_}: 'threshold' is a number from 0 to 1."),
            )
        })?,
    };
    Ok(DecisionDef {
        model: py_strip(model).to_string(),
        question,
        state,
        criteria,
        threshold,
    })
}

/// The schema asks for this too, but `.nan` passes its range, and a `use`
/// with `validate: false` never meets it.
fn from_zero_to_one(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Int(number) => number.to_f64(),
        Value::Float(number) => *number,
        _ => return None,
    };
    (0.0..=1.0).contains(&number).then_some(number)
}

/// A `mode: decision` condition's `criteria`: `true` and `false`, each a
/// template, never a `{from: ...}`. YAML reads an unquoted `true:` as a
/// boolean; the request carries the text.
fn compile_criteria(
    criteria: &Value,
    where_: &str,
    effect_path: &str,
    field: &str,
) -> Result<IndexMap<String, TemplateText>, CompileError> {
    let malformed = || {
        CompileError::new(
            Code::InvalidValue,
            format!("{field}.criteria"),
            format!(
                "{where_}: 'criteria' says what a yes and a no mean: 'true' and 'false', each \
             a string."
            ),
        )
    };
    let mut texts: IndexMap<String, &str> = IndexMap::new();
    for (key, text) in criteria.as_dict().ok_or_else(malformed)? {
        let key = match key {
            Value::Bool(true) => "true",
            Value::Bool(false) => "false",
            Value::Str(key) if key == "true" || key == "false" => key,
            _ => return Err(malformed()),
        };
        let text = text.as_str().ok_or_else(malformed)?;
        if texts.insert(key.to_string(), text).is_some() {
            return Err(malformed());
        }
    }
    texts
        .into_iter()
        .map(|(key, text)| {
            let field = format!("{field}.criteria.{key}");
            let text = template_text(text, effect_path, &field, false, Escape::None)?;
            Ok((key, text))
        })
        .collect()
}

/// Like [`compile_condition`], but matching `_compile_conditional`'s own
/// error wording (`"Conditional at '{path}': ..."`) rather than the
/// generic `"{field} at '{path}': ..."` shape -- Python repeats the
/// mode-check logic once per container with each one's own fixed
/// message text instead of a shared helper, so this does too via
/// *message_prefix*.
fn compile_condition_labeled(
    def: &Dict,
    effect_path: &str,
    message_prefix: &str,
    field: &str,
    cel_label: &str,
    loop_names: &BTreeSet<String>,
    effect_name: Option<&str>,
) -> Result<Condition, CompileError> {
    let mode = condition_mode(def);
    if mode == ConditionMode::Decision {
        compile_decision(def, effect_path, message_prefix, field, loop_names)
            .map(|decision| Condition::Decision(Box::new(decision)))
    } else if mode == ConditionMode::Cel {
        let expr = def
            .get(&Value::Str("expr".to_string()))
            .filter(|v| crate::state_ns::is_truthy(v));
        let Some(expr) = expr else {
            return Err(CompileError::new(
                Code::MissingKey,
                field,
                format!(
                    "{message_prefix} at '{effect_path}': mode 'cel' requires an 'expr' field."
                ),
            ));
        };
        let expr = expr.py_str();
        validate_cel_expr(
            &expr,
            effect_path,
            loop_names,
            &BTreeSet::from(["state".to_string()]),
        )
        .and_then(|()| validate_cel_syntax(&expr, effect_path, effect_name, cel_label))
        .map_err(|err| err.in_field(&format!("{field}.expr")))?;
        let strict = get_bool_default(def, "strict", false);
        Ok(Condition::Cel { expr, strict })
    } else {
        let template = def
            .get(&Value::Str("template".to_string()))
            .filter(|v| crate::state_ns::is_truthy(v));
        let Some(template) = template else {
            return Err(CompileError::new(
                Code::MissingKey,
                field,
                format!(
                    "{message_prefix} at '{effect_path}': mode 'model' requires a 'template' field."
                ),
            ));
        };
        let template = template.py_str();
        // The rendered text is the model's question -- prompt text, so
        // `{{x}}` does not HTML-escape (#925).
        let text = template_text(
            &template,
            effect_path,
            &format!("{field}.template"),
            false,
            Escape::None,
        )?;
        Ok(Condition::Model { template: text })
    }
}

fn tree_loop_prev_references(effects: &Value, name: &str) -> bool {
    let pattern = format!("prime.{name}.prev");
    fn scan(value: &Value, pattern: &str) -> bool {
        match value {
            Value::Str(s) => word_contains(s, pattern),
            Value::Dict(d) => d.values().any(|v| scan(v, pattern)),
            Value::List(items) => items.iter().any(|v| scan(v, pattern)),
            _ => false,
        }
    }
    scan(effects, &pattern)
}

/// `\bprime\.{name}\.prev\b` with a regex-free, ASCII-word-boundary
/// check: the pattern is a fixed, already-escaped literal (`name` comes
/// from a validated effect name, which cannot itself contain regex
/// metacharacters), so a boundary check before/after the match is
/// enough to reproduce `\b` without a regex engine.
fn word_contains(haystack: &str, needle: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() || needle_bytes.len() > bytes.len() {
        return false;
    }
    for start in 0..=(bytes.len() - needle_bytes.len()) {
        if &bytes[start..start + needle_bytes.len()] != needle_bytes {
            continue;
        }
        let before_ok = haystack[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word(c));
        let after_ok = haystack[start + needle_bytes.len()..]
            .chars()
            .next()
            .is_none_or(|c| !is_word(c));
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

fn compile_loop(
    ctx: &mut Ctx,
    effect: &Dict,
    path: &EffectPath,
    scope_path: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<Op, CompileError> {
    let validated_name = match effect
        .get(&Value::Str("name".to_string()))
        .filter(|v| !v.is_none())
    {
        Some(name) => Some(validate_name(name, "loop", scope_path, effect_path)?),
        None => None,
    };

    let has_while = effect.contains_key(&Value::Str("while".to_string()));
    let has_each = effect.contains_key(&Value::Str("each".to_string()));
    let mode_count = usize::from(has_while) + usize::from(has_each);
    if mode_count != 1 {
        let found = if mode_count == 0 { "neither" } else { "both" };
        return Err(CompileError::new(
            Code::ConflictingKeys,
            "",
            format!(
                "Loop at '{effect_path}' must set exactly one of 'while' or 'each' \
             (found {found})."
            ),
        ));
    }
    let mode_key = if has_while { "while" } else { "each" };
    let Some(Value::Dict(_)) = effect.get(&Value::Str(mode_key.to_string())) else {
        return Err(CompileError::new(
            Code::WrongType,
            mode_key,
            format!("Loop at '{effect_path}': '{mode_key}' must be a mapping."),
        ));
    };

    let mut body_loop_names = loop_names.clone();
    body_loop_names.insert("iter".to_string());
    let mut each_as_name: Option<String> = None;
    if has_each {
        if let Some(Value::Dict(each_config)) = effect.get(&Value::Str("each".to_string())) {
            let as_name = get_truthy(each_config, "as")
                .map(Value::py_str)
                .unwrap_or_else(|| "item".to_string());
            body_loop_names.insert(as_name.clone());
            each_as_name = Some(as_name);
        }
    }

    let own_path = match &validated_name {
        Some(n) => path.push_name(n),
        None => path.clone(),
    };
    let body_scope = match &validated_name {
        Some(n) => scope_child(scope_path, n),
        None => scope_path.to_string(),
    };

    let body_val = effect.get(&Value::Str("body".to_string()));
    let body_present = body_val.is_some_and(crate::state_ns::is_truthy);
    let empty = Value::List(Vec::new());
    let body_list = if body_present {
        body_val.unwrap()
    } else {
        &empty
    };

    // The loop gets its own LoopId (for the body's path placeholder)
    // only once it is confirmed named -- an unnamed loop is transparent
    // and never needs one.
    let loop_path = match &validated_name {
        Some(_) => own_path.push_pass(ctx.next_loop_id()),
        None => own_path.clone(),
    };

    let mut body_seen = BTreeMap::new();
    let compiled_body = compile_effects_in_scope(
        ctx,
        body_list,
        &loop_path,
        &body_scope,
        &format!("{effect_path}.body"),
        &body_loop_names,
        &mut body_seen,
    )?;

    let mut while_def = None;
    let mut each_def = None;

    if has_while {
        if let Some(Value::Dict(while_config)) = effect.get(&Value::Str("while".to_string())) {
            check_condition_keys(while_config, "Loop while", effect_path, "while")?;
            let condition = compile_condition_labeled(
                while_config,
                effect_path,
                "Loop while",
                "while",
                "Loop while CEL expression",
                &body_loop_names,
                validated_name.as_deref(),
            )?;
            while_def = Some(LoopSpec::While(condition));
        }
    }

    if has_each {
        if let Some(Value::Dict(each_config)) = effect.get(&Value::Str("each".to_string())) {
            let in_path = get_truthy(each_config, "in")
                .map(Value::py_str)
                .unwrap_or_default();
            validate_each_in_path(&in_path, effect_path, loop_names)
                .map_err(|err| err.in_field("each.in"))?;
            let truncate = get_bool_default(each_config, "truncate", false);
            each_def = Some(LoopSpec::Each {
                in_path,
                as_name: each_as_name.clone().unwrap_or_else(|| "item".to_string()),
                truncate,
            });
        }
    }

    let spec = while_def
        .or(each_def)
        .expect("exactly one mode checked above");

    let max_iterations = crate::compile::coerce::get_present(effect, "max_iterations")
        .map(py_int)
        .map(|n| n.clamp(0, i64::from(u32::MAX)) as u32);
    let min_iterations = get_truthy(effect, "min_iterations")
        .map(py_int)
        .unwrap_or(0)
        .clamp(0, i64::from(u32::MAX)) as u32;
    let on_error = normalize_on_error_loop(effect);

    let collect_raw = effect.get(&Value::Str("collect".to_string()));
    let collect = match collect_raw {
        Some(value) if !value.is_none() => {
            let text = value.py_str().trim().to_string();
            Some(text)
        }
        _ => None,
    };
    if let Some(collect_name) = &collect {
        if !collect_name.is_empty() && validated_name.is_none() {
            return Err(CompileError::new(
                Code::MissingKey,
                "",
                format!(
                    "Loop at '{effect_path}' sets 'collect: {collect_name}' but has no \
                 'name': collected values are written under the loop's own node, \
                 which an unnamed loop has none of. Give the loop a 'name' to fix \
                 this."
                ),
            )
            .with_key("collect"));
        }
    }

    let flow = normalize_flow(get_truthy(effect, "flow").map(Value::py_str).as_deref())?;

    if let (Some(name), LoopFlow::Tree, LoopSpec::Each { .. }) = (&validated_name, flow, &spec) {
        if tree_loop_prev_references(body_list, name) {
            return Err(CompileError::new(
                Code::LoopReference,
                "",
                format!(
                    "Loop '{name}' at '{effect_path}': \
                 'prime.{name}.prev' is not defined in flow: tree — \
                 tree passes run in parallel, so there is no previous pass to \
                 read. Use flow: chain (the default) if the body needs the \
                 previous pass, or remove the reference."
                ),
            ));
        }
    }

    let max_concurrency = crate::compile::coerce::get_present(effect, "max_concurrency")
        .map(py_int)
        .map(|n| n.clamp(0, i64::from(u32::MAX)) as u32);
    let labels = labels_of(effect);

    let region = Region::Loop {
        // The same `validated_name` the enclosing `Op::name` below
        // gets, carried on the
        // `Region` itself too, for a caller (the loop's own tree-flow
        // per-pass dispatch, `groups.rs::collect_region_groups`, the
        // refusal walker's own `walk_region`) that recurses into a
        // loop's body with no enclosing `Op` in hand.
        name: validated_name.clone(),
        spec,
        body: Box::new(Region::Block {
            ops: compiled_body,
            overlay: true,
        }),
        flow,
        max_concurrency,
        max_iterations,
        min_iterations,
        collect,
    };

    Ok(Op {
        path: own_path,
        name: validated_name,
        kind: NodeKind::Control(region),
        on_error,
        labels,
        enabled: true,
        // A `loop` has no `resume:` of its own on either engine --
        // never read.
        resume_mode: electricity_bytecode::ResumeMode::Continue,
        label: compile_effect_label(effect, effect_path)?,
    })
}

#[cfg(test)]
mod depth_tests {
    use super::MAX_COMPILE_DEPTH;
    use crate::DocumentOrigin;
    use crate::compile::compile_document;
    use electricity_value::{Dict, Value};
    use std::path::PathBuf;

    fn origin() -> DocumentOrigin {
        DocumentOrigin::File {
            document_dir: PathBuf::from("/doc"),
            confinement_root: PathBuf::from("/doc"),
        }
    }

    /// `n` levels of nested, named `dynamic` effects, bottoming out in
    /// an empty effects list -- built directly as [`Value`] (not
    /// parsed YAML text), so this test's own stack usage stays
    /// trivial regardless of `n`.
    fn nested_dynamics(n: usize) -> Value {
        let mut inner = Value::List(Vec::new());
        for i in 0..n {
            let mut dict = Dict::new();
            dict.insert(
                Value::Str("type".to_string()),
                Value::Str("dynamic".to_string()),
            );
            dict.insert(Value::Str("name".to_string()), Value::Str(format!("n{i}")));
            dict.insert(Value::Str("effects".to_string()), inner);
            inner = Value::List(vec![Value::Dict(dict)]);
        }
        let mut root = Dict::new();
        root.insert(Value::Str("effects".to_string()), inner);
        Value::Dict(root)
    }

    #[test]
    fn exactly_at_the_depth_limit_compiles() {
        // `n` nested `dynamic` effects need `n + 1`
        // `compile_effects_in_scope` calls (the root `effects:` list,
        // plus one per dynamic's own child list, including the
        // innermost one's empty list) -- `n = MAX_COMPILE_DEPTH - 1`
        // is exactly at the limit.
        let document = nested_dynamics(MAX_COMPILE_DEPTH - 1);
        compile_document(&document, &origin())
            .unwrap_or_else(|err| panic!("expected success at exactly the limit, got: {}", err.0));
    }

    #[test]
    fn one_past_the_depth_limit_is_a_distinct_depth_error() {
        // `n = MAX_COMPILE_DEPTH` needs `n + 1` calls, one past the
        // limit -- the first depth that actually fails, not an
        // arbitrarily-further one.
        let document = nested_dynamics(MAX_COMPILE_DEPTH);
        let err = compile_document(&document, &origin()).unwrap_err();
        assert!(
            err.0.contains("effect nesting is too deep to compile"),
            "unexpected error: {}",
            err.0
        );
    }
}

#[cfg(test)]
mod coercion_tests {
    use crate::DocumentOrigin;
    use crate::compile::compile_document;
    use electricity_bytecode::{NodeKind, Region};
    use electricity_value::{Dict, Value};
    use std::path::PathBuf;

    fn origin() -> DocumentOrigin {
        DocumentOrigin::File {
            document_dir: PathBuf::from("/doc"),
            confinement_root: PathBuf::from("/doc"),
        }
    }

    /// `max_concurrency: 0` is `is not None` in Python, not
    /// `or`-chained -- `0` is a real, meaningful setting (zero workers
    /// allowed under `flow: tree`), kept as `Some(0)` rather than
    /// collapsing to `None` the way a truthiness filter would.
    #[test]
    fn dynamic_max_concurrency_zero_is_kept_not_treated_as_absent() {
        let mut dynamic = Dict::new();
        dynamic.insert(
            Value::Str("type".to_string()),
            Value::Str("dynamic".to_string()),
        );
        dynamic.insert(Value::Str("name".to_string()), Value::Str("g".to_string()));
        dynamic.insert(
            Value::Str("flow".to_string()),
            Value::Str("tree".to_string()),
        );
        dynamic.insert(
            Value::Str("max_concurrency".to_string()),
            Value::Int(0.into()),
        );
        dynamic.insert(Value::Str("effects".to_string()), Value::List(Vec::new()));

        let mut root = Dict::new();
        root.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![Value::Dict(dynamic)]),
        );
        let document = Value::Dict(root);

        let program = compile_document(&document, &origin()).unwrap();
        let NodeKind::Control(Region::Block { ops, .. }) = &program.root.kind else {
            panic!("expected a block")
        };
        let NodeKind::Control(Region::Parallel {
            max_concurrency, ..
        }) = &ops[0].kind
        else {
            panic!("expected a parallel region")
        };
        assert_eq!(*max_concurrency, Some(0));
    }

    /// A `max_iterations` beyond `u32::MAX` saturates
    /// rather than wrapping (`4294967297` -- `2^32 + 1` -- must not
    /// become `1`).
    #[test]
    fn loop_max_iterations_beyond_u32_saturates_instead_of_wrapping() {
        let mut each = Dict::new();
        each.insert(
            Value::Str("in".to_string()),
            Value::Str("input.items".to_string()),
        );
        let mut loop_effect = Dict::new();
        loop_effect.insert(
            Value::Str("type".to_string()),
            Value::Str("loop".to_string()),
        );
        loop_effect.insert(Value::Str("name".to_string()), Value::Str("it".to_string()));
        loop_effect.insert(Value::Str("each".to_string()), Value::Dict(each));
        loop_effect.insert(Value::Str("body".to_string()), Value::List(Vec::new()));
        loop_effect.insert(
            Value::Str("max_iterations".to_string()),
            Value::Int(4_294_967_297i64.into()),
        );

        let mut root = Dict::new();
        root.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![Value::Dict(loop_effect)]),
        );
        let document = Value::Dict(root);

        let program = compile_document(&document, &origin()).unwrap();
        let NodeKind::Control(Region::Block { ops, .. }) = &program.root.kind else {
            panic!("expected a block")
        };
        let NodeKind::Control(Region::Loop { max_iterations, .. }) = &ops[0].kind else {
            panic!("expected a loop region")
        };
        assert_eq!(*max_iterations, Some(u32::MAX));
    }
}
