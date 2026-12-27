"""Allowlist enforcement for adapters, tool plugins, and runtime plugins.

Walks an orchestration YAML dict to collect adapter and tool-plugin
references, then compares against the per-category allowlist on
:class:`CircuitryConfig`. Returns a list of human-readable error strings.

This is the static half. The run-time half —
:mod:`circuitry.allowlist_gate` — guards what a run actually builds, which
covers templated ``inline:`` children, generated plans, ``--adapter``, the
config's ``default_adapter`` and profile provider overrides.

Runtime plugins are not referenced by the orchestration YAML — their
allowlist is enforced at plugin load time in
:func:`circuitry.cli.runtime_shim._initialize_plugins` via
:func:`load_plugins(..., allowed=...)`.
"""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..allowlist_gate import adapter_denial, tool_denial
from ..core.cycle_check import iter_use_children
from ..core.decision import condition_mode, condition_tool
from ..core.document_text import Document
from .config import CircuitryConfig


def walk_orchestration_refs(
    orch: dict[str, Any], *, include_document_adapter: bool = True
) -> tuple[set[str], set[str]]:
    """Collect (adapter_names, tool_names) referenced in a YAML orchestration.

    Adapter references come from:
      * top-level ``adapter:`` (unless ``include_document_adapter`` is False)
      * prompt-effect ``provider:`` and each item of ``provider_fallbacks``
        (provider tokens follow ``adapter[:model]`` syntax — see
        ``PromptRuntime._parse_provider_token``).

    Tool references come from each ``type: tool`` effect's ``provider:``, and
    from an ``if``'s or ``while``'s ``mode: decision``, which asks through the
    ``systemone`` tool (#1000).

    Walks recursively into dynamic, conditional (if/conditional), loop, and
    reflector effects. Does NOT cross ``use:`` boundaries — each child is
    walked on its own (:func:`check_allowlist` statically, ``UseRuntime`` as
    it loads).

    ``include_document_adapter`` is False for a ``use`` child: a child runs
    on the adapter object its parent already built (``core/use.py``), so its
    own top-level ``adapter:`` is dead text, never consulted at run time —
    judging it would reject documents that never actually use that adapter.
    A child's prompt ``provider:`` tokens are real references and are always
    collected.
    """
    adapters: set[str] = set()
    tools: set[str] = set()

    if isinstance(orch, dict):
        top_adapter = orch.get("adapter")
        if include_document_adapter and isinstance(top_adapter, str) and top_adapter.strip():
            adapters.add(top_adapter.strip())
        # Mirror the compiler's own 'effects' (spec) / 'steps' (legacy) fallback
        # (core/compiler.py) — a document written with the legacy key must not
        # look like it references nothing.
        _walk_effects(orch.get("effects") or orch.get("steps"), adapters, tools)
        # Root-level `finally:` (#272) — a preflight-missing cleanup tool is
        # otherwise found only at runtime, after the (possibly expensive)
        # main effects already ran. Also required for consent (#275): a
        # fetched document must not be able to hide `shell` in `finally:`.
        _walk_effects(orch.get("finally"), adapters, tools)

    return adapters, tools


def _type_of(effect: dict[str, Any]) -> str:
    """The type *effect* runs as: the compiler trims and lowercases it, so a
    walk that didn't would miss what it runs."""
    return str(effect.get("type") or "").strip().lower()


