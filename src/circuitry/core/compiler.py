from __future__ import annotations

import json
import re
from collections.abc import Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import replace
from pathlib import Path
from typing import Any, Literal, cast

from ..ask.step import is_ask, step_mistake
from ..secrets import (
    has_secret_key,
    is_secret_ref,
    runtime_env_secret_paths,
    secret_ref,
    secret_ref_error,
)
from .cel_eval import validate_cel_syntax
from .conditional import ConditionalDefinition, ConditionDef
from .decision import (
    DECISION_KEYS,
    DECISION_PROVIDER,
    DEFAULT_THRESHOLD,
    QUESTION_ID,
    ConditionMode,
    DecisionDef,
    condition_mode,
)
from .dynamic import DynamicDefinition
from .expect import ExpectDef
from .finding import Finding, in_field, in_step, mistake
from .loop import LoopDefinition, LoopEachDef, LoopWhileDef
from .outputs import normalize_outputs
from .primes import REFLECTOR_PRIME_V1
from .prompt import (
    AssetRefDef,
    MessageDef,
    PromptDefinition,
    PromptType,
    RetryPolicyDef,
    SplitDef,
    SplitMergeDef,
)
from .prompt_compose import (
    PromptCompositionError,
    all_effect_names,
    check_prompt_composition,
    compile_declared_prompts,
)
from .prompt_files import (
    DispatchFileSource,
    PromptFileError,
    compile_dispatch_file,
    is_dispatch_file,
    resolve_text_or_file,
)
from .reflector import (
    DEFAULT_MAX_REPAIRS,
    ReflectorDefinition,
    prime_template_str_format_error,
)
from .report import ReportDefinition, report_data_reference
from .resume import RESUME_MODES, ResumeMode
from .state_ns import (
    validate_bare_input_refs,
    validate_cel_expr,
    validate_each_in_path,
    validate_reference_path,
)
from .templates import template_syntax_error
from .timeout_ref import compile_timeout_ms
from .tool import _SECURITY_SENSITIVE_PARAM_KEYS, ToolDefinition, param_reference
from .use import (
    UseDefinition,
    reference_as,
    reference_path,
    reference_with_default_mistake,
    validate_reference_as,
)
from .yield_effect import YieldDefinition

EffectDef = (
    DynamicDefinition
    | PromptDefinition
    | ReflectorDefinition
    | ConditionalDefinition
    | LoopDefinition
    | ToolDefinition
    | UseDefinition
    | YieldDefinition
    | ReportDefinition
)

#: Keys a ``yield`` effect never accepts — it never calls a model, so
#: everything model-shaped about a prompt effect is meaningless on it (#396).
_YIELD_FORBIDDEN_KEYS = (
    "prompt_type", "schema", "model", "provider", "provider_fallbacks",
    "params", "retries", "timeout_ms", "deterministic", "assets", "group",
    "messages", "split",
)

_NAME_PATTERN = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")

#: Collide with structural slots the runtime itself writes onto an effect's
#: own node (``value``, ``meta``) or merges into the context (``input``,
#: ``prime``, ``runtime``) — see issue #260 part 3.
_RESERVED_EFFECT_NAMES = frozenset({"value", "meta", "input", "prime", "runtime"})

#: The document directory/confinement root a ``{file: ...}`` prompt source
#: resolves against for the orchestration currently being compiled — set for
#: the duration of one :func:`compile_orchestration` call so the deeply
#: nested ``_compile_prompt``/``_compile_yield`` calls that actually see a
#: ``template``/``messages[].content`` field don't need this threaded
#: through every container-compiling function's signature. ``None`` means
#: this document has no file of its own (generated at run time, or no path
#: at all) — see ``core.prompt_files``.
#: The third item is whether the document is trusted (run by path), which
#: decides if a ``file: {from: ...}``'s ``within`` is confined to the project
#: (#578); see :func:`compile_orchestration`. The fourth is this compile's
#: file-read cache (#405): every ``{file: ...}`` a ``prompt``/``yield``
#: effect resolves (``_compile_prompt``/``_compile_yield``) reads through
#: it too, so a file this document's own consent digest already hashed is
#: never read from disk a second time here.
_DOCUMENT_LOCATION: ContextVar[
    tuple[Path | None, Path | None, bool, dict[Path, bytes] | None]
] = ContextVar("circuitry_document_location", default=(None, None, False, None))


@contextmanager
def _document_location(
    document_dir: Path | None,
    confinement_root: Path | None,
    trusted: bool = False,
    file_cache: dict[Path, bytes] | None = None,
) -> Iterator[None]:
    token = _DOCUMENT_LOCATION.set((document_dir, confinement_root, trusted, file_cache))
    try:
        yield
    finally:
        _DOCUMENT_LOCATION.reset(token)


def _current_document_dir() -> Path | None:
    return _DOCUMENT_LOCATION.get()[0]


def _current_confinement_root() -> Path | None:
    return _DOCUMENT_LOCATION.get()[1]


def _current_document_trusted() -> bool:
    return _DOCUMENT_LOCATION.get()[2]


def _current_file_cache() -> dict[Path, bytes] | None:
    return _DOCUMENT_LOCATION.get()[3]


def _scope_child(scope_path: str, child_name: str) -> str:
    return f"{scope_path}.{child_name}" if scope_path else child_name


def _validate_name(
    *,
    name: Any,
    effect_type: str,
    scope_path: str,
    effect_path: str,
) -> str:
    if not isinstance(name, str):
        raise mistake(
            f"{effect_type} effect at '{effect_path}' must define a string 'name'.",
            "wrong-type",
            "name",
        )

    if name.strip() == "":
        raise mistake(
            f"{effect_type} effect at '{effect_path}' has an empty/whitespace-only name.",
            "invalid-name",
            "name",
        )

    if name != name.strip():
        raise mistake(
            f"Invalid name '{name}' for {effect_type} at '{effect_path}': "
            "leading/trailing whitespace is not allowed.",
            "invalid-name",
            "name",
        )

    if "." in name:
        raise mistake(
            f"Invalid name '{name}' for {effect_type} at '{effect_path}': "
            "'.' is not allowed in names.",
            "invalid-name",
            "name",
        )

    if any(ch.isspace() for ch in name):
        raise mistake(
            f"Invalid name '{name}' for {effect_type} at '{effect_path}': "
            "whitespace is not allowed in names.",
            "invalid-name",
            "name",
        )

    if re.fullmatch(r"iter_\d+", name):
        raise mistake(
            f"Invalid name '{name}' for {effect_type} at '{effect_path}': "
            "reserved loop iteration segment pattern 'iter_<n>' is not allowed.",
            "invalid-name",
            "name",
        )

    if name in _RESERVED_EFFECT_NAMES:
        raise mistake(
            f"Invalid name '{name}' for {effect_type} at '{effect_path}': "
            f"'{name}' is reserved — it collides with a structural slot the "
            "runtime itself writes ('value', 'meta', 'input', 'prime', "
            "'runtime'). Choose a different name.",
            "invalid-name",
            "name",
        )

    if not _NAME_PATTERN.fullmatch(name):
        raise mistake(
            f"Invalid name '{name}' for {effect_type} at '{effect_path}': "
            "expected pattern [A-Za-z_][A-Za-z0-9_]*.",
            "invalid-name",
            "name",
        )

    # `scope_path` is included so callers can report deterministic addressing context.
    _ = scope_path
    return name


def _check_templates(
    value: Any, *, effect_path: str, field: str, allow_partials: bool = False
) -> None:
    """Reject a malformed Mustache template (in *value*, walked recursively).

    Every string a tool's ``params`` holds is rendered, so nested mappings and
    lists are walked; non-string leaves are not templates. ``allow_partials``
    lets a well-formed ``{{> name}}`` pass this syntax gate — set only by
    callers checking one of the fields ``{{> name}}`` composition reaches
    (#396); ``core.prompt_compose.check_prompt_composition`` separately
    checks the name itself resolves.
    """
    if isinstance(value, str):
        reason = template_syntax_error(value, allow_partials=allow_partials)
        if reason is not None:
            raise mistake(
                f"{effect_path}.{field}: malformed Mustache template: {reason}",
                "template-syntax",
                field,
            )
    elif isinstance(value, dict):
        for key, item in value.items():
            _check_templates(
                item,
                effect_path=effect_path,
                field=f"{field}.{key}",
                allow_partials=allow_partials,
            )
    elif isinstance(value, list):
        for index, item in enumerate(value):
            _check_templates(
                item,
                effect_path=effect_path,
                field=f"{field}[{index}]",
                allow_partials=allow_partials,
            )


def _compile_effect_label(effect: dict[str, Any], *, effect_path: str) -> str | None:
    """An effect's own ``label:`` (#861): checked for Mustache syntax the
    same way every other template field on this effect is
    (:func:`_check_templates`), raised from here since this applies
    inside an effect rather than at the document's own top level
    (``document_check.name_syntax_error``). A non-string value is
    :func:`schema_errors`' job like any other wrong-typed key.
    """
    label = effect.get("label")
    _check_templates(label, effect_path=effect_path, field="label")
    return label if isinstance(label, str) else None


def _compile_allow_tools(
    effect: dict[str, Any], *, label: str, effect_path: str
) -> frozenset[str]:
    """Compile a 'use'/'reflector' effect's literal 'allow_tools:' (#772).

    Must be a literal list of plain strings -- never a Mustache template or
    a '{from: ...}' reference -- so a generated document's own tool-provider
    ceiling can never be widened by rendered content, params_json or state,
    the same rule a shell effect's 'allowed_commands' already follows. Each
    name must be a known tool-plugin provider; 'cof check' rejects anything
    else the same way it rejects an unknown plugin anywhere else.
    """
    from ..plugins.factory import SUPPORTED_PLUGINS

    raw = effect.get("allow_tools")
    if raw is None:
        return frozenset()
    if not isinstance(raw, list) or not all(isinstance(item, str) for item in raw):
        raise mistake(
            f"{label} effect at '{effect_path}': 'allow_tools' must be a literal "
            "list of plain strings.",
            "wrong-type",
            "allow_tools",
        )
    normalized: set[str] = set()
    for index, item in enumerate(raw):
        if "{{" in item:
            raise mistake(
                f"{label} effect at '{effect_path}': 'allow_tools' must be a "
                f"literal list of plain strings; {item!r} is a Mustache template, "
                "never honoured here.",
                "invalid-value",
                f"allow_tools[{index}]",
            )
        # Provider names are matched case-insensitively everywhere else
        # (#772 rule 1: a tool effect's own 'provider:' dispatches the same
        # way regardless of case -- plugins.factory.build_plugin), so
        # 'allow_tools' accepts and stores the same normalized form.
        name = item.strip().lower()
        if name not in SUPPORTED_PLUGINS:
            raise mistake(
                f"{label} effect at '{effect_path}': 'allow_tools' names unknown "
                f"tool provider {item!r}. Known providers: "
                f"{', '.join(sorted(SUPPORTED_PLUGINS))}.",
                "unknown-tool",
                f"allow_tools[{index}]",
            )
        normalized.add(name)
    return frozenset(normalized)


