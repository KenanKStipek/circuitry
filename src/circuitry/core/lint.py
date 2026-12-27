"""Advisory lint: things that parse fine but that the language no longer teaches.

Circuitry's parser is deliberately forgiving — every historical spelling still
compiles and runs, and nothing here ever turns a valid document invalid. What
this module does is name the drift, so authors (and the models trained on
authored orchestrations) converge on one spelling per construct:

* deprecated effect-type aliases (``conditional`` → ``if``)
* deprecated flow aliases (``cot``/``chain_of_thought`` → ``chain``, and the
  ``tot``/``tree_of_thought`` → ``tree`` pair)
* effects named after an effect *type* (``use``, ``loop``, ``if``, ``dynamic``)
  — generic names read as structure rather than intent, and duplicates of them
  collide in sibling scope
* tool ``params.args`` entries YAML read as a number, boolean or null —
  the tool receives ``str()`` of that value, not the text the author wrote
* loop-body references that do not mean what they look like: a fixed
  ``iter_<N>`` path (stale data, not an error), ``prime.<loop>.last`` (written
  only when the loop completes, so inside the body it is the previous full
  run's data at best) and ``prime.<loop>.<step>`` (never resolves) — each
  flagged whether written as a direct ``prime.`` path or as the dotted
  ``{{> <loop>.<step>}}`` partial-reference form, since the latter resolves
  through the very same state and fails the very same silent way — all of
  which have the same fix — the canonical within-iteration form
  ``{{prime.<step>.value}}``

Warnings surface through ``cof validate`` / ``cof check`` and the MCP
``validate_orchestration`` tool. Exit codes are unaffected.
"""

from __future__ import annotations

import re
from collections.abc import Mapping, Sequence
from typing import Any, NamedTuple

from .finding import Finding, Replace

__all__ = [
    "CANONICAL_EFFECT_TYPES",
    "DEPRECATED_EFFECT_TYPE_ALIASES",
    "DEPRECATED_FLOW_ALIASES",
    "TYPE_KEYWORDS",
    "lint_orchestration",
    "splitting_merge_warnings",
]

#: Effect types as the docs, rules, and examples spell them.
CANONICAL_EFFECT_TYPES = frozenset(
    {"prompt", "dynamic", "if", "loop", "reflector", "tool", "use", "yield", "report"}
)

#: Still parsed, no longer taught. alias -> canonical.
DEPRECATED_EFFECT_TYPE_ALIASES = {"conditional": "if"}

#: Still parsed, no longer taught. alias -> canonical.
DEPRECATED_FLOW_ALIASES = {
    "chain_of_thought": "chain",
    "cot": "chain",
    "tree_of_thought": "tree",
    "tot": "tree",
}

#: Words that name a *kind* of effect rather than a job. Poor effect names.
TYPE_KEYWORDS = CANONICAL_EFFECT_TYPES | set(DEPRECATED_EFFECT_TYPE_ALIASES)

#: Keys whose value is a list of child effects, in walk order.
_CHILD_KEYS = ("effects", "then", "else", "body", "finally")

#: A fixed-iteration path segment: ``prime.rank.iter_0.score.value``.
_ITER_SEGMENT = re.compile(r"\biter_\d+\b")


class _LoopScope(NamedTuple):
    """A loop whose iteration is in progress at the point being linted."""

    name: str | None
    body_names: frozenset[str]


def lint_orchestration(orch: Any) -> list[str]:
    """Return advisory warnings for an orchestration document.

    Never raises: a malformed document is the schema validator's problem, and
    lint just declines to say anything about the parts it cannot read.
    """
    warnings: list[str] = []
    if not isinstance(orch, Mapping):
        return warnings

    _check_flow(orch.get("flow"), where="top level", warnings=warnings)

    effects = orch.get("effects")
    if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
        effects = orch.get("steps")
    _walk(effects, path="effects", warnings=warnings, loops=())
    _walk(orch.get("finally"), path="finally", warnings=warnings, loops=())

    return warnings


def _walk(
    effects: Any,
    *,
    path: str,
    warnings: list[str],
    loops: tuple[_LoopScope, ...],
) -> None:
    if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
        return
    for index, effect in enumerate(effects):
        if not isinstance(effect, Mapping):
            continue
        here = f"{path}[{index}]"

        # A loop's own `while` / `each` blocks are evaluated once per pass, so
        # they live in the loop's own iteration scope alongside its body.
        inner = (*loops, _loop_scope(effect)) if _is_loop(effect) else loops

        _check_effect(effect, where=here, warnings=warnings, loops=inner)
        for key in _CHILD_KEYS:
            _walk(effect.get(key), path=f"{here}.{key}", warnings=warnings, loops=inner)