def _walk_effects(
    effects: Any, adapters: set[str], tools: set[str]
) -> None:
    if not isinstance(effects, list):
        return
    for effect in effects:
        if not isinstance(effect, dict):
            continue
        etype = _type_of(effect)

        if etype == "prompt":
            primary = effect.get("provider")
            if isinstance(primary, str):
                name = _provider_token_to_adapter(primary)
                if name:
                    adapters.add(name)
            for tok in effect.get("provider_fallbacks") or []:
                if isinstance(tok, str):
                    name = _provider_token_to_adapter(tok)
                    if name:
                        adapters.add(name)
        elif etype == "tool":
            prov = effect.get("provider")
            if isinstance(prov, str) and prov.strip():
                tools.add(prov.strip())
        elif etype == "dynamic":
            _walk_effects(effect.get("effects") or effect.get("steps"), adapters, tools)
            _walk_effects(effect.get("finally"), adapters, tools)
        elif etype in ("if", "conditional"):
            _add_condition_tool(effect, tools)
            _walk_effects(effect.get("then"), adapters, tools)
            _walk_effects(effect.get("else"), adapters, tools)
        elif etype == "loop":
            _add_condition_tool(effect, tools)
            _walk_effects(effect.get("body"), adapters, tools)
        elif etype == "reflector":
            _walk_effects(effect.get("effects") or effect.get("steps"), adapters, tools)
        # `use` children are walked as documents of their own — see
        # check_allowlist and UseRuntime.


def _add_condition_tool(effect: dict[str, Any], tools: set[str]) -> None:
    tool = condition_tool(effect)
    if tool is not None:
        tools.add(tool)


def effects_in(orch: Any) -> Iterator[dict[str, Any]]:
    """Every effect in *orch*'s own text, containers and what they hold, as
    :func:`walk_orchestration_refs` walks: not into a ``use`` child."""

    def walk(effects: Any) -> Iterator[dict[str, Any]]:
        for effect in effects if isinstance(effects, list) else ():
            if not isinstance(effect, dict):
                continue
            yield effect
            etype = _type_of(effect)
            for children in _CHILD_EFFECTS.get(etype, ()):
                yield from walk(effect.get(children))
            if etype in ("dynamic", "reflector") and not effect.get("effects"):
                yield from walk(effect.get("steps"))

    if isinstance(orch, dict):
        yield from walk(orch.get("effects") or orch.get("steps"))
        yield from walk(orch.get("finally"))


def tool_params_in(orch: Any, tool_name: str) -> list[tuple[dict[str, Any], bool]]:
    """The ``params`` of every effect in *orch* that uses tool *tool_name*, as
    written, and whether a ``params_json`` can still set any of them when the
    effect runs."""
    return [
        (
            effect["params"] if isinstance(effect.get("params"), dict) else {},
            effect.get("params_json") is not None,
        )
        for effect in effects_in(orch)
        if _type_of(effect) == "tool"
        and str(effect.get("provider") or "").strip().lower() == tool_name
    ]


def document_capabilities(orch: Any) -> frozenset[str]:
    """Every capability *orch*'s own text needs (#275): those of its tools,
    as each is used, of its ``mode: decision`` conditions, of what its prompts
    have whoever runs the model do, and of the tools an ``allow_tools:`` lets
    steps written at run time use.

    Walks as :func:`walk_orchestration_refs` does, and like it stays inside
    the document: each ``use`` child is asked about on its own.
    """
    from ..plugins.capabilities import (
        capabilities_of,
        model_capabilities,
        prompt_capabilities,
        tool_capabilities,
        written_params,
    )

    needed: set[str] = set()
    for effect in effects_in(orch):
        etype = _type_of(effect)
        if etype == "tool" and isinstance(effect.get("provider"), str):
            needed.update(
                tool_capabilities(
                    effect["provider"],
                    written_params(effect),
                    overlaid=effect.get("params_json") is not None,
                )
            )
        elif etype == "prompt":
            needed.update(prompt_capabilities(effect))
        elif etype in ("if", "conditional", "loop"):
            asks_through = condition_tool(effect)
            if asks_through is not None:
                needed.update(capabilities_of(asks_through))
        allowed = effect.get("allow_tools") if etype in ("reflector", "use") else None
        for name in allowed if isinstance(allowed, list) else ():
            if isinstance(name, str):
                needed.update(capabilities_of(name))
    if isinstance(orch, dict):
        runtime = orch.get("runtime")
        needed.update(
            model_capabilities(
                orch.get("model"),
                orch.get("adapter"),
                runtime.get("complexity") if isinstance(runtime, dict) else None,
            )
        )
    return frozenset(needed)