def _retry_backoff_ms(retries_raw: dict[str, Any]) -> int:
    """``retries.backoff_ms``: ``0`` means no wait between attempts; only a
    missing (or ``null``) value gets the default of 1000 (#926)."""
    backoff_ms = retries_raw.get("backoff_ms")
    return 1000 if backoff_ms is None else int(backoff_ms)


def _compile_retries(effect: dict[str, Any]) -> RetryPolicyDef | None:
    """``retries:`` on a ``tool``/``use`` effect — same shape and defaults as
    a prompt's (#273)."""
    retries_raw = effect.get("retries")
    if not retries_raw or not isinstance(retries_raw, dict):
        return None
    return RetryPolicyDef(
        max_attempts=int(retries_raw.get("max_attempts") or 1),
        backoff_ms=_retry_backoff_ms(retries_raw),
    )


def _compile_expect(
    effect: dict[str, Any],
    *,
    effect_type: str,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> ExpectDef | None:
    """``expect:`` on a ``tool``/``use`` effect (#273).

    A bare string is shorthand for ``{mode: cel, expr: <string>}``. A CEL
    expression here is over this effect's own ``value``/``meta`` plus
    ``state`` — the three-binding convention ``cel_eval.evaluate_cel_expect``
    documents — so ``validate_cel_expr``'s ``state.<key>`` namespace check
    still applies (an expression that never mentions ``state.`` passes it
    trivially) while the syntax check (``validate_cel_syntax``) always does.
    """
    raw = effect.get("expect")
    if raw is None:
        return None
    if isinstance(raw, str):
        expr = raw.strip()
        if not expr:
            raise mistake(
                f"{effect_type} effect at '{effect_path}': 'expect' must not be "
                "an empty string.",
                "invalid-value",
                "expect",
            )
        with in_field("expect"):
            validate_cel_expr(
                expr,
                effect_path=effect_path,
                extra_names=loop_names,
                roots=frozenset({"state", "value", "meta"}),
            )
            validate_cel_syntax(
                expr, effect_path=effect_path, label="expect CEL expression"
            )
        return ExpectDef(mode="cel", expr=expr)
    if isinstance(raw, dict):
        mode_raw = str(raw.get("mode") or "cel").strip().lower()
        mode: Literal["cel", "model"] = "model" if mode_raw == "model" else "cel"
        if mode == "cel":
            expr = raw.get("expr")
            if not isinstance(expr, str) or not expr.strip():
                raise mistake(
                    f"{effect_type} effect at '{effect_path}': expect mode 'cel' "
                    "requires a non-empty 'expr' field.",
                    "missing-key",
                    "expect",
                )
            expr = expr.strip()
            with in_field("expect.expr"):
                validate_cel_expr(
                    expr,
                    effect_path=effect_path,
                    extra_names=loop_names,
                    roots=frozenset({"state", "value", "meta"}),
                )
                validate_cel_syntax(
                    expr, effect_path=effect_path, label="expect CEL expression"
                )
            return ExpectDef(mode="cel", expr=expr)
        template = raw.get("template")
        if not isinstance(template, str) or not template.strip():
            raise mistake(
                f"{effect_type} effect at '{effect_path}': expect mode 'model' "
                "requires a non-empty 'template' field.",
                "missing-key",
                "expect",
            )
        _check_templates(template, effect_path=effect_path, field="expect.template")
        return ExpectDef(mode="model", template=template)
    raise mistake(
        f"{effect_type} effect at '{effect_path}': 'expect' must be a CEL string "
        "or a mapping with 'mode'.",
        "wrong-type",
        "expect",
    )


def _tree_loop_prev_references(effects: Any, name: str) -> bool:
    """Whether any string anywhere under *effects* references ``prime.<name>.prev``.

    Walked over the raw (pre-compile) effect dicts, the same way lint's
    ``_reference_strings`` does — every template, CEL expression, tool param
    and ``use`` input is just a string carrying state paths, so none of them
    can be told apart usefully here.
    """
    pattern = re.compile(rf"\bprime\.{re.escape(name)}\.prev\b")

    def scan(value: Any) -> bool:
        if isinstance(value, str):
            return bool(pattern.search(value))
        if isinstance(value, dict):
            return any(scan(v) for v in value.values())
        if isinstance(value, list):
            return any(scan(v) for v in value)
        return False

    return scan(effects)


def _compile_effects_in_scope(
    *,
    effects: Any,
    scope_path: str,
    container_path: str,
    loop_names: frozenset[str] = frozenset(),
    # Shared with a sibling call compiling the same scope's 'finally' (or
    # body) list, so a finally effect reusing a body effect's name is
    # caught as the same duplicate-name error a body/body collision is —
    # both land on the same state node (core.dynamic runs 'finally' against
    # the same child_store as the body, see _compile_effect's own comment).
    seen_names: dict[str, str] | None = None,
) -> list[EffectDef]:
    if not isinstance(effects, list):
        raise ValueError(
            Finding(
                f"{container_path} must be a list of effects.",
                "wrong-type",
                container_path,
            )
        )

    compiled: list[EffectDef] = []
    if seen_names is None:
        seen_names = {}

    for idx, effect in enumerate(effects):
        effect_path = f"{container_path}[{idx}]"
        with in_step(effect_path):
            if not isinstance(effect, dict):
                raise mistake(
                    f"Effect at '{effect_path}' must be an object/mapping, "
                    f"got {type(effect).__name__}.",
                    "wrong-type",
                )

            effect_type = (effect.get("type") or "").strip().lower()
            if not effect_type:
                raise mistake(
                    f"Effect at '{effect_path}' is missing required field 'type'.",
                    "missing-key",
                )

            raw_name = effect.get("name")
            if raw_name is not None:
                valid_name = _validate_name(
                    name=raw_name,
                    effect_type=effect_type,
                    scope_path=scope_path,
                    effect_path=effect_path,
                )
                if valid_name in seen_names:
                    raise mistake(
                        f"Duplicate effect name '{valid_name}' in scope '{scope_path}'. "
                        f"Seen at '{seen_names[valid_name]}' and '{effect_path}'.",
                        "duplicate-name",
                        "name",
                    )
                seen_names[valid_name] = effect_path

            compiled.append(
                _compile_effect(
                    effect,
                    scope_path=scope_path,
                    effect_path=effect_path,
                    loop_names=loop_names,
                )
            )

    return compiled


_VALID_FLOWS: dict[str, Literal["chain", "tree"]] = {
    "chain": "chain", "chain_of_thought": "chain", "cot": "chain",
    "tree": "tree", "tree_of_thought": "tree", "tot": "tree",
}


def _resume_mode(effect: dict[str, Any], *, label: str, effect_path: str) -> ResumeMode:
    """A ``dynamic``'s or ``use``'s ``resume:`` (#590); ``continue`` when absent."""
    if "resume" not in effect:
        return "continue"
    value = effect["resume"]
    for mode in RESUME_MODES:
        if value == mode:
            return mode
    raise mistake(
        f"{label} effect at '{effect_path}': 'resume' must be 'continue' or "
        f"'restart', got {value!r}.",
        "invalid-value",
        "resume",
    )


def _normalize_flow(flow: str) -> Literal["chain", "tree"]:
    """Normalize flow aliases to canonical form."""
    key = (flow or "chain").strip().lower()
    canonical = _VALID_FLOWS.get(key)
    if canonical is not None:
        return canonical
    valid = ", ".join(sorted(_VALID_FLOWS.keys()))
    raise mistake(
        f"Unknown flow value {flow!r}. Valid values are: {valid}.",
        "invalid-value",
        "flow",
    )


def compile_orchestration(
    *,
    orch: dict[str, Any],
    root_name: str = "prime",
    document_dir: Path | None = None,
    confinement_root: Path | None = None,
    trusted: bool = False,
    file_cache: dict[Path, bytes] | None = None,
) -> DynamicDefinition:
    """Compile *orch* to its effect tree, root ``DynamicDefinition.prompts``
    carrying its own declared prompts (#396).

    *document_dir*/*confinement_root* are the document's own directory and
    the project it must stay inside for a ``{file: ...}`` prompt source
    (``core.prompt_files``) — ``None`` (the default) for a document with no
    file of its own: generated at run time (a reflector/decompose plan, a
    ``use: inline`` child) or with no path at all (stdin, an SDK string),
    for which ``file:`` is then a compile error. *trusted* is true for a
    document run by path (the caller's own ``trust_document``): only then can a
    prompt's ``file: {from: ...}`` name a ``within`` outside *confinement_root*
    (#578); a limited document's stays inside it. A caller that executes the
    result threads ``root.prompts`` into ``runtime_config`` under
    ``core.prompt_compose.RUNTIME_CONFIG_KEY`` itself, fresh for every
    ``use`` child, so "a child document sees only its own declared prompts"
    needs no special-casing at the ``use`` boundary.

    *file_cache*, when given, is this call's single on-disk read for every
    ``{file: ...}`` prompt source it resolves (#405): a caller that computed
    this document's consent digest first, through
    ``core.prompt_compose.document_content_digest`` with the same dict,
    gets the exact bytes that digest hashed here, never a second,
    independent read that could by then see different bytes.

    A document with no file of its own cannot name a ``state_file`` either
    (the ``systemone`` tool). Every tool effect records ``ToolDefinition.limited``
    from *trusted*, whatever its provider (since #603); ``systemone``'s own
    effect additionally records *confinement_root* as ``ToolDefinition.confine_to``,
    which its ``within`` must stay inside, checked here for a literal ``within``
    and at dispatch for one read from ``input``. A limited document with no
    project reads no file at all.
    """
    with _document_location(document_dir, confinement_root, trusted, file_cache):
        _check_runtime_env_secrets(orch.get("runtime"))
        # Support both 'effects' (spec) and 'steps' (legacy)
        effects = orch.get("effects") or orch.get("steps") or []
        # Bare {{name}} refs to this document's declared interface inputs are a
        # hard error — caller inputs live under the `input` namespace.
        validate_bare_input_refs(orch)

        try:
            declared_prompts = compile_declared_prompts(
                orch,
                document_dir=document_dir,
                confinement_root=confinement_root,
                file_cache=file_cache,
            )
        except PromptCompositionError as exc:
            raise ValueError(*exc.args) from exc
        composition_errors = check_prompt_composition(
            orch,
            declared=declared_prompts,
            document_dir=document_dir,
            confinement_root=confinement_root,
        )
        if composition_errors:
            raise ValueError(
                Finding(
                    "Prompt composition errors:\n"
                    + "\n".join(f"  - {e}" for e in composition_errors),
                    "prompt-reference",
                    getattr(composition_errors[0], "path", ""),
                )
            )

        root_seen_names: dict[str, str] = {}
        compiled_effects = _compile_effects_in_scope(
            effects=effects,
            scope_path=root_name,
            container_path=f"{root_name}.effects",
            seen_names=root_seen_names,
        )

        # Cleanup effects, allowed at the document root as well as on a
        # `dynamic` effect (see `_compile_effect`'s `finally` guard) — same
        # scope as the main effects, so e.g. a started server's pid is in reach.
        finally_raw = orch.get("finally") or []
        compiled_finally = (
            _compile_effects_in_scope(
                effects=finally_raw,
                scope_path=root_name,
                container_path=f"{root_name}.finally",
                seen_names=root_seen_names,
            )
            if finally_raw
            else []
        )

        flow = _normalize_flow(orch.get("flow") or orch.get("strategy") or "chain")

        return DynamicDefinition(
            name=root_name,
            effects=compiled_effects,
            flow=flow,
            finally_effects=tuple(compiled_finally),
            prompts=declared_prompts,
            effect_names=all_effect_names(orch),
        )


def apply_effect_overrides(
    root: DynamicDefinition,
    overrides: dict[str, dict[str, Any]],
    *,
    profile_name: str | None = None,
) -> tuple[DynamicDefinition, set[str]]:
    """Apply a profile's per-effect model/provider/enabled/routing overlay onto a tree.

    Rebuilds the immutable ``*Definition`` chain bottom-up via
    ``dataclasses.replace`` so frozen semantics are preserved — this never
    mutates ``root`` or any of its descendants. Dotted override keys use the
    same addressing as runtime state paths (relative to the ``prime`` root),
    matching ``profiles.collect_orchestration_effect_paths``.

    ``enabled: false`` marks the matched effect *and every descendant* as
    disabled, so an inspector of the compiled tree sees the same truth the
    runtime acts on (a disabled container never executes its subtree — see
    ``core.disabled``).

    A ``provider`` override cannot make a tool effect ``systemone`` or take it
    away from it: that tool's confinement (``ToolDefinition.confine_to``) is
    fixed at compile time from its provider, so changing the provider
    afterwards would bypass it. ``ToolDefinition.limited`` itself holds for
    every effect, whatever its provider (since #603); only ``confine_to``
    depends on ``systemone``. The provider-change check above is a
    ``ValueError`` naming *profile_name* (the profile the overrides come
    from, when known) and the effect path.

    Returns the rebuilt root plus the set of override keys that matched an
    effect somewhere in the tree.
    """
    if not overrides:
        return root, set()

    matched: set[str] = set()
    new_children = [
        _overlay_effect(
            child, path="", overrides=overrides, matched=matched, profile_name=profile_name
        )
        for child in root.effects
    ]
    new_finally = [
        _overlay_effect(
            child, path="", overrides=overrides, matched=matched, profile_name=profile_name
        )
        for child in root.finally_effects
    ]
    return replace(root, effects=new_children, finally_effects=new_finally), matched


def _refuse_systemone_provider_switch(
    node: ToolDefinition, new_provider: Any, *, path: str, profile_name: str | None
) -> None:
    old = node.provider.strip().lower()
    new = str(new_provider).strip().lower()
    if old != new and "systemone" in (old, new):
        profile = f"profile {profile_name!r}" if profile_name else "a profile"
        raise ValueError(
            f"{profile}: effect '{path}' cannot change its provider from {node.provider!r} "
            f"to {str(new_provider)!r}: a systemone tool's file access is confined when "
            "the document compiles, so a profile cannot switch a tool to or from systemone."
        )


def _overlay_effect(
    node: EffectDef,
    *,
    path: str,
    overrides: dict[str, dict[str, Any]],
    matched: set[str],
    profile_name: str | None = None,
) -> EffectDef:
    name = getattr(node, "name", None)
    own_path = _scope_child(path, name) if name else path

    override = overrides.get(own_path) if own_path else None
    disable = False
    if override:
        matched.add(own_path)
        field_overrides: dict[str, Any] = {}
        if "model" in override and hasattr(node, "model"):
            field_overrides["model"] = override["model"]
        if "provider" in override and hasattr(node, "provider"):
            if isinstance(node, ToolDefinition):
                _refuse_systemone_provider_switch(
                    node, override["provider"], path=own_path, profile_name=profile_name
                )
            field_overrides["provider"] = override["provider"]
        if "routing" in override and hasattr(node, "routing_override"):
            field_overrides["routing_override"] = override["routing"]
        if field_overrides:
            node = replace(node, **field_overrides)
        disable = override.get("enabled") is False

    if isinstance(node, DynamicDefinition):
        node = replace(
            node,
            effects=[
                _overlay_effect(
                    c,
                    path=own_path,
                    overrides=overrides,
                    matched=matched,
                    profile_name=profile_name,
                )
                for c in node.effects
            ],
            # 'finally' shares its dynamic's own scope (same child_scope the
            # compiler gives its body, not a 'finally' segment of its own —
            # see _compile_effect) so a profile addresses a cleanup effect
            # exactly like a body one.
            finally_effects=[
                _overlay_effect(
                    c,
                    path=own_path,
                    overrides=overrides,
                    matched=matched,
                    profile_name=profile_name,
                )
                for c in node.finally_effects
            ],
        )
    elif isinstance(node, ReflectorDefinition):
        node = replace(
            node,
            inner=replace(
                node.inner,
                effects=[
                    _overlay_effect(
                        c,
                        path=own_path,
                        overrides=overrides,
                        matched=matched,
                        profile_name=profile_name,
                    )
                    for c in node.inner.effects
                ],
            ),
        )
    elif isinstance(node, ConditionalDefinition):
        node = replace(
            node,
            then_effects=tuple(
                _overlay_effect(
                    c,
                    path=own_path,
                    overrides=overrides,
                    matched=matched,
                    profile_name=profile_name,
                )
                for c in node.then_effects
            ),
            else_effects=tuple(
                _overlay_effect(
                    c,
                    path=own_path,
                    overrides=overrides,
                    matched=matched,
                    profile_name=profile_name,
                )
                for c in node.else_effects
            ),
        )
    elif isinstance(node, LoopDefinition):
        node = replace(
            node,
            body=tuple(
                _overlay_effect(
                    c,
                    path=own_path,
                    overrides=overrides,
                    matched=matched,
                    profile_name=profile_name,
                )
                for c in node.body
            ),
        )

    if disable:
        node = _disable_subtree(node)

    return node


def _disable_subtree(node: EffectDef) -> EffectDef:
    """Return *node* (and every descendant) rebuilt with ``enabled=False``."""
    node = replace(node, enabled=False)

    if isinstance(node, DynamicDefinition):
        return replace(
            node,
            effects=[_disable_subtree(c) for c in node.effects],
            finally_effects=[_disable_subtree(c) for c in node.finally_effects],
        )
    if isinstance(node, ReflectorDefinition):
        inner = cast(DynamicDefinition, _disable_subtree(node.inner))
        return replace(node, inner=inner)
    if isinstance(node, ConditionalDefinition):
        return replace(
            node,
            then_effects=tuple(_disable_subtree(c) for c in node.then_effects),
            else_effects=tuple(_disable_subtree(c) for c in node.else_effects),
        )
    if isinstance(node, LoopDefinition):
        return replace(node, body=tuple(_disable_subtree(c) for c in node.body))
    return node


def collect_effect_groups(node: EffectDef) -> set[str]:
    """Every ``group:`` name set on a tool/prompt effect anywhere under *node*.

    Does not descend into a ``use`` effect's child — that document isn't
    compiled yet when its parent is; its own ``group:`` fields are checked
    against the same known groups when it loads (see ``core.use``).
    """
    groups: set[str] = set()
    if isinstance(node, (ToolDefinition, PromptDefinition)):
        if node.group is not None:
            groups.add(node.group)
    elif isinstance(node, DynamicDefinition):
        for child in (*node.effects, *node.finally_effects):
            groups |= collect_effect_groups(child)
    elif isinstance(node, ReflectorDefinition):
        groups |= collect_effect_groups(node.inner)
    elif isinstance(node, ConditionalDefinition):
        for child in (*node.then_effects, *node.else_effects):
            groups |= collect_effect_groups(child)
    elif isinstance(node, LoopDefinition):
        for child in node.body:
            groups |= collect_effect_groups(child)
    return groups


def unknown_concurrency_group_errors(
    root: EffectDef, known_groups: frozenset[str], orch: Any = None
) -> list[str]:
    """One error per ``group:`` name under *root* that ``known_groups`` —
    ``runtime.concurrency_groups``'s own keys — doesn't define (#274)."""
    unknown = sorted(collect_effect_groups(root) - known_groups)
    if not unknown:
        return []
    known_desc = ", ".join(sorted(known_groups)) if known_groups else "(none configured)"
    return [
        Finding(
            f"group {name!r} is not defined in runtime.concurrency_groups — "
            f"known groups: {known_desc}.",
            "unknown-group",
            _first_step_of_group(orch, name) or "",
            key="group",
        )
        for name in unknown
    ]


def _first_step_of_group(container: Any, group: str, path: str = "") -> str | None:
    """Where the first step under *container* with this ``group:`` is."""
    if not isinstance(container, dict):
        return None
    for field in ("effects", "steps", "then", "else", "body", "finally"):
        children = container.get(field)
        for index, child in enumerate(children if isinstance(children, list) else ()):
            here = f"{path}{'.' if path else ''}{field}[{index}]"
            named = child.get("group") if isinstance(child, dict) else None
            if isinstance(named, str) and named.strip() == group:
                return here
            found = _first_step_of_group(child, group, here)
            if found is not None:
                return found
    return None


def _compile_effect(
    effect: dict[str, Any],
    *,
    scope_path: str,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> EffectDef:
    effect_type = (effect.get("type") or "").strip().lower()
    name = effect.get("name")

    if effect_type != "dynamic" and "finally" in effect:
        raise mistake(
            f"{effect_type or 'unknown'} effect at '{effect_path}': 'finally' is "
            "only allowed on a 'dynamic' effect or the document root.",
            "misplaced-key",
            key="finally",
        )

    if effect_type not in ("dynamic", "use") and "resume" in effect:
        raise mistake(
            f"{effect_type or 'unknown'} effect at '{effect_path}': 'resume' is "
            "only allowed on a 'dynamic' or 'use' effect.",
            "misplaced-key",
            key="resume",
        )

    if effect_type == "prompt":
        if name is None:
            raise mistake(
                f"Prompt effect at '{effect_path}' is missing required field 'name'.",
                "missing-key",
            )
        _validate_name(
            name=name,
            effect_type="prompt",
            scope_path=scope_path,
            effect_path=effect_path,
        )
        return _compile_prompt(effect, effect_path=effect_path, loop_names=loop_names)

    if effect_type == "dynamic":
        if name is None:
            raise mistake(
                f"Dynamic effect at '{effect_path}' is missing required field 'name'.",
                "missing-key",
            )
        valid_name = _validate_name(
            name=name,
            effect_type="dynamic",
            scope_path=scope_path,
            effect_path=effect_path,
        )
        resume = _resume_mode(effect, label="Dynamic", effect_path=effect_path)

        flow = _normalize_flow(effect.get("flow") or effect.get("strategy") or "chain")

        # Support both 'effects' (spec) and 'steps' (legacy)
        child_effects = effect.get("effects") or effect.get("steps") or []
        child_scope = _scope_child(scope_path, valid_name)
        dynamic_seen_names: dict[str, str] = {}
        compiled_children = _compile_effects_in_scope(
            effects=child_effects,
            scope_path=child_scope,
            container_path=f"{effect_path}.effects",
            loop_names=loop_names,
            seen_names=dynamic_seen_names,
        )

        # Cleanup effects — same scope as this dynamic's own children, so
        # they see state as it stands (e.g. a started server's pid). Shares
        # dynamic_seen_names with the body above so a finally effect reusing
        # a body effect's name is caught as a duplicate, not a silent
        # same-node overwrite at runtime.
        finally_raw = effect.get("finally") or []
        compiled_finally = (
            _compile_effects_in_scope(
                effects=finally_raw,
                scope_path=child_scope,
                container_path=f"{effect_path}.finally",
                loop_names=loop_names,
                seen_names=dynamic_seen_names,
            )
            if finally_raw
            else []
        )

        # Max parallel workers (only meaningful when flow="tree")
        max_concurrency_raw = effect.get("max_concurrency")
        max_concurrency: int | None = (
            int(max_concurrency_raw) if max_concurrency_raw is not None else None
        )

        stop_on_error = bool(effect.get("stop_on_error", False))

        dyn_on_error_raw = str(effect.get("on_error") or "fail").strip().lower()
        dyn_on_error: Literal["fail", "skip", "continue"] = (
            cast(Literal["fail", "skip", "continue"], dyn_on_error_raw)
            if dyn_on_error_raw in ("fail", "skip", "continue")
            else "fail"
        )

        labels_raw = effect.get("labels")
        labels = dict(labels_raw) if isinstance(labels_raw, dict) else None

        return DynamicDefinition(
            name=valid_name,
            effects=compiled_children,
            flow=flow,
            max_concurrency=max_concurrency,
            stop_on_error=stop_on_error,
            on_error=dyn_on_error,
            resume=resume,
            labels=labels,
            finally_effects=tuple(compiled_finally),
            label=_compile_effect_label(effect, effect_path=effect_path),
        )

    if effect_type in ("conditional", "if"):
        return _compile_conditional(
            effect, scope_path=scope_path, effect_path=effect_path, loop_names=loop_names
        )

    if effect_type == "loop":
        return _compile_loop(
            effect, scope_path=scope_path, effect_path=effect_path, loop_names=loop_names
        )

    if effect_type == "tool":
        if name is None:
            raise mistake(
                f"Tool effect at '{effect_path}' is missing required field 'name'.",
                "missing-key",
            )
        _validate_name(
            name=name,
            effect_type="tool",
            scope_path=scope_path,
            effect_path=effect_path,
        )
        return _compile_tool(
            effect, scope_path=scope_path, effect_path=effect_path, loop_names=loop_names
        )

    if effect_type == "use":
        if name is None:
            raise mistake(
                f"Use effect at '{effect_path}' is missing required field 'name'.",
                "missing-key",
            )
        _validate_name(
            name=name,
            effect_type="use",
            scope_path=scope_path,
            effect_path=effect_path,
        )
        return _compile_use(
            effect,
            scope_path=scope_path,
            effect_path=effect_path,
            loop_names=loop_names,
        )

    if effect_type == "yield":
        if name is None:
            raise mistake(
                f"Yield effect at '{effect_path}' is missing required field 'name'.",
                "missing-key",
            )
        _validate_name(
            name=name,
            effect_type="yield",
            scope_path=scope_path,
            effect_path=effect_path,
        )
        return _compile_yield(effect, effect_path=effect_path)

    if effect_type == "report":
        return _compile_report(
            effect, scope_path=scope_path, effect_path=effect_path, loop_names=loop_names
        )

    if effect_type == "reflector":
        if name is None:
            raise mistake(
                f"Reflector effect at '{effect_path}' is missing required field 'name'.",
                "missing-key",
            )
        valid_name = _validate_name(
            name=name,
            effect_type="reflector",
            scope_path=scope_path,
            effect_path=effect_path,
        )

        flow = _normalize_flow(effect.get("flow") or effect.get("strategy") or "chain")

        # Support both 'effects' (spec) and 'steps' (legacy)
        inner_effects = effect.get("effects") or effect.get("steps") or []
        inner_scope = _scope_child(scope_path, valid_name)
        compiled_inner = _compile_effects_in_scope(
            effects=inner_effects,
            scope_path=inner_scope,
            container_path=f"{effect_path}.effects",
            loop_names=loop_names,
        )

        inner_dynamic = DynamicDefinition(
            name="inner",
            effects=compiled_inner,
            flow=flow,
        )

        plan_from_step = effect.get("plan_from_step") or "propose_steps"
        for inner_effect in compiled_inner:
            if not (
                isinstance(inner_effect, PromptDefinition)
                and inner_effect.name == str(plan_from_step)
            ):
                continue
            file_fields = [
                *(["template"] if inner_effect.template_file is not None else []),
                *(
                    f"messages[{index}].content"
                    for index, message in enumerate(inner_effect.messages or ())
                    if message.file is not None
                ),
            ]
            if file_fields:
                raise mistake(
                    f"Reflector effect '{valid_name}' at '{effect_path}': its plan prompt "
                    f"'{inner_effect.name}' reads {file_fields[0]} from a file named in "
                    "state ('file: {from: ...}'), but a reflector builds its planning "
                    "prompt from the prompt's own text and would drop the file. Write the "
                    "text in the prompt, or name the file with 'file: <path>'.",
                    "prompt-file",
                )
        max_iterations = int(effect.get("max_iterations") or 1)
        generated_key = effect.get("generated_key") or "generated"
        stop_on_done = bool(effect.get("stop_on_done", True))

        prime_template = effect.get("prime_template")  # optional override
        if isinstance(prime_template, str):
            _check_templates(
                prime_template, effect_path=effect_path, field="prime_template"
            )
            placeholder_error = prime_template_str_format_error(prime_template)
            if placeholder_error is not None:
                raise mistake(
                    f"{effect_path}.prime_template: {placeholder_error}",
                    "template-syntax",
                    "prime_template",
                )
        # Support both 'max_effects' (spec) and 'max_steps' (legacy)
        max_effects = int(effect.get("max_effects") or effect.get("max_steps") or 8)
        max_repairs = effect.get("max_repairs")
        allow_tools = _compile_allow_tools(effect, label="Reflector", effect_path=effect_path)

        return ReflectorDefinition(
            name=valid_name,
            inner=inner_dynamic,
            plan_from_step=str(plan_from_step),
            max_iterations=max_iterations,
            generated_key=str(generated_key),
            stop_on_done=stop_on_done,
            prime_template=str(prime_template)
            if isinstance(prime_template, str)
            else REFLECTOR_PRIME_V1,
            max_effects=max_effects,
            max_repairs=DEFAULT_MAX_REPAIRS if max_repairs is None else int(max_repairs),
            allow_tools=allow_tools,
            label=_compile_effect_label(effect, effect_path=effect_path),
        )

    raise mistake(
        f"Unsupported effect type at '{effect_path}': {effect_type!r}",
        "unknown-type",
        "type",
    )


#: The keys each mode of a condition has to itself.
_CONDITION_KEYS: dict[ConditionMode, tuple[str, ...]] = {
    "model": ("template",),
    "cel": ("expr", "strict"),
    "decision": DECISION_KEYS,
}


def _check_condition_keys(
    raw: dict[str, Any], *, mode: ConditionMode, where: str, field: str
) -> None:
    """Refuse a decision's keys under another mode, and theirs under it
    (#1000). (``template`` beside ``mode: cel``, and ``expr`` beside
    ``mode: model``, have always been let through and ignored.)"""
    for owner, keys in _CONDITION_KEYS.items():
        if owner == mode or "decision" not in (owner, mode):
            continue
        for key in keys:
            if key in raw:
                raise mistake(
                    f"{where}: '{key}' belongs to mode '{owner}', not '{mode}'.",
                    "misplaced-key",
                    field,
                    key=key,
                )


def _compile_decision(
    raw: dict[str, Any],
    *,
    where: str,
    field: Literal["if", "while"],
    effect_path: str,
    loop_names: frozenset[str],
) -> DecisionDef:
    """A condition's ``mode: decision`` (#1000). *where* names the condition in
    an error; *field* is its key."""
    from ..plugins.systemone import normalize_questions

    for key in ("model", "question"):
        value = raw.get(key)
        if not isinstance(value, str) or not value.strip():
            raise mistake(
                f"{where}: mode 'decision' requires a '{key}' field.",
                "missing-key",
                field,
            )
    if raw.get("state") is None:
        raise mistake(
            f"{where}: mode 'decision' requires a 'state' field.", "missing-key", field
        )
    _check_templates(raw["question"], effect_path=effect_path, field=f"{field}.question")
    _check_param_secrets(
        {"state": raw["state"]}, label=where, provider=DECISION_PROVIDER, prefix=field
    )
    _check_param_leaves(
        raw["state"],
        owner="Conditional" if field == "if" else "Loop",
        effect_path=effect_path,
        field=f"{field}.state",
        loop_names=loop_names,
        allow_partials=False,
    )
    # YAML reads an unquoted `true:` as a boolean: the tool's own reading of
    # `criteria` takes it for the text the request carries.
    question = {"type": "noul", "instructions": raw["question"]}
    if raw.get("criteria") is not None:
        question["criteria"] = raw["criteria"]
    question = normalize_questions({QUESTION_ID: question})[QUESTION_ID]
    criteria = question.get("criteria") or None
    if criteria is not None and not (
        isinstance(criteria, dict)
        and set(criteria) <= {"true", "false"}
        and all(isinstance(value, str) for value in criteria.values())
    ):
        raise mistake(
            f"{where}: 'criteria' says what a yes and a no mean: 'true' and 'false', each a string.",
            "invalid-value",
            f"{field}.criteria",
        )
    _check_templates(criteria, effect_path=effect_path, field=f"{field}.criteria")
    threshold = raw.get("threshold")
    if threshold is None:
        threshold = DEFAULT_THRESHOLD
    elif (
        isinstance(threshold, bool)
        or not isinstance(threshold, (int, float))
        or not 0 <= threshold <= 1
    ):
        # The schema says so too, but `.nan` passes its range, and a `use`
        # with `validate: false` never meets it.
        raise mistake(
            f"{where}: 'threshold' is a number from 0 to 1.",
            "invalid-value",
            f"{field}.threshold",
        )
    return DecisionDef(
        model=raw["model"].strip(),
        question=raw["question"],
        state=raw["state"],
        criteria=criteria,
        threshold=float(threshold),
    )


def _compile_conditional(
    effect: dict[str, Any],
    *,
    scope_path: str,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> ConditionalDefinition:
    """Compile a conditional (if/then/else) effect."""
    name = effect.get("name")  # Optional for conditionals
    validated_name: str | None = None
    if name is not None:
        validated_name = _validate_name(
            name=name,
            effect_type="conditional",
            scope_path=scope_path,
            effect_path=effect_path,
        )

    # Parse the 'if' condition
    if_def = effect.get("if")
    if not isinstance(if_def, dict):
        raise mistake(
            f"Conditional at '{effect_path}' must have an 'if' field with "
            "condition definition.",
            "missing-key",
            "if",
        )

    mode = condition_mode(if_def)
    where = f"Conditional at '{effect_path}'"
    _check_condition_keys(if_def, mode=mode, where=where, field="if")
    decision: DecisionDef | None = None
    if mode == "decision":
        if "threshold" in effect:
            raise mistake(
                f"{where}: with mode 'decision', 'threshold' goes inside 'if', next to 'mode'.",
                "misplaced-key",
                key="threshold",
            )
        decision = _compile_decision(
            if_def, where=where, field="if", effect_path=effect_path, loop_names=loop_names
        )

    if mode == "model" and not if_def.get("template"):
        raise mistake(
            f"Conditional at '{effect_path}': mode 'model' requires a 'template' field.",
            "missing-key",
            "if",
        )
    if mode == "model":
        _check_templates(
            if_def.get("template"), effect_path=effect_path, field="if.template"
        )
    if mode == "cel" and not if_def.get("expr"):
        raise mistake(
            f"Conditional at '{effect_path}': mode 'cel' requires an 'expr' field.",
            "missing-key",
            "if",
        )
    if mode == "cel":
        expr = str(if_def.get("expr") or "")
        with in_field("if.expr"):
            validate_cel_expr(expr, effect_path=effect_path, extra_names=loop_names)
            validate_cel_syntax(
                expr, effect_path=effect_path, effect_name=validated_name
            )

    condition = ConditionDef(
        mode=mode,
        template=if_def.get("template") if mode == "model" else None,
        expr=if_def.get("expr") if mode == "cel" else None,
        strict=bool(if_def.get("strict")) if mode == "cel" else False,
        decision=decision,
    )

    # Parse 'then' branch (required)
    then_effects = effect.get("then") or []
    branch_scope = (
        _scope_child(scope_path, validated_name) if validated_name else scope_path
    )
    compiled_then = _compile_effects_in_scope(
        effects=then_effects,
        scope_path=branch_scope,
        container_path=f"{effect_path}.then",
        loop_names=loop_names,
    )

    # Parse 'else' branch (optional)
    else_effects = effect.get("else") or []
    compiled_else = _compile_effects_in_scope(
        effects=else_effects,
        scope_path=branch_scope,
        container_path=f"{effect_path}.else",
        loop_names=loop_names,
    )

    # Additional options
    threshold = float(effect.get("threshold") or 0.5)
    on_error_raw = str(effect.get("on_error") or "fail").strip().lower()
    on_error: Literal["fail", "continue", "skip"] = (
        cast(Literal["fail", "continue", "skip"], on_error_raw)
        if on_error_raw in ("fail", "continue", "skip")
        else "fail"
    )

    labels_raw = effect.get("labels")
    labels = dict(labels_raw) if isinstance(labels_raw, dict) else None

    return ConditionalDefinition(
        name=validated_name,
        condition=condition,
        then_effects=tuple(compiled_then),
        else_effects=tuple(compiled_else),
        threshold=threshold,
        on_error=on_error,
        labels=labels,
        label=_compile_effect_label(effect, effect_path=effect_path),
    )


def _compile_loop(
    effect: dict[str, Any],
    *,
    scope_path: str,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> LoopDefinition:
    """Compile a loop (while/each) effect."""
    name = effect.get("name")  # Optional for loops
    validated_name: str | None = None
    if name is not None:
        validated_name = _validate_name(
            name=name,
            effect_type="loop",
            scope_path=scope_path,
            effect_path=effect_path,
        )

    # Exactly one mode. With neither — say a misspelled `whlie:` — the loop
    # would run zero passes and still report a clean termination.
    modes = [key for key in ("while", "each") if key in effect]
    if len(modes) != 1:
        found = "both" if modes else "neither"
        raise mistake(
            f"Loop at '{effect_path}' must set exactly one of 'while' or 'each' "
            f"(found {found}).",
            "conflicting-keys",
        )
    if not isinstance(effect[modes[0]], dict):
        raise mistake(
            f"Loop at '{effect_path}': '{modes[0]}' must be a mapping.",
            "wrong-type",
            modes[0],
        )

    # This loop's own CEL-visible bindings, added to whatever an enclosing
    # loop already contributed, so a nested loop's body sees both — the
    # inner loop's `iter`/`as` shadow the outer's at runtime (see loop.py),
    # and both are legal `state.<key>` names for CEL at this nesting depth.
    body_loop_names = loop_names
    if "while" in effect or "each" in effect:
        body_loop_names = body_loop_names | {"iter"}
    each_as_name: str | None = None
    if "each" in effect:
        each_config = effect.get("each")
        if isinstance(each_config, dict):
            each_as_name = str(each_config.get("as") or "item")
            body_loop_names = body_loop_names | {each_as_name}

    # Parse body (required)
    body_effects = effect.get("body") or []
    body_scope = (
        _scope_child(scope_path, validated_name) if validated_name else scope_path
    )
    compiled_body = _compile_effects_in_scope(
        effects=body_effects,
        scope_path=body_scope,
        container_path=f"{effect_path}.body",
        loop_names=body_loop_names,
    )

    # Determine loop mode: while or each
    while_def = None
    each_def = None

    if "while" in effect:
        while_config = effect.get("while")
        if isinstance(while_config, dict):
            mode = condition_mode(while_config)
            where = f"Loop while at '{effect_path}'"
            _check_condition_keys(while_config, mode=mode, where=where, field="while")
            decision: DecisionDef | None = None
            if mode == "decision":
                decision = _compile_decision(
                    while_config,
                    where=where,
                    field="while",
                    effect_path=effect_path,
                    loop_names=body_loop_names,
                )
            if mode == "model" and not while_config.get("template"):
                raise mistake(
                    f"Loop while at '{effect_path}': mode 'model' requires a 'template' field.",
                    "missing-key",
                    "while",
                )
            if mode == "model":
                _check_templates(
                    while_config.get("template"),
                    effect_path=effect_path,
                    field="while.template",
                )
            if mode == "cel" and not while_config.get("expr"):
                raise mistake(
                    f"Loop while at '{effect_path}': mode 'cel' requires an 'expr' field.",
                    "missing-key",
                    "while",
                )
            if mode == "cel":
                while_expr = str(while_config.get("expr") or "")
                with in_field("while.expr"):
                    validate_cel_expr(
                        while_expr, effect_path=effect_path, extra_names=body_loop_names
                    )
                    validate_cel_syntax(
                        while_expr,
                        effect_path=effect_path,
                        effect_name=validated_name,
                        label="Loop while CEL expression",
                    )
            while_def = LoopWhileDef(
                mode=mode,
                template=while_config.get("template") if mode == "model" else None,
                expr=while_config.get("expr") if mode == "cel" else None,
                strict=bool(while_config.get("strict")) if mode == "cel" else False,
                decision=decision,
            )

    if "each" in effect:
        each_config = effect.get("each")
        if isinstance(each_config, dict):
            in_path = str(each_config.get("in") or "")
            with in_field("each.in"):
                validate_each_in_path(
                    in_path, effect_path=effect_path, loop_names=loop_names
                )
            each_def = LoopEachDef(
                in_path=in_path,
                as_name=each_as_name or "item",
                truncate=bool(each_config.get("truncate")),
            )

    # Iteration bounds. Unset means no cap — see LoopDefinition.max_iterations.
    max_iterations_raw = effect.get("max_iterations")
    max_iterations: int | None = (
        int(max_iterations_raw) if max_iterations_raw is not None else None
    )
    min_iterations = int(effect.get("min_iterations") or 0)

    # Error behavior
    on_error_raw = str(effect.get("on_error") or "fail").strip().lower()
    on_error: Literal["fail", "break", "continue"] = (
        cast(Literal["fail", "break", "continue"], on_error_raw)
        if on_error_raw in ("fail", "break", "continue")
        else "fail"
    )

    # Collection output: name of the body effect whose .value to aggregate
    collect_raw = effect.get("collect")
    collect: str | None = str(collect_raw).strip() if collect_raw is not None else None
    if collect and validated_name is None:
        raise mistake(
            f"Loop at '{effect_path}' sets 'collect: {collect}' but has no "
            "'name': collected values are written under the loop's own node, "
            "which an unnamed loop has none of. Give the loop a 'name' to fix "
            "this.",
            "missing-key",
            key="collect",
        )

    # Execution topology for each-loops
    flow = _normalize_flow(effect.get("flow") or "chain")

    # prime.<loop>.prev is only defined in chain flow (see LoopRuntime) — a
    # tree loop runs every pass in parallel, so there is no well-defined
    # previous pass to read. Checked against the raw body: a reference
    # several containers deep (an inner if/dynamic/loop) is just as wrong,
    # since the whole subtree runs inside the same parallel iteration.
    if (
        validated_name
        and flow == "tree"
        and each_def is not None
        and _tree_loop_prev_references(body_effects, validated_name)
    ):
        raise mistake(
            f"Loop '{validated_name}' at '{effect_path}': "
            f"'prime.{validated_name}.prev' is not defined in flow: tree — "
            "tree passes run in parallel, so there is no previous pass to "
            "read. Use flow: chain (the default) if the body needs the "
            "previous pass, or remove the reference.",
            "loop-reference",
        )

    # Max parallel workers (only meaningful when flow="tree")
    max_concurrency_raw = effect.get("max_concurrency")
    max_concurrency: int | None = (
        int(max_concurrency_raw) if max_concurrency_raw is not None else None
    )

    labels_raw = effect.get("labels")
    labels = dict(labels_raw) if isinstance(labels_raw, dict) else None

    return LoopDefinition(
        name=validated_name,
        body=tuple(compiled_body),
        while_def=while_def,
        each_def=each_def,
        max_iterations=max_iterations,
        min_iterations=min_iterations,
        on_error=on_error,
        collect=collect,
        labels=labels,
        flow=flow,
        max_concurrency=max_concurrency,
        label=_compile_effect_label(effect, effect_path=effect_path),
    )


def _check_param_leaves(
    value: Any,
    *,
    owner: str,
    effect_path: str,
    field: str,
    loop_names: frozenset[str],
    allow_partials: bool = True,
) -> None:
    """Walk a tool effect's ``params``, or a decision's ``state``, for malformed
    templates and bad ``{from:}`` roots. *owner* begins an error about a leaf.

    A leaf matching ``{from: <path>}`` (optionally with ``default:`` and
    ``as:``) is a by-reference param (#234): its path is checked against the
    same rooting rules as a ``use`` effect's own by-reference inputs, its
    ``as:`` against the supported formats (#566), and — since it never
    renders — is not also walked as a template. Every other leaf is checked
    exactly as :func:`_check_templates` checks ``params`` today.
    """
    ref = param_reference(value)
    if ref is not None:
        with in_field(f"{field}.from"):
            validate_reference_path(
                ref.path,
                label=f"{owner} '{field}'",
                effect_path=effect_path,
                loop_names=loop_names,
            )
        with in_field(f"{field}.as"):
            validate_reference_as(
                ref.as_format,
                label=f"{owner} '{field}'",
                effect_path=effect_path,
            )
        return
    if isinstance(value, str):
        reason = template_syntax_error(value, allow_partials=allow_partials)
        if reason is not None:
            raise mistake(
                f"{effect_path}.{field}: malformed Mustache template: {reason}",
                "template-syntax",
                field,
            )
    elif isinstance(value, dict):
        for key, item in value.items():
            _check_param_leaves(
                item,
                owner=owner,
                effect_path=effect_path,
                field=f"{field}.{key}",
                loop_names=loop_names,
                allow_partials=allow_partials,
            )
    elif isinstance(value, list):
        for index, item in enumerate(value):
            _check_param_leaves(
                item,
                owner=owner,
                effect_path=effect_path,
                field=f"{field}[{index}]",
                loop_names=loop_names,
                allow_partials=allow_partials,
            )


def _check_report_data_leaves(
    value: Any,
    *,
    name: str | None,
    effect_path: str,
    field: str,
    loop_names: frozenset[str],
) -> None:
    """Walk a report effect's ``data`` for malformed templates and bad
    ``{from:}`` roots -- the same rooting check ``params`` gets
    (:func:`_check_param_leaves`), but with a report's narrower ``{from:}``
    grammar (:func:`circuitry.core.report.report_data_reference`): no
    ``default:``/``as:``, since a report never fails the run on an
    unresolved path (#605).
    """
    label = f"Report effect '{name}'" if name else "Report effect"
    ref_path = report_data_reference(value)
    if ref_path is not None:
        with in_field(f"{field}.from"):
            validate_reference_path(
                ref_path,
                label=f"{label} data '{field}'",
                effect_path=effect_path,
                loop_names=loop_names,
            )
        return
    if isinstance(value, dict) and "from" in value:
        from_value = value["from"]
        if not isinstance(from_value, str):
            raise mistake(
                f"{effect_path}.{field}: a report's 'data' leaf's 'from' key "
                "must be a string path.",
                "wrong-type",
                f"{field}.from",
            )
        # A tool param's richer `{from:, default:, as:}` form, not a
        # report's narrower one (#605) -- `default:`/`as:` are silently
        # ignored by report_data_reference's exact-match check above, so
        # without this a leaf like this one would fall through to the
        # dict branch below and publish `{"from": ..., "default": ...}`
        # as a literal object, with no warning (#605).
        extra = ", ".join(sorted(str(k) for k in set(value) - {"from"}))
        raise mistake(
            f"{effect_path}.{field}: a report's 'data' leaf with a 'from' key "
            f"takes no other key ({extra}) -- {{from: <path>}} is the whole "
            "form; a report never fails on an unresolved path, so there is "
            "nothing for 'default'/'as' to do.",
            "misplaced-key",
            field,
        )
    if isinstance(value, str):
        reason = template_syntax_error(value, allow_partials=True)
        if reason is not None:
            raise mistake(
                f"{effect_path}.{field}: malformed Mustache template: {reason}",
                "template-syntax",
                field,
            )
    elif isinstance(value, dict):
        for key, item in value.items():
            _check_report_data_leaves(
                item,
                name=name,
                effect_path=effect_path,
                field=f"{field}.{key}",
                loop_names=loop_names,
            )
    elif isinstance(value, list):
        for index, item in enumerate(value):
            _check_report_data_leaves(
                item,
                name=name,
                effect_path=effect_path,
                field=f"{field}[{index}]",
                loop_names=loop_names,
            )


def _check_security_sensitive_param_leaf(value: Any, *, name: str, field: str) -> None:
    """Reject a ``{from: <path>}`` leaf anywhere inside a security-sensitive
    param (today: ``allowed_commands``) at compile time.

    Mirrors the runtime guard in ``core.tool._reject_templated_security_params``:
    only a document's literal, unrendered list of strings is ever honoured for
    a plugin's own allowlist, so a by-reference value — which can carry
    runtime or model-generated content — is caught here too, before the
    orchestration ever runs.
    """
    if param_reference(value) is not None:
        raise mistake(
            f"Tool effect '{name}' param '{field}': a by-reference '{{from: ...}}' "
            "value is not honoured for this security-sensitive setting; it must "
            "be a literal list of strings.",
            "invalid-params",
            field,
        )
    if isinstance(value, dict):
        for key, item in value.items():
            _check_security_sensitive_param_leaf(item, name=name, field=f"{field}.{key}")
    elif isinstance(value, list):
        for index, item in enumerate(value):
            _check_security_sensitive_param_leaf(item, name=name, field=f"{field}[{index}]")


def _untrusted_secret_error(where: str, name: str) -> str:
    return (
        f"{where} names secret {name!r}: only a document run by path may name a "
        "secret (a limited document, a library entry or a generated plan cannot)."
    )


def _check_runtime_env_secrets(runtime: Any) -> None:
    """A ``{secret: ...}`` in the document's own ``runtime.plugins.<name>.env``
    (#598): well-formed, and only in a trusted document."""
    for path, value in runtime_env_secret_paths(runtime):
        problem = secret_ref_error(value)
        if problem is not None:
            raise mistake(
                f"{path}: a secret reference {problem}.", "secret-reference", path
            )
        if not _current_document_trusted():
            raise mistake(
                _untrusted_secret_error(path, value["secret"]),
                "secret-not-allowed",
                path,
            )


def _check_param_secrets(
    params: dict[str, Any], *, label: str, provider: str, prefix: str = "params"
) -> None:
    """``{secret: ...}`` in a tool effect's params (#598): only as a value of
    an ``http`` effect's ``params.headers``, well-formed, and only in a
    trusted document.

    A header value with a ``secret`` key is a reference, well-formed or not;
    anywhere else only a mapping :func:`is_secret_ref` accepts is one, and
    any other mapping is literal data."""
    headers = params.get("headers") if provider == "http" else None
    allowed = (
        {id(value) for value in headers.values()} if isinstance(headers, dict) else set()
    )

    def walk(value: Any, field: str) -> None:
        if id(value) in allowed and has_secret_key(value):
            problem = secret_ref_error(value)
            if problem is not None:
                raise mistake(
                    f"{label}: {field}: a secret reference {problem}.",
                    "secret-reference",
                    field,
                )
            if not _current_document_trusted():
                raise mistake(
                    _untrusted_secret_error(label, value["secret"]),
                    "secret-not-allowed",
                    field,
                )
            return
        if is_secret_ref(value):
            raise mistake(
                f"{label}: {field} is a {{secret: ...}} value, which is allowed only "
                "as a value in an http effect's params.headers (or a subprocess "
                "tool's runtime.plugins.<name>.env).",
                "secret-reference",
                field,
            )
        if isinstance(value, dict):
            for key, item in value.items():
                walk(item, f"{field}.{key}")
        elif isinstance(value, list):
            for index, item in enumerate(value):
                walk(item, f"{field}[{index}]")

    walk(params, prefix)


def collect_named_secrets(node: EffectDef) -> set[str]:
    """Every secret an ``http`` effect's ``params.headers`` names anywhere
    under *node* (#598). Like :func:`collect_effect_groups`, a ``use``
    effect's child is not compiled yet, so it is not read."""
    names: set[str] = set()
    if isinstance(node, ToolDefinition):
        headers = node.params.get("headers")
        if node.provider.strip().lower() == "http" and isinstance(headers, dict):
            names |= {ref.name for value in headers.values() if (ref := secret_ref(value))}
    elif isinstance(node, DynamicDefinition):
        for child in (*node.effects, *node.finally_effects):
            names |= collect_named_secrets(child)
    elif isinstance(node, ReflectorDefinition):
        names |= collect_named_secrets(node.inner)
    elif isinstance(node, ConditionalDefinition):
        for child in (*node.then_effects, *node.else_effects):
            names |= collect_named_secrets(child)
    elif isinstance(node, LoopDefinition):
        for child in node.body:
            names |= collect_named_secrets(child)
    return names


def _check_cel_params(
    params: dict[str, Any],
    *,
    name: str,
    effect_path: str,
    has_params_json: bool,
    loop_names: frozenset[str],
) -> None:
    """A ``cel`` tool's literal params (#597): known keys only, and an
    expression that parses and reads only names in scope at this position,
    the same checks an ``if``'s ``mode: cel`` expression gets."""
    from ..plugins.cel import static_param_errors

    problems = static_param_errors(params, has_params_json=has_params_json)
    if problems:
        raise mistake(
            f"Tool effect '{name}' (cel) at '{effect_path}': " + "; ".join(problems),
            "invalid-params",
            "params",
        )
    expr = str(params["expr"])
    with in_field("params.expr"):
        validate_cel_expr(expr, effect_path=effect_path, extra_names=loop_names)
        validate_cel_syntax(expr, effect_path=effect_path, effect_name=name)


def _compile_tool(
    effect: dict[str, Any],
    *,
    scope_path: str,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> ToolDefinition:
    """Compile a tool effect."""
    name = effect.get("name")
    if not name:
        raise mistake(
            f"Tool effect at '{effect_path}' is missing 'name'.", "missing-key"
        )

    provider = effect.get("provider")
    if not isinstance(provider, str) or not provider.strip():
        raise mistake(
            f"Tool effect '{name}' at '{effect_path}' is missing required field 'provider'.",
            "missing-key",
        )

    params = effect.get("params") or {}
    if not isinstance(params, dict):
        params = {}

    params_json = effect.get("params_json")
    if params_json is not None and not isinstance(params_json, str):
        raise mistake(
            f"Tool effect '{name}' at '{effect_path}' has invalid 'params_json': "
            "expected a string (a Mustache template that renders to JSON).",
            "wrong-type",
            "params_json",
        )

    prompt = effect.get("prompt")
    if prompt is not None and not isinstance(prompt, str):
        prompt = None

    _check_templates(prompt, effect_path=effect_path, field="prompt", allow_partials=True)
    prompt_file: DispatchFileSource | None = None
    if provider.strip().lower() == "agent":
        prompt_file = _compile_agent_prompt_file(
            params, params_json, effect_path=effect_path, loop_names=loop_names
        )
        if prompt_file is not None:
            params = {key: value for key, value in params.items() if key != "prompt"}
        from ..plugins.agent import static_param_errors as agent_param_errors

        problems = agent_param_errors(params)
        if problems:
            raise mistake(
                f"Tool effect '{name}' (agent) at '{effect_path}': "
                + "; ".join(problems),
                "invalid-params",
                "params",
            )
    _check_param_secrets(
        params,
        label=f"Tool effect '{name}' at '{effect_path}'",
        provider=provider.strip().lower(),
    )
    if provider.strip().lower() == "cel":
        _check_cel_params(
            params,
            name=str(name),
            effect_path=effect_path,
            has_params_json=params_json is not None,
            loop_names=loop_names,
        )
    else:
        _check_param_leaves(
            params,
            owner=f"Tool effect '{name}' param",
            effect_path=effect_path,
            field="params",
            loop_names=loop_names,
        )
    if is_ask(provider):
        found = step_mistake(effect, name=str(name), effect_path=effect_path)
        if found is not None:
            raise found
    for sensitive_key in _SECURITY_SENSITIVE_PARAM_KEYS & params.keys():
        _check_security_sensitive_param_leaf(
            params[sensitive_key], name=str(name), field=f"params.{sensitive_key}"
        )
    _check_templates(
        params_json, effect_path=effect_path, field="params_json", allow_partials=True
    )

    model = effect.get("model")
    if model is not None and not isinstance(model, str):
        model = None

    if provider.strip().lower() == "http":
        from ..plugins.http import static_param_errors as http_param_errors

        problems = http_param_errors(
            params, params_json=params_json, trusted=_current_document_trusted()
        )
        if problems:
            raise mistake(
                f"Tool effect '{name}' (http) at '{effect_path}': "
                + "; ".join(problems),
                "invalid-params",
                "params",
            )

    # A network-tagged tool that can also write a local file (#604): only
    # a trusted document may, the same rule `http`'s `save_to` uses (#602).
    if provider.strip().lower() == "comfyui":
        from ..plugins.comfyui import static_param_errors as comfyui_param_errors

        problems = comfyui_param_errors(params, trusted=_current_document_trusted())
        if problems:
            raise mistake(
                f"Tool effect '{name}' (comfyui) at '{effect_path}': "
                + "; ".join(problems),
                "invalid-params",
                "params",
            )
    if provider.strip().lower() == "s3":
        from ..plugins.s3_tool import static_param_errors as s3_param_errors

        problems = s3_param_errors(params, trusted=_current_document_trusted())
        if problems:
            raise mistake(
                f"Tool effect '{name}' (s3) at '{effect_path}': " + "; ".join(problems),
                "invalid-params",
                "params",
            )

    if provider.strip().lower() == "sql":
        from ..plugins.sql import static_param_errors as sql_param_errors

        problems = sql_param_errors(
            params,
            has_params_json=params_json is not None,
            trusted=_current_document_trusted(),
        )
        if problems:
            raise mistake(
                f"Tool effect '{name}' (sql) at '{effect_path}': " + "; ".join(problems),
                "invalid-params",
                "params",
            )

    # The document's trust, whatever the provider: a profile may switch a
    # tool to `http`/`comfyui`/`s3` after this, and a limited document's
    # effect never saves a file that way (#602, #604).
    limited = not _current_document_trusted()
    confine_to: str | None = None
    if provider.strip().lower() == "systemone":
        from ..plugins.systemone import static_param_errors

        # Same rule as a prompt's `file: {from: ...}` (#578): a limited
        # document's `within` stays inside its project.
        # A limited document with no project is still limited: it reads no file.
        project = _current_confinement_root()
        if limited and project is not None:
            confine_to = str(project)

        # The effect-level `model:` is merged under params at dispatch.
        problems = static_param_errors(
            {**({"model": model} if model else {}), **params},
            has_params_json=params_json is not None,
            has_document_file=_current_document_dir() is not None,
            limited=limited,
            confine_to=confine_to,
        )
        if problems:
            raise mistake(
                f"Tool effect '{name}' (systemone) at '{effect_path}': "
                + "; ".join(problems),
                "invalid-params",
                "params",
            )

    timeout_ms = compile_timeout_ms(
        effect.get("timeout_ms"),
        effect_type="tool",
        name=str(name),
        effect_path=effect_path,
        loop_names=loop_names,
    )

    on_error_raw = str(effect.get("on_error") or "fail").strip().lower()
    on_error: Literal["fail", "skip", "continue"] = (
        cast(Literal["fail", "skip", "continue"], on_error_raw)
        if on_error_raw in ("fail", "skip", "continue")
        else "fail"
    )

    description = effect.get("description")
    if description is not None and not isinstance(description, str):
        description = None

    retries = _compile_retries(effect)
    expect = _compile_expect(
        effect, effect_type="tool", effect_path=effect_path, loop_names=loop_names
    )
    group_raw = effect.get("group")
    group = group_raw.strip() if isinstance(group_raw, str) and group_raw.strip() else None

    _ = scope_path  # used by caller for deterministic addressing context
    return ToolDefinition(
        name=name,
        provider=provider.strip(),
        params=params,
        params_json=params_json,
        prompt=prompt,
        model=model,
        timeout_ms=timeout_ms,
        on_error=on_error,
        description=description,
        retries=retries,
        expect=expect,
        group=group,
        limited=limited,
        confine_to=confine_to,
        prompt_file=prompt_file,
        label=_compile_effect_label(effect, effect_path=effect_path),
    )


def _compile_agent_prompt_file(
    params: dict[str, Any],
    params_json: str | None,
    *,
    effect_path: str,
    loop_names: frozenset[str],
) -> DispatchFileSource | None:
    """The ``agent`` tool's ``params.prompt: {file: {from: ...}, within: ...}`` (#591).

    Compiled like a prompt's ``template`` of that form (#578), under this
    document's trust. ``params_json`` never supplies the form nor replaces a
    prompt read from a file; a raw ``params_json`` that parses as JSON is
    checked for both here, and the rendered one again at dispatch.
    """
    from ..plugins.agent import reject_overlay_prompt

    prompt_raw = params.get("prompt")
    prompt_file = (
        _compile_dispatch_file(
            prompt_raw,
            field=f"{effect_path}.params.prompt",
            effect_path=effect_path,
            loop_names=loop_names,
        )
        if is_dispatch_file(prompt_raw)
        else None
    )
    if params_json is not None:
        try:
            overlay = json.loads(params_json)
        except ValueError:
            overlay = None
        if isinstance(overlay, dict):
            try:
                reject_overlay_prompt(overlay, prompt_from_file=prompt_file is not None)
            except ValueError as exc:
                raise mistake(
                    f"{effect_path}: {exc}", "invalid-params", "params_json"
                ) from exc
    return prompt_file


def _compile_use(
    effect: dict[str, Any],
    *,
    scope_path: str,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> UseDefinition:
    """Compile a use (sub-orchestration) effect."""
    import warnings

    name = effect.get("name")
    if not name:
        raise mistake(
            f"Use effect at '{effect_path}' is missing 'name'.", "missing-key"
        )
    resume = _resume_mode(effect, label="Use", effect_path=effect_path)

    ref = effect.get("ref")
    path = effect.get("path")
    orchestration = effect.get("orchestration")
    inline = effect.get("inline")

    has_ref = isinstance(ref, str) and ref.strip()
    has_path = isinstance(path, str) and path.strip()
    has_orch = isinstance(orchestration, str) and orchestration.strip()
    has_inline = isinstance(inline, str) and inline.strip()

    set_fields = [
        f for f, present in (
            ("ref", has_ref),
            ("path", has_path),
            ("orchestration", has_orch),
            ("inline", has_inline),
        ) if present
    ]

    if not set_fields:
        raise mistake(
            f"Use effect '{name}' at '{effect_path}' requires exactly one of "
            "'ref' (curation library lookup), 'path' (filesystem), "
            "'orchestration' (deprecated), or 'inline' (Mustache template yielding YAML).",
            "missing-key",
        )
    if len(set_fields) > 1:
        raise mistake(
            f"Use effect '{name}' at '{effect_path}' has multiple reference fields set "
            f"({', '.join(set_fields)}). Specify exactly one of ref/path/orchestration/inline.",
            "conflicting-keys",
        )

    if has_orch:
        warnings.warn(
            f"Use effect '{name}': the 'orchestration' field is deprecated. "
            "Use 'ref' for curation library lookup (e.g. 'utilities/critique') "
            "or 'path' for filesystem paths.",
            DeprecationWarning,
            stacklevel=2,
        )

    inputs = effect.get("inputs") or None
    if inputs is not None and not isinstance(inputs, dict):
        inputs = None

    _check_templates(inline, effect_path=effect_path, field="inline", allow_partials=True)
    for input_name, value in (inputs or {}).items():
        # Only string inputs render; a `{from: <path>}` reference does not.
        if isinstance(value, str):
            _check_templates(
                value,
                effect_path=effect_path,
                field=f"inputs.{input_name}",
                allow_partials=True,
            )

    # By-reference inputs (`name: {from: <path>}`) pass the resolved value
    # itself; their paths follow the same rooting rules as `each.in`, plus the
    # bindings of enclosing loops, so a bad root fails at `cof check` time.
    for input_name, value in (inputs or {}).items():
        label = f"Use effect '{name}' input '{input_name}'"
        if reference_with_default_mistake(value):
            raise mistake(
                f"{label} at '{effect_path}': a use input's reference is "
                "{from: <path>}, optionally with 'as'; it takes no 'default' -- "
                "a path that resolves to nothing passes null, and fails the use "
                "when the child's interface marks the input 'required'.",
                "misplaced-key",
                f"inputs.{input_name}",
                key="default",
            )
        from_path = reference_path(value)
        if from_path is not None:
            with in_field(f"inputs.{input_name}.from"):
                validate_reference_path(
                    from_path,
                    label=label,
                    effect_path=effect_path,
                    loop_names=loop_names,
                )
            with in_field(f"inputs.{input_name}.as"):
                validate_reference_as(
                    reference_as(value),
                    label=label,
                    effect_path=effect_path,
                )

    # Canonical form is `name: {path: ...}`; the bare-string shorthand
    # `name: prime.x.value` normalizes to the same thing (see core.outputs).
    outputs = normalize_outputs(
        effect.get("outputs") or None, context=f"Use effect '{name}'"
    ) or None

    validate_flag = bool(effect.get("validate", True))

    on_error_raw = str(effect.get("on_error") or "fail").strip().lower()
    on_error: Literal["fail", "skip", "continue"] = (
        cast(Literal["fail", "skip", "continue"], on_error_raw)
        if on_error_raw in ("fail", "skip", "continue")
        else "fail"
    )

    description = effect.get("description")
    if description is not None and not isinstance(description, str):
        description = None

    retries = _compile_retries(effect)
    expect = _compile_expect(
        effect, effect_type="use", effect_path=effect_path, loop_names=loop_names
    )
    allow_tools = _compile_allow_tools(effect, label="Use", effect_path=effect_path)

    _ = scope_path
    return UseDefinition(
        name=name,
        ref=ref.strip() if has_ref else None,
        path=path.strip() if has_path else None,
        orchestration=orchestration.strip() if has_orch else None,
        inline=inline.strip() if has_inline else None,
        inputs=inputs,
        outputs=outputs,
        validate=validate_flag,
        on_error=on_error,
        description=description,
        resume=resume,
        retries=retries,
        expect=expect,
        parent_trusted=_current_document_trusted(),
        allow_tools=allow_tools,
        label=_compile_effect_label(effect, effect_path=effect_path),
    )


def _compile_yield(effect: dict[str, Any], *, effect_path: str) -> YieldDefinition:
    """Compile a ``yield`` effect — a prompt as a value, no model call (#396)."""
    name = effect.get("name")
    if not name:
        raise mistake("Yield effect is missing 'name'.", "missing-key")

    forbidden = [key for key in _YIELD_FORBIDDEN_KEYS if key in effect]
    if forbidden:
        raise mistake(
            f"Yield effect '{name}' does not accept "
            f"{', '.join(repr(k) for k in forbidden)} — a yield effect never "
            "calls a model.",
            "misplaced-key",
            key=forbidden[0],
        )

    template_raw = effect.get("template")
    if template_raw is None:
        raise mistake(f"Yield effect '{name}' must have 'template'.", "missing-key")
    template = resolve_text_or_file(
        template_raw,
        field=f"{effect_path}.template",
        document_dir=_current_document_dir(),
        confinement_root=_current_confinement_root(),
        file_cache=_current_file_cache(),
    )
    if not template.strip():
        raise mistake(
            f"Yield effect '{name}': 'template' must not be empty.",
            "invalid-value",
            "template",
        )
    _check_templates(template, effect_path=effect_path, field="template", allow_partials=True)

    inputs = effect.get("inputs")
    if inputs is not None and not isinstance(inputs, dict):
        inputs = None

    on_error_raw = str(effect.get("on_error") or "fail").strip().lower()
    on_error: Literal["fail", "skip", "continue"] = (
        cast(Literal["fail", "skip", "continue"], on_error_raw)
        if on_error_raw in ("fail", "skip", "continue")
        else "fail"
    )

    description = effect.get("description")
    if description is not None and not isinstance(description, str):
        description = None

    return YieldDefinition(
        name=name,
        template=template,
        inputs=inputs,
        on_error=on_error,
        description=description,
        label=_compile_effect_label(effect, effect_path=effect_path),
    )


def _compile_report(
    effect: dict[str, Any],
    *,
    scope_path: str,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> ReportDefinition:
    """Compile a ``report`` effect -- tells watchers what the run is doing,
    with no effect of its own on the run (#605)."""
    name = effect.get("name")
    valid_name: str | None = None
    if name is not None:
        valid_name = _validate_name(
            name=name,
            effect_type="report",
            scope_path=scope_path,
            effect_path=effect_path,
        )

    message = effect.get("message")
    if not isinstance(message, str) or not message.strip():
        raise mistake(
            f"Report effect at '{effect_path}' must have a non-empty 'message'.",
            "missing-key",
            "message",
        )
    _check_templates(message, effect_path=effect_path, field="message", allow_partials=True)

    level_raw = effect.get("level", "info")
    level = str(level_raw).strip().lower()
    if level not in ("info", "warning"):
        raise mistake(
            f"Report effect at '{effect_path}' has invalid 'level' {level_raw!r} "
            "-- expected 'info' or 'warning'.",
            "invalid-value",
            "level",
        )

    data_raw = effect.get("data")
    data: dict[str, Any] | None = None
    if data_raw is not None:
        if not isinstance(data_raw, dict):
            raise mistake(
                f"Report effect at '{effect_path}': 'data' must be an object.",
                "wrong-type",
                "data",
            )
        _check_report_data_leaves(
            data_raw,
            name=valid_name,
            effect_path=effect_path,
            field="data",
            loop_names=loop_names,
        )
        data = data_raw

    description = effect.get("description")
    if description is not None and not isinstance(description, str):
        description = None

    return ReportDefinition(
        message=message,
        name=valid_name,
        data=data,
        level=cast(Literal["info", "warning"], level),
        description=description,
    )


def _compile_dispatch_file(
    value: dict[str, Any],
    *,
    field: str,
    effect_path: str,
    loop_names: frozenset[str],
) -> DispatchFileSource:
    """A prompt's ``file: {from: ...}`` source (#578), under this document's trust."""
    try:
        return compile_dispatch_file(
            value,
            field=field,
            effect_path=effect_path,
            loop_names=loop_names,
            document_dir=_current_document_dir(),
            confinement_root=_current_confinement_root(),
            trusted=_current_document_trusted(),
        )
    except PromptFileError as exc:
        raise ValueError(*exc.args) from exc


def _compile_prompt(
    effect: dict[str, Any],
    *,
    effect_path: str,
    loop_names: frozenset[str] = frozenset(),
) -> PromptDefinition:
    """Compile a prompt effect with full spec support."""
    name = effect.get("name")
    if not name:
        raise mistake("Prompt effect is missing 'name'.", "missing-key")

    # Prompt type (read early — affects input form requirements)
    prompt_type_raw = str(effect.get("prompt_type") or "text").strip().lower()

    if prompt_type_raw == "image":
        raise mistake(
            f"Prompt '{name}': prompt_type 'image' is no longer supported. "
            "Use a tool effect with provider: comfyui instead. "
            "See the orchestration reference for migration instructions.",
            "invalid-value",
            "prompt_type",
        )

    # Primary input form: template or messages
    template_raw = effect.get("template")
    template_file: DispatchFileSource | None = None
    template: str | None
    if is_dispatch_file(template_raw):
        template_file = _compile_dispatch_file(
            template_raw, field=f"{effect_path}.template", effect_path=effect_path, loop_names=loop_names
        )
        template = None
    else:
        template = (
            resolve_text_or_file(
                template_raw,
                field=f"{effect_path}.template",
                document_dir=_current_document_dir(),
                confinement_root=_current_confinement_root(),
                file_cache=_current_file_cache(),
            )
            if template_raw is not None
            else None
        )
    messages_raw = effect.get("messages")

    messages = None
    if messages_raw and isinstance(messages_raw, list):
        compiled_messages: list[MessageDef] = []
        for index, m in enumerate(messages_raw):
            if not isinstance(m, dict):
                continue
            content_raw = m.get("content", "")
            content_field = f"{effect_path}.messages[{index}].content"
            if is_dispatch_file(content_raw):
                compiled_messages.append(
                    MessageDef(
                        role=m.get("role", "user"),
                        content="",
                        file=_compile_dispatch_file(
                            content_raw,
                            field=content_field,
                            effect_path=effect_path,
                            loop_names=loop_names,
                        ),
                    )
                )
                continue
            compiled_messages.append(
                MessageDef(
                    role=m.get("role", "user"),
                    content=resolve_text_or_file(
                        content_raw,
                        field=content_field,
                        document_dir=_current_document_dir(),
                        confinement_root=_current_confinement_root(),
                        file_cache=_current_file_cache(),
                    ),
                )
            )
        messages = tuple(compiled_messages)

    if not template and template_file is None and not messages:
        raise mistake(
            f"Prompt '{name}' must have 'template' or 'messages'.", "missing-key"
        )
    _check_templates(template, effect_path=effect_path, field="template", allow_partials=True)
    for index, message in enumerate(messages or ()):
        if message.file is not None:
            continue
        _check_templates(
            message.content,
            effect_path=effect_path,
            field=f"messages[{index}].content",
            allow_partials=True,
        )
    if prompt_type_raw not in (
        "text",
        "json",
        "boolean",
        "tool",
        "number",
        "array",
        "object",
    ):
        prompt_type_raw = "text"
    prompt_type: PromptType = cast(PromptType, prompt_type_raw)

    # Schema for validation
    schema = effect.get("schema")
    if schema is not None and not isinstance(schema, dict):
        schema = None

    if prompt_type in ("json", "object", "array") and schema is None:
        raise mistake(
            f"Prompt '{name}': prompt_type '{prompt_type}' requires a 'schema' field.",
            "missing-key",
        )

    if schema is not None:
        from .schema_corners import schema_well_formedness_error

        malformed = schema_well_formedness_error(schema)
        if malformed is not None:
            raise mistake(
                f"Prompt '{name}': schema is not a valid JSON Schema: {malformed}",
                "invalid-schema",
                "schema",
            )

    # Model configuration
    model = effect.get("model")
    provider = effect.get("provider")
    provider_fallbacks = effect.get("provider_fallbacks")
    if provider_fallbacks and not isinstance(provider_fallbacks, list):
        provider_fallbacks = None

    # Execution parameters
    params = effect.get("params")
    if params is not None and not isinstance(params, dict):
        params = None

    timeout_ms = compile_timeout_ms(
        effect.get("timeout_ms"),
        effect_type="prompt",
        name=str(name),
        effect_path=effect_path,
        loop_names=loop_names,
    )

    deterministic = bool(effect.get("deterministic", False))

    # Prompt-local inputs
    inputs = effect.get("inputs")
    if inputs is not None and not isinstance(inputs, dict):
        inputs = None

    from ..plugins.capabilities import prompt_capabilities

    # Assets
    assets_raw = effect.get("assets")
    assets = None
    if assets_raw and isinstance(assets_raw, list):
        assets = tuple(
            AssetRefDef(
                kind=a.get("kind", ""),
                ref=a.get("ref", ""),
            )
            for a in assets_raw
            if isinstance(a, dict)
        )
        for index, asset in enumerate(assets):
            _check_templates(asset.ref, effect_path=effect_path, field=f"assets[{index}].ref")

    # Retries
    retries_raw = effect.get("retries")
    retries = None
    if retries_raw and isinstance(retries_raw, dict):
        retries = RetryPolicyDef(
            max_attempts=int(retries_raw.get("max_attempts") or 1),
            backoff_ms=_retry_backoff_ms(retries_raw),
        )

    # Error behavior
    on_error_raw = str(effect.get("on_error") or "fail").strip().lower()
    on_error: Literal["fail", "skip", "continue"] = (
        cast(Literal["fail", "skip", "continue"], on_error_raw)
        if on_error_raw in ("fail", "skip", "continue")
        else "fail"
    )

    # Description
    description = effect.get("description")
    if description is not None and not isinstance(description, str):
        description = None

    group_raw = effect.get("group")
    group = group_raw.strip() if isinstance(group_raw, str) and group_raw.strip() else None

    # split: the size trigger's per-effect overlay (#672). cof check's own
    # schema already enforces the block's shape; this just reads it through.
    split_raw = effect.get("split")
    split_def: SplitDef | None = None
    if isinstance(split_raw, dict):
        merge_def: SplitMergeDef | None = None
        merge_raw = split_raw.get("merge")
        if isinstance(merge_raw, dict) and isinstance(merge_raw.get("template"), str):
            merge_def = SplitMergeDef(template=merge_raw["template"])
        enabled_raw = split_raw.get("enabled")
        budget_raw = split_raw.get("budget_tokens")
        max_parts_raw = split_raw.get("max_parts")
        split_def = SplitDef(
            enabled=enabled_raw if isinstance(enabled_raw, bool) else None,
            budget_tokens=(
                int(budget_raw)
                if isinstance(budget_raw, (int, float)) and not isinstance(budget_raw, bool)
                else None
            ),
            max_parts=(
                int(max_parts_raw)
                if isinstance(max_parts_raw, (int, float)) and not isinstance(max_parts_raw, bool)
                else None
            ),
            separator=(
                split_raw.get("separator")
                if isinstance(split_raw.get("separator"), str)
                else None
            ),
            merge=merge_def,
        )

    return PromptDefinition(
        name=name,
        template=template,
        template_file=template_file,
        messages=messages,
        prompt_type=prompt_type,
        schema=schema,
        model=model,
        provider=provider,
        provider_fallbacks=tuple(provider_fallbacks) if provider_fallbacks else None,
        params=params,
        timeout_ms=timeout_ms,
        deterministic=deterministic,
        inputs=inputs,
        assets=assets,
        needs=prompt_capabilities(effect),
        retries=retries,
        on_error=on_error,
        description=description,
        group=group,
        split=split_def,
        label=_compile_effect_label(effect, effect_path=effect_path),
    )