def splitting_merge_warnings(orch: Any, runtime: Mapping[str, Any] | None) -> list[str]:
    """Warn when a prompt's output type needs ``split.merge.template`` but
    has none, and splitting could actually fire for it (#672): either the
    resolved runtime enables the size trigger, or the prompt carries its
    own ``split.budget_tokens`` (which splits even with the runtime switch
    off — :func:`circuitry.core.decompose._resolve_split_budget`'s own
    precedence). A prompt that opts itself out with ``split.enabled:
    false`` is never warned about, either way.

    Runtime-aware, unlike the rest of this module: needs the *resolved*
    ``runtime.complexity.splitting.enabled``, not just the document's own
    text, so it is checked separately from :func:`lint_orchestration` by a
    caller that has already merged config and orchestration runtime
    (``cli.runtime_shim.validate``).
    """
    from ..cli.complexity_config import resolve_complexity_settings

    try:
        settings = resolve_complexity_settings(runtime)
    except Exception:
        return []
    if not isinstance(orch, Mapping):
        return []
    runtime_enabled = settings.splitting.enabled

    warnings: list[str] = []

    def _walk_prompts(effects: Any, *, path: str) -> None:
        if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
            return
        for index, effect in enumerate(effects):
            if not isinstance(effect, Mapping):
                continue
            here = f"{path}[{index}]"
            if str(effect.get("type") or "").strip().lower() == "prompt":
                _check_prompt_needs_merge_template(
                    effect, where=here, warnings=warnings, runtime_enabled=runtime_enabled
                )
            for key in _CHILD_KEYS:
                _walk_prompts(effect.get(key), path=f"{here}.{key}")

    effects = orch.get("effects")
    if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
        effects = orch.get("steps")
    _walk_prompts(effects, path="effects")
    _walk_prompts(orch.get("finally"), path="finally")
    return warnings


def _check_prompt_needs_merge_template(
    effect: Mapping[str, Any], *, where: str, warnings: list[str], runtime_enabled: bool
) -> None:
    split = effect.get("split")
    split_enabled = split.get("enabled") if isinstance(split, Mapping) else None
    if split_enabled is False:
        return
    own_budget = isinstance(split, Mapping) and split.get("budget_tokens") is not None
    if not runtime_enabled and not own_budget:
        return

    prompt_type = str(effect.get("prompt_type") or "text").strip().lower()
    schema = effect.get("schema")
    native = prompt_type in ("text", "array") or (
        prompt_type == "json" and isinstance(schema, Mapping) and schema.get("type") == "array"
    )
    if native:
        return
    merge = split.get("merge") if isinstance(split, Mapping) else None
    template = merge.get("template") if isinstance(merge, Mapping) else None
    if isinstance(template, str) and template.strip():
        return
    name = effect.get("name")
    label = f"{where} ('{name}')" if isinstance(name, str) and name else where
    reason = (
        "runtime.complexity.splitting is enabled"
        if runtime_enabled
        else "this prompt's own split.budget_tokens splits it"
    )
    warnings.append(
        Finding(
            f"{label}: {reason} and prompt_type "
            f"'{prompt_type}' has no split.merge.template — a split over budget will "
            "record no_merge and run as-is (or fail under on_failure: fail).",
            "missing-merge-template",
            where,
        )
    )


def _path(where: str) -> str:
    return "" if where == "top level" else where


def _is_loop(effect: Mapping[str, Any]) -> bool:
    raw_type = effect.get("type")
    return isinstance(raw_type, str) and raw_type.strip().lower() == "loop"


def _loop_scope(effect: Mapping[str, Any]) -> _LoopScope:
    body = effect.get("body")
    names: set[str] = set()
    if isinstance(body, Sequence) and not isinstance(body, (str, bytes)):
        for child in body:
            if isinstance(child, Mapping):
                child_name = child.get("name")
                if isinstance(child_name, str) and child_name:
                    names.add(child_name)
    name = effect.get("name")
    return _LoopScope(
        name=name if isinstance(name, str) and name else None,
        body_names=frozenset(names),
    )


def _reference_strings(effect: Mapping[str, Any]) -> list[str]:
    """Every string an effect renders or evaluates, minus its child effects.

    Templates, message contents, tool params, CEL expressions, `use` inputs —
    they are all just strings carrying state paths, and none of them can be
    told apart usefully here. Child effect lists are excluded because the walk
    visits those in their own right (and under their own loop scope).
    """
    found: list[str] = []

    def _collect(value: Any) -> None:
        if isinstance(value, str):
            found.append(value)
        elif isinstance(value, Mapping):
            for sub in value.values():
                _collect(sub)
        elif isinstance(value, Sequence) and not isinstance(value, (str, bytes)):
            for sub in value:
                _collect(sub)

    for key, value in effect.items():
        if key in _CHILD_KEYS:
            continue
        _collect(value)
    return found