#: Where each container keeps effects of its own.
_CHILD_EFFECTS: dict[str, tuple[str, ...]] = {
    "dynamic": ("effects", "finally"),
    "if": ("then", "else"),
    "conditional": ("then", "else"),
    "loop": ("body",),
    "reflector": ("effects",),
}


@dataclass(frozen=True)
class AdapterUsage:
    """One effect's reference to an adapter, plus how it handles failure."""

    effect_name: str | None
    on_error: str  # "fail" | "skip" | "continue"
    # The adapters of the effect's attempts after its first attempt on this
    # one, in order: what a failure on this adapter moves on to. Empty for a
    # model-mode condition, which has no other attempt.
    later_adapters: tuple[str, ...] = ()
    # The adapters of the effect's attempts before its first attempt on this
    # one, in order. When one of them is ready, this adapter is a spare for
    # the effect (see `is_spare_usage`).
    earlier_adapters: tuple[str, ...] = ()


def collect_adapter_usages(
    orch: dict[str, Any], run_adapter: str | None = None
) -> dict[str, list[AdapterUsage]]:
    """Collect, for each adapter referenced in the orchestration, every effect
    that uses it and that effect's ``on_error`` handling.

    Mirrors the traversal in :func:`walk_orchestration_refs` but keeps the
    detail needed to classify a dependency as hard or soft: an adapter is a
    soft (skippable) dependency only when every recorded usage tolerates
    failure (``on_error: skip`` or ``on_error: continue``). A top-level
    ``adapter:`` default that no effect ends up using (e.g. a tool-only
    orchestration) has no entry here — callers should treat that as hard,
    since there's no effect to prove it's safe to skip.

    *run_adapter* is the run's own adapter, a prompt's attempt after its
    ``provider:``, and the first attempt of a prompt without one (see
    ``PromptRuntime._build_attempts``); it goes into each usage's
    ``earlier_adapters`` or ``later_adapters`` and records no usage of its
    own.
    """
    usages: dict[str, list[AdapterUsage]] = {}
    if isinstance(orch, dict):
        top_adapter = orch.get("adapter")
        default_adapter = (
            top_adapter.strip()
            if isinstance(top_adapter, str) and top_adapter.strip()
            else None
        )
        _walk_effects_usages(orch.get("effects"), default_adapter, usages, run_adapter)
        _walk_effects_usages(orch.get("finally"), default_adapter, usages, run_adapter)
    return usages


