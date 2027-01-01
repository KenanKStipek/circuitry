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
* paths of state that read nothing, or not what they look like
  (:mod:`circuitry.core.path_lint`)
* an ``ask`` in a loop without a name, which begins again after a restart
* expressions that do what CEL doesn't have, and will be errors
  (:mod:`circuitry.core.cel_lint`)

Warnings surface through ``cof validate`` / ``cof check`` and the MCP
``validate_orchestration`` tool. Exit codes are unaffected.
"""

from __future__ import annotations

import re
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any

from ..ask.step import is_ask
from .cel_lint import cel_warnings, input_kinds
from .finding import Finding, Replace, ToolOfAKind
from .path_lint import CHILD_KEYS, StatePaths
from .prompt_compose import prompt_file_text
from .provider_names import TOOLS_OF_A_KIND

__all__ = [
    "CANONICAL_EFFECT_TYPES",
    "DEPRECATED_EFFECT_TYPE_ALIASES",
    "DEPRECATED_FLOW_ALIASES",
    "TYPE_KEYWORDS",
    "lint_orchestration",
    "prompt_file_warnings",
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
    paths = StatePaths(orch, effects)
    inputs = input_kinds(orch)
    _walk(effects, path="effects", warnings=warnings, paths=paths, inputs=inputs)
    _walk(orch.get("finally"), path="finally", warnings=warnings, paths=paths, inputs=inputs)
    warnings.extend(_loops_that_ask_again(effects, "effects"))
    prompts = orch.get("prompts")
    for name, text in prompts.items() if isinstance(prompts, Mapping) else ():
        if isinstance(text, str):
            warnings.extend(paths.prompt_warnings(text, f"prompts.{name}"))

    return warnings


def _walk(
    effects: Any,
    *,
    path: str,
    warnings: list[str],
    paths: StatePaths,
    inputs: Mapping[str, str],
) -> None:
    if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
        return
    for index, effect in enumerate(effects):
        if not isinstance(effect, Mapping):
            continue
        here = f"{path}[{index}]"
        _check_effect(effect, where=here, warnings=warnings, paths=paths)
        warnings.extend(cel_warnings(effect, here, inputs))
        for key in CHILD_KEYS:
            _walk(
                effect.get(key), path=f"{here}.{key}", warnings=warnings, paths=paths, inputs=inputs
            )


def prompt_file_warnings(
    orch: Any,
    *,
    document_dir: Path | None,
    confinement_root: Path | None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[str]:
    """The tags in the files of prompts (``{file: <path>}``) that put a whole step
    into the text. Apart from :func:`lint_orchestration`, which reads no file."""
    if not isinstance(orch, Mapping):
        return []

    def texts(fields: Mapping[str, Any]) -> list[tuple[str, str, str]]:
        found = []
        for at, value in fields.items():
            text = prompt_file_text(
                value,
                document_dir=document_dir,
                confinement_root=confinement_root,
                file_cache=file_cache,
            )
            if text is not None:
                found.append((at, value["file"], text))
        return found

    effects = orch.get("effects")
    if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
        effects = orch.get("steps")
    paths = StatePaths(orch, effects)
    warnings: list[str] = []
    for where, effect in (
        *_each_effect(effects, "effects"),
        *_each_effect(orch.get("finally"), "finally"),
    ):
        messages = effect.get("messages")
        fields = {"template": effect.get("template")} | {
            f"messages[{index}].content": message.get("content")
            for index, message in enumerate(messages if isinstance(messages, list) else ())
            if isinstance(message, Mapping)
        }
        warnings += paths.file_warnings(effect, where, texts(fields))
    prompts = orch.get("prompts")
    for name, value in prompts.items() if isinstance(prompts, Mapping) else ():
        warnings += paths.file_warnings(None, f"prompts.{name}", texts({"": value}))
    return warnings


def _each_effect(effects: Any, path: str) -> Iterator[tuple[str, Mapping[str, Any]]]:
    """Every effect in the list at *path*, those in others too, and where it is."""
    if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
        return
    for index, effect in enumerate(effects):
        if isinstance(effect, Mapping):
            here = f"{path}[{index}]"
            yield here, effect
            for key in CHILD_KEYS:
                yield from _each_effect(effect.get(key), f"{here}.{key}")


def _loops_that_ask_again(effects: Any, path: str) -> Iterator[Finding]:
    """The loops without a name that have an ``ask`` in them, however deep. A resumed run
    begins them again (``core.resume.beginning_again``). So it does with a ``finally:``, with
    a reflector's own steps and with what has ``resume: restart``, but in these a name for
    the loop is no way out."""
    if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
        return
    for index, effect in enumerate(effects):
        if not isinstance(effect, Mapping) or effect.get("resume") == "restart":
            continue
        here = f"{path}[{index}]"
        effect_type = _lowered(effect.get("type"))
        if effect_type == "reflector":
            continue
        if effect_type == "loop" and effect.get("name") in (None, ""):
            within = _each_effect(effect.get("body"), f"{here}.body")
            asks = (it for _, it in within if _lowered(it.get("type")) == "tool" and is_ask(it.get("provider")))
            if (first := next(asks, None)) is not None:
                yield Finding(
                    f"{here}: this loop has no name, so after a restart it begins again, and "
                    f"'{first.get('name')}' in it asks again, whatever was answered. Give the loop a "
                    "name, and the run goes on in the pass in which it was.",
                    "asks-again",
                    here,
                    key="type",
                )
        for key in CHILD_KEYS:
            if key != "finally":
                yield from _loops_that_ask_again(effect.get(key), f"{here}.{key}")


def _lowered(text: Any) -> str:
    return text.strip().lower() if isinstance(text, str) else ""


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
            for key in CHILD_KEYS:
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


def _check_effect(
    effect: Mapping[str, Any],
    *,
    where: str,
    warnings: list[str],
    paths: StatePaths,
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

    warnings.extend(paths.warnings(effect, where))

    if effect_type == "tool":
        _check_tool_name(effect, where=where, warnings=warnings)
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


#: What the two tools read in another way: the old one leaves it to psycopg.
_READ_IN_ANOTHER_WAY = re.compile(r"%%|%\([^()]*\)[bt]")


def _check_tool_name(effect: Mapping[str, Any], *, where: str, warnings: list[str]) -> None:
    provider = effect.get("provider")
    name = provider.strip().lower() if isinstance(provider, str) else ""
    if name not in TOOLS_OF_A_KIND:
        return
    tool, kind = TOOLS_OF_A_KIND[name]
    params = effect.get("params")
    params = params if isinstance(params, Mapping) else {}
    statements = params.get("statements")
    entries = [params, *(statements if isinstance(statements, list) else ())]
    texts = [entry.get("sql") for entry in entries if isinstance(entry, Mapping)]
    is_the_same = not any(isinstance(t, str) and _READ_IN_ANOTHER_WAY.search(t) for t in texts)
    warnings.append(
        Finding(
            f"{where}: the tool '{name}' is an old name. Write 'provider: {tool}', and "
            f"'kind: {kind}' in its params. The old name goes on working.",
            "deprecated",
            where,
            key="provider",
            fix=ToolOfAKind(tool, kind) if is_the_same else None,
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