def _loop_reference_warning(
    *,
    where: str,
    scope: _LoopScope,
    segment: str,
    tag: str,
    syntax: str,
) -> str | None:
    """The warning for one loop-qualified *segment* a reference named,
    whichever of the two syntaxes it was written in -- *tag* is that
    literal text, quoted back at the author; *syntax* (``"prime"`` or
    ``"partial"``) picks the matching spelling for the suggested fix, since
    ``{{prime.<step>.value}}`` and ``{{> <step>}}`` read the same state.
    """
    if syntax == "prime":
        generic_current_pass = "{{prime.<step>.value}}"
        concrete_current_pass = f"{{{{prime.{segment}.value}}}}"
        last_fix = f"prime.{scope.name}.last.<step>.value"
        collected_fix = f"prime.{scope.name}.collected.value"
    else:
        generic_current_pass = "{{> <step>}}"
        concrete_current_pass = f"{{{{> {segment}}}}}"
        last_fix = f"{{{{> {scope.name}.last.<step>}}}}"
        collected_fix = f"{{{{> {scope.name}.collected}}}}"

    if _ITER_SEGMENT.fullmatch(segment):
        return (
            f"{where}: '{tag}' names a fixed pass of the loop it sits "
            f"inside. It does not fail — it resolves to pass "
            f"{segment.removeprefix('iter_')}'s output in every iteration, "
            f"so every later pass reads stale data. Use "
            f"'{generic_current_pass}' for the current pass; iter_<N> is "
            f"only meaningful outside the loop."
        )
    if segment == "last":
        return (
            f"{where}: '{tag}' inside the loop it names resolves to the "
            f"previous pass at best — 'last' is written when the loop "
            f"completes. Use '{generic_current_pass}' for the current "
            f"pass; '{last_fix}' is only meaningful after the loop."
        )
    if segment in scope.body_names:
        return (
            f"{where}: '{tag}' never resolves — 'prime.{scope.name}' is "
            f"the loop's own node (iter_<N>, last, collected, meta), not a "
            f"scope its body steps live in. Use '{concrete_current_pass}' "
            f"for the current pass, or '{collected_fix}' after the loop."
        )
    return None


def _check_loop_references(
    effect: Mapping[str, Any],
    *,
    where: str,
    warnings: list[str],
    loops: tuple[_LoopScope, ...],
) -> None:
    """Flag the loop-body reference forms that silently do the wrong thing,
    in either spelling: a direct ``prime.<loop>.<segment>`` path, or the
    dotted ``{{> <loop>.<segment>}}`` partial-reference form (#405) --
    ``_resolve_effect_text`` reads the very same ``prime.<loop>.<segment>.
    value`` for a ``{{> <loop>.<segment>}}`` tag that a direct reference
    would, so it fails exactly the same silent way.

    ``iter_<N>`` is the dangerous one: inside the body of the very loop it
    names it does not fail, it resolves to whichever pass ``N`` names —
    iteration 0's output, read during iteration 3. An empty render is at least
    visible; plausible stale data is not. Only *enclosing* loops are flagged;
    a fixed pass of some other, already-finished loop is a real reference.

    ``last`` is its cross-iteration sibling: written only when the loop
    completes, so inside the body (or the ``while`` condition) it resolves to
    the previous pass at best — usually nothing at all.

    ``prime.<loop>.<step>`` is the merely-empty one: ``prime.<loop>`` is the
    loop's own node, holding ``iter_<N>``, ``last``, ``collected`` and
    ``meta``, so a body step's name is never a key there.
    """
    named = [scope for scope in loops if scope.name is not None]
    if not named:
        return

    from .prompt_compose import partial_references

    seen: set[str] = set()
    for text in _reference_strings(effect):
        for scope in named:
            pattern = rf"\bprime\.{re.escape(scope.name or '')}\.([A-Za-z_]\w*)"
            for match in re.finditer(pattern, text):
                segment = match.group(1)
                key = f"{scope.name}.{segment}"
                if key in seen:
                    continue
                warning = _loop_reference_warning(
                    where=where,
                    scope=scope,
                    segment=segment,
                    tag=f"prime.{scope.name}.{segment}",
                    syntax="prime",
                )
                if warning is not None:
                    seen.add(key)
                    warnings.append(Finding(warning, "loop-reference", where))

        for name in partial_references(text):
            head, sep, rest = name.partition(".")
            if not sep:
                continue
            segment = rest.split(".", 1)[0]
            for scope in named:
                if head != scope.name:
                    continue
                key = f"{scope.name}.{segment}"
                if key in seen:
                    continue
                warning = _loop_reference_warning(
                    where=where,
                    scope=scope,
                    segment=segment,
                    tag=f"{{{{> {name}}}}}",
                    syntax="partial",
                )
                if warning is not None:
                    seen.add(key)
                    warnings.append(Finding(warning, "loop-reference", where))