def _walk_effects_usages(
    effects: Any,
    default_adapter: str | None,
    usages: dict[str, list[AdapterUsage]],
    run_adapter: str | None,
) -> None:
    if not isinstance(effects, list):
        return
    for effect in effects:
        if not isinstance(effect, dict):
            continue
        etype = _type_of(effect)
        effect_name = effect.get("name") if isinstance(effect.get("name"), str) else None

        if etype == "prompt":
            on_error = effect.get("on_error")
            if on_error not in ("fail", "skip", "continue"):
                on_error = "fail"
            primary = effect.get("provider")
            primary_adapter = (
                _provider_token_to_adapter(primary)
                if isinstance(primary, str)
                else None
            )
            adapter_name = primary_adapter or default_adapter
            fallback_names = [
                fb_name
                for tok in effect.get("provider_fallbacks") or []
                if isinstance(tok, str)
                and (fb_name := _provider_token_to_adapter(tok))
            ]
            # The prompt's attempts in `PromptRuntime._build_attempts`'s order:
            # its `provider:`, the run's adapter, then its fallbacks. Without
            # `provider:` the first attempt is the run's adapter, or the
            # document's `adapter:` when the run's is not known.
            first_attempt = primary_adapter or run_adapter or default_adapter
            attempt_adapters = [
                name
                for name in (first_attempt, run_adapter, *fallback_names)
                if name
            ]
            for name in ([adapter_name] if adapter_name else []) + fallback_names:
                if name in attempt_adapters:
                    first = attempt_adapters.index(name)
                    later = tuple(attempt_adapters[first + 1 :])
                    earlier = tuple(attempt_adapters[:first])
                else:
                    # The document's `adapter:` when the run's adapter is a
                    # different one: the run never tries it.
                    later = tuple(attempt_adapters)
                    earlier = ()
                usages.setdefault(name, []).append(
                    AdapterUsage(
                        effect_name,
                        on_error,
                        later_adapters=later,
                        earlier_adapters=earlier,
                    )
                )
        elif etype == "dynamic":
            _walk_effects_usages(effect.get("effects"), default_adapter, usages, run_adapter)
            _walk_effects_usages(effect.get("finally"), default_adapter, usages, run_adapter)
        elif etype in ("if", "conditional"):
            # `mode: model` (the compiler's default, see core/compiler.py) calls
            # generate() itself on the document's default adapter — there's no
            # per-condition `provider:` — so it's a usage of its own, the same
            # as a `prompt` effect's (#254).
            if condition_mode(effect.get("if")) == "model" and default_adapter:
                on_error = effect.get("on_error")
                if on_error not in ("fail", "skip", "continue"):
                    on_error = "fail"
                usages.setdefault(default_adapter, []).append(
                    AdapterUsage(effect_name, on_error)
                )
            _walk_effects_usages(effect.get("then"), default_adapter, usages, run_adapter)
            _walk_effects_usages(effect.get("else"), default_adapter, usages, run_adapter)
        elif etype == "loop":
            while_def = effect.get("while")
            if (
                while_def is not None
                and condition_mode(while_def) == "model"
                and default_adapter
            ):
                # Loop's own error policy (fail/break/continue) rather than
                # a prompt/if's (fail/skip/continue) — only "fail" is hard
                # either way, so it's enough to default an unrecognized value
                # to "fail" rather than share the prompt/if validity set.
                on_error = effect.get("on_error")
                if on_error not in ("fail", "break", "continue"):
                    on_error = "fail"
                usages.setdefault(default_adapter, []).append(
                    AdapterUsage(effect_name, on_error)
                )
            _walk_effects_usages(effect.get("body"), default_adapter, usages, run_adapter)
        elif etype == "reflector":
            _walk_effects_usages(effect.get("effects"), default_adapter, usages, run_adapter)
        # `use` effects expand at compile time; not walked here either.


@dataclass(frozen=True)
class ToolUsage:
    """One step's use of a tool: its own, or its ``mode: decision`` condition's."""

    effect_name: str | None
    #: Whether the run goes on when the step fails: its own ``on_error`` says
    #: so, or that of a group around it.
    may_fail: bool
    params: dict[str, Any]
    #: Whether a ``params_json`` can still set any of the params.
    overlaid: bool


def collect_tool_usages(orch: Any) -> dict[str, list[ToolUsage]]:
    """For each tool that *orch* uses, every step that needs it. Walks as
    :func:`walk_orchestration_refs` does, under the same names."""
    usages: dict[str, list[ToolUsage]] = {}

    def walk(effects: Any, group_may_fail: bool) -> None:
        for effect in effects if isinstance(effects, list) else ():
            if not isinstance(effect, dict):
                continue
            etype = _type_of(effect)
            goes_on = ("break", "continue") if etype == "loop" else ("skip", "continue")
            may_fail = group_may_fail or effect.get("on_error") in goes_on
            if etype == "tool":
                tool = str(effect.get("provider") or "").strip()
            else:
                tool = condition_tool(effect) or ""
            if tool:
                name, params = effect.get("name"), effect.get("params")
                usages.setdefault(tool, []).append(
                    ToolUsage(
                        name if isinstance(name, str) else None,
                        may_fail,
                        params if isinstance(params, dict) else {},
                        effect.get("params_json") is not None,
                    )
                )
            # An ``if``'s own ``on_error`` is about its condition alone: a step
            # in a branch that fails goes past it.
            inside = group_may_fail if etype in ("if", "conditional") else may_fail
            for children in _CHILD_EFFECTS.get(etype, ()):
                walk(effect.get(children), inside)
            if etype in ("dynamic", "reflector") and not effect.get("effects"):
                walk(effect.get("steps"), inside)

    if isinstance(orch, dict):
        walk(orch.get("effects") or orch.get("steps"), False)
        walk(orch.get("finally"), False)
    return usages


def is_hard_adapter_dependency(
    adapter_name: str, usages: dict[str, list[AdapterUsage]]
) -> bool:
    """Whether preflight must hard-fail when ``adapter_name`` isn't ready.

    Soft only when there's at least one recorded usage and every one of them
    tolerates failure (``on_error: skip``/``continue``).
    """
    effect_usages = usages.get(adapter_name)
    if not effect_usages:
        return True
    return any(u.on_error == "fail" for u in effect_usages)


def skippable_effect_names(
    adapter_name: str, usages: dict[str, list[AdapterUsage]]
) -> list[str]:
    """Names of effects using ``adapter_name`` that will skip cleanly if it's unavailable."""
    return [
        u.effect_name or "<unnamed>"
        for u in usages.get(adapter_name, [])
        if u.on_error != "fail"
    ]


def is_spare_usage(usage: AdapterUsage, unavailable: set[str]) -> bool:
    """Whether the effect reaches this usage's adapter only as a spare: an
    attempt before it is on an adapter not in *unavailable*, which answers
    first. A spare never makes the adapter a dependency of the effect."""
    return any(earlier not in unavailable for earlier in usage.earlier_adapters)


def dependent_usages(
    usages: dict[str, list[AdapterUsage]], unavailable: set[str]
) -> dict[str, list[AdapterUsage]]:
    """*usages* without the spare ones (:func:`is_spare_usage`); an adapter
    left with no usage has no entry."""
    dependent: dict[str, list[AdapterUsage]] = {}
    for adapter_name, effect_usages in usages.items():
        kept = [u for u in effect_usages if not is_spare_usage(u, unavailable)]
        if kept:
            dependent[adapter_name] = kept
    return dependent


def spare_effect_names(
    adapter_name: str,
    usages: dict[str, list[AdapterUsage]],
    unavailable: set[str],
) -> list[str]:
    """Names of effects that reach ``adapter_name`` only as a spare."""
    return [
        u.effect_name or "<unnamed>"
        for u in usages.get(adapter_name, [])
        if is_spare_usage(u, unavailable)
    ]


def soft_dependency_outcomes(
    adapter_name: str,
    usages: dict[str, list[AdapterUsage]],
    unavailable: set[str],
) -> tuple[dict[str, list[str]], list[str]]:
    """What each failure-tolerant effect using ``adapter_name`` does when it is
    unavailable: ``(falls_back, skips)``.

    ``falls_back`` maps the first later attempt's adapter that is not in
    *unavailable* to the effects that fall back to it, in order of first
    appearance; ``skips`` names the effects with no such attempt left.
    """
    falls_back: dict[str, list[str]] = {}
    skips: list[str] = []
    for u in usages.get(adapter_name, []):
        if u.on_error == "fail":
            continue
        name = u.effect_name or "<unnamed>"
        target = next(
            (
                later
                for later in u.later_adapters
                if later != adapter_name and later not in unavailable
            ),
            None,
        )
        if target is None:
            skips.append(name)
        else:
            falls_back.setdefault(target, []).append(name)
    return falls_back, skips


def hard_effect_names(
    adapter_name: str, usages: dict[str, list[AdapterUsage]]
) -> list[str]:
    """Names of effects using ``adapter_name`` that have no failure tolerance."""
    return [
        u.effect_name or "<unnamed>"
        for u in usages.get(adapter_name, [])
        if u.on_error == "fail"
    ]