def _check_effect(
    effect: Mapping[str, Any],
    *,
    where: str,
    warnings: list[str],
    loops: tuple[_LoopScope, ...] = (),
) -> None:
    raw_type = effect.get("type")
    effect_type = raw_type.strip().lower() if isinstance(raw_type, str) else ""

    canonical = DEPRECATED_EFFECT_TYPE_ALIASES.get(effect_type)
    if canonical is not None:
        warnings.append(
            Finding(
                f"{where}: type '{effect_type}' is a deprecated alias — "
                f"write 'type: {canonical}'. Both parse; only '{canonical}' is documented.",
                "deprecated",
                where,
                key="type",
                fix=Replace(canonical),
            )
        )

    _check_flow(effect.get("flow"), where=where, warnings=warnings)

    name = effect.get("name")
    if isinstance(name, str) and name.strip().lower() in TYPE_KEYWORDS:
        warnings.append(
            Finding(
                f"{where}: effect is named '{name}', which is an effect-type keyword. "
                "Name effects after the job they do (e.g. 'summarize_article'), not "
                "after their type — generic names collide when two of them end up "
                "siblings in the same scope.",
                "generic-name",
                where,
                key="name",
            )
        )

    _check_loop_references(effect, where=where, warnings=warnings, loops=loops)

    if effect_type == "tool":
        _check_tool_args(effect.get("params"), where=where, warnings=warnings)

    if effect_type == "loop" and "min_iterations" in effect and isinstance(effect.get("each"), Mapping):
        warnings.append(
            Finding(
                f"{where}: 'min_iterations' has no effect on an 'each' loop; it "
                "only forces extra passes before a 'while' loop's condition is "
                "checked. An 'each' loop always runs once per collection element.",
                "no-effect",
                where,
                key="min_iterations",
            )
        )

    if effect_type in ("if", "conditional") and "threshold" in effect:
        warnings.append(
            Finding(
                f"{where}: 'threshold' has no effect — the built-in evaluator "
                "reads a categorical yes/no with no calibrated confidence to cut, "
                "so it is recorded on meta.threshold and never consulted. "
                "Deprecated: kept schema-valid only so existing documents that "
                "set it keep passing; new documents should not set it. A decision "
                "model's answer can be cut: 'mode: decision' takes a 'threshold' "
                "inside the condition.",
                "no-effect",
                where,
                key="threshold",
            )
        )


def _check_tool_args(params: Any, *, where: str, warnings: list[str]) -> None:
    """Flag ``params.args`` entries YAML turned into something other than text.

    A tool passes every argument on as ``str(value)``, so an unquoted ``0x1``
    arrives as ``1``, ``off`` as ``False`` and ``-0`` as ``0`` — the run
    works, with an argument the author never wrote.
    """
    if not isinstance(params, Mapping):
        return
    args = params.get("args")
    if not isinstance(args, list):
        return
    for index, arg in enumerate(args):
        if arg is None or isinstance(arg, (bool, int, float)):
            kind = "null" if arg is None else type(arg).__name__
            warnings.append(
                Finding(
                    f"{where}: params.args[{index}] is not a string — YAML read it "
                    f"as the {kind} {arg!r}, so the tool receives the text "
                    f"'{arg}'. Quote it to pass exactly what you wrote (unquoted, "
                    "YAML turns 0x1 into 1, off into false and -0 into 0).",
                    "not-a-string",
                    f"{where}.params.args[{index}]",
                )
            )


def _check_flow(flow: Any, *, where: str, warnings: list[str]) -> None:
    if not isinstance(flow, str):
        return
    canonical = DEPRECATED_FLOW_ALIASES.get(flow.strip().lower())
    if canonical is not None:
        warnings.append(
            Finding(
                f"{where}: flow '{flow}' is a deprecated alias — write "
                f"'flow: {canonical}'. Both parse; only '{canonical}' is documented.",
                "deprecated",
                _path(where),
                key="flow",
                fix=Replace(canonical),
            )
        )