def _provider_token_to_adapter(token: str) -> str | None:
    """Extract the adapter portion of a prompt provider token.

    PromptRuntime treats both ``"openai"`` and ``"openai:gpt-4o"`` as
    adapter references (see ``_parse_provider_token``), so we mirror that.
    """
    parsed = (token or "").strip()
    if not parsed:
        return None
    if ":" in parsed:
        head, _ = parsed.split(":", 1)
        head = head.strip()
        return head or None
    return parsed


def orchestration_denials(
    orch: dict[str, Any],
    *,
    enabled_adapters: list[str] | None,
    enabled_tools: list[str] | None,
    skip_templated: bool = False,
    include_document_adapter: bool = True,
) -> list[str]:
    """Denial messages for one document's own adapter and tool references.

    ``None`` is default-open; a list (including ``[]``) is strict. Does not
    follow ``use:`` — see :func:`check_allowlist` for the static walk and
    ``UseRuntime`` for the run-time check of each child as it loads.

    ``skip_templated`` leaves a name with a Mustache tag in it (an unrendered
    ``inline:`` child's ``provider: "{{input.tool}}"``) unjudged here: it only
    becomes a name once rendered, and the run-time gate checks it then. Callers
    walking a ``use`` child or a generated plan pass ``True``; a top-level
    document is judged as written — a literal template there is not going to
    render into something else, so it fails the same way it always has.

    ``include_document_adapter`` is False for a ``use`` child's own checks
    (see :func:`walk_orchestration_refs`); a top-level document keeps it.
    """
    adapter_refs, tool_refs = walk_orchestration_refs(
        orch, include_document_adapter=include_document_adapter
    )
    errors = [
        denial
        for name in sorted(adapter_refs)
        if not (skip_templated and "{{" in name)
        and (denial := adapter_denial(name, enabled_adapters)) is not None
    ]
    errors.extend(
        denial
        for name in sorted(tool_refs)
        if not (skip_templated and "{{" in name)
        and (denial := tool_denial(name, enabled_tools)) is not None
    )
    return errors


def profile_provider_denials(
    effects: dict[str, dict[str, Any]], *, enabled_adapters: list[str] | None
) -> list[str]:
    """Denial messages for a profile's per-effect ``provider`` overrides.

    A profile swaps an effect's adapter after the document was checked, so its
    overrides are checked on their own before the run starts.
    """
    errors: list[str] = []
    for path in sorted(effects):
        token = effects[path].get("provider")
        name = _provider_token_to_adapter(token) if isinstance(token, str) else None
        denial = adapter_denial(name, enabled_adapters) if name else None
        if denial is not None:
            errors.append(f"profile override for '{path}': {denial}")
    return errors


def check_allowlist(
    *,
    orch: dict[str, Any],
    config: CircuitryConfig,
    root_path: Document | None = None,
    came_in: Path | None = None,
) -> list[str]:
    """Return per-violation error strings; empty list if all allowed.

    An ``enabled_*`` value of ``None`` is default-open (no enforcement).
    A list (including ``[]``) is strict — only listed names are allowed.

    Covers *orch* and every ``use`` child reachable from it statically
    (``path:``/``ref:``, resolved relative to *root_path*, and plain
    ``inline:`` text); a child's violations are prefixed with its label.
    *came_in* as in :func:`~circuitry.core.cycle_check.iter_use_children`.
    """
    errors = orchestration_denials(
        orch,
        enabled_adapters=config.enabled_adapters,
        enabled_tools=config.enabled_tools,
    )
    if config.enabled_adapters is None and config.enabled_tools is None:
        return errors

    for child in iter_use_children(
        orch, root_path=root_path, runtime=config.runtime, came_in=came_in
    ):
        errors.extend(
            f"use child {child.label}: {denial}"
            for denial in orchestration_denials(
                child.orch,
                enabled_adapters=config.enabled_adapters,
                enabled_tools=config.enabled_tools,
                skip_templated=True,
                include_document_adapter=False,
            )
        )
    return errors
