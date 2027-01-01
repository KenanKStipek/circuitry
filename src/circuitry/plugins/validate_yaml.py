"""Validate Circuitry orchestration YAML — what ``cof check`` says of it, no LLM.

This is the deterministic half of any orchestration that *writes*
orchestrations (see ``curation/agents/wizard.yml``): a model drafts YAML,
this plugin says whether the draft is real, and the errors it returns are
specific enough to feed straight back into a revision prompt.

What ``cof check`` calls an error about the document is an error here, and what
it calls a warning is a warning, in the same words. So the text is judged as a
document of the user's, which may save a file or name a secret; one that a `use`
runs as `inline` may not, and that run says so. What depends on the computer
is neither: programs, keys, files, host settings, a library source that was
never fetched. The settings of the run count, with those in the document's own
``runtime:`` over them, as when the document runs: so a ``use`` of an entry that
no library has is an error.

``ToolResult.value``::

    {"ok": bool, "errors": [str], "warnings": [str], "yaml": str}

Warnings never change ``ok``: a document that has some still runs, but a part of
it is ignored or comes to nothing. One that can't be parsed has none.

``yaml`` echoes the cleaned document that was actually validated, so a
revision step can feed the exact text back to the model alongside the errors
without having to re-derive it.

``ToolResult.ok`` (distinct from ``value["ok"]``) stays ``True`` whenever
the plugin itself ran — an invalid document is a successful validation, not
a tool failure, so ``on_error`` never fires for one. Check ``value["ok"]``.
``exit_code`` is always ``None``; this plugin issues no process.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from ..core.document_check import (
    name_syntax_error,
    structural_errors,
    unknown_key_warnings,
)
from ..core.yaml_load import load_yaml
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Param, ToolParams

_DEFAULT_MAX_ERRORS = 20


def _parse(document: str) -> tuple[dict[str, Any], str | None]:
    """The mapping in *document*, or why it has none that could be checked."""
    import yaml as _yaml

    if not document.strip():
        return {}, "Empty document — expected a Circuitry orchestration YAML."

    try:
        parsed = load_yaml(document)
    except _yaml.YAMLError as exc:
        return {}, f"YAML parse error: {exc}"

    if not isinstance(parsed, dict):
        return {}, (
            "Orchestration must be a YAML mapping with an 'effects' key, "
            f"got {type(parsed).__name__}."
        )
    if "effects" not in parsed:
        return {}, "Orchestration is missing the required top-level 'effects' key."
    return parsed, None


def _validate_document(
    document: str, *, run_compile: bool, runtime: dict[str, Any]
) -> tuple[list[str], list[str]]:
    """``(errors, warnings)`` for *document*, as sentences. No errors means valid.
    *runtime* is the run's own configuration."""
    from ..core.lint import lint_orchestration

    parsed, problem = _parse(document)
    if problem is not None:
        return [problem], []
    warnings = [*lint_orchestration(parsed), *unknown_key_warnings(parsed)]
    errors = _document_errors(
        parsed, run_compile=run_compile, runtime=runtime, warnings=warnings
    )
    return [str(error) for error in errors], [str(warning) for warning in warnings]


def _document_errors(
    orch: dict[str, Any],
    *,
    run_compile: bool,
    runtime: dict[str, Any],
    warnings: list[str],
) -> list[str]:
    """The errors of the first check that has some, in the order of ``cof check``
    (``cli.runtime_shim.validate``). What it has to warn about on the way goes to
    *warnings*."""
    from ..capability_gate import CHECKS_A_PLAN_KEY, LIBRARY_ROOT_KEY
    from ..core.lint import splitting_merge_warnings
    from ..core.provider_names import misspelled_adapters, unknown_tool_findings
    from ..core.tool_param_check import tool_param_findings

    # The same gate ``cof run`` and ``use: inline`` apply, so a draft this tool
    # passes is one the runtime will load.
    errors = structural_errors(orch)
    if errors:
        return errors
    name_error = name_syntax_error(orch)
    if name_error is not None:
        return [name_error]
    errors = unknown_tool_findings(orch)
    if errors:
        return errors

    compiled = None
    if run_compile:
        # The compiler enforces what the schema cannot: duplicate sibling
        # names, reserved iter_N names, per-type required-field combinations.
        from ..core.compiler import compile_orchestration
        from ..core.prompt_compose import tree_sibling_warnings

        try:
            # The user's own, as for `cof check` (#1269): whoever drafts a
            # document saves it and runs it by its path.
            compiled = compile_orchestration(
                orch=orch, root_name="prime", trusted=CHECKS_A_PLAN_KEY not in runtime
            )
        except Exception as exc:
            return [f"Compile error: {exc}"]
        warnings += tree_sibling_warnings(orch, declared=compiled.prompts)

    params = tool_param_findings(orch)
    warnings += params.warnings
    if params.errors:
        return list(params.errors)

    merged = _runtime_of_a_run(orch, runtime)
    warnings += splitting_merge_warnings(orch, merged)
    warnings += [found for _name, found in misspelled_adapters(orch, merged)]
    errors = _setting_errors(orch, merged)
    if not errors and compiled is not None:
        from ..core.compiler import unknown_concurrency_group_errors
        from ..core.concurrency import parse_concurrency_groups

        groups, _errors = parse_concurrency_groups(merged.get("concurrency_groups"))
        errors = unknown_concurrency_group_errors(compiled, frozenset(groups), orch)
    # Whose document the step is in is said by the run alone: *orch* could write
    # the key into its own `runtime:`.
    came_in = runtime.get(LIBRARY_ROOT_KEY)
    errors = errors or _missing_ref_errors(orch, merged, warnings, came_in=came_in)
    return errors or _rule_errors(orch, compiled, merged, warnings, came_in=came_in)


def _rule_errors(
    orch: dict[str, Any], compiled: Any, runtime: dict[str, Any], warnings: list[str], *, came_in: Any
) -> list[str]:
    """What is wrong with ``rules:``, and with *compiled* each rule that a run can break."""
    from ..core.document_rules import prove_rules, rule_errors

    where: dict[str, Any] = {
        "root_path": None, "runtime": runtime, "came_in": Path(came_in) if came_in else None,
    }  # fmt: skip
    errors = rule_errors(orch, **where)
    if errors or compiled is None:
        return errors
    proven = prove_rules(orch, compiled, **where)
    warnings += [each.finding("") for each in proven.undecided]
    return [each.finding("") for each in proven.broken]


def _runtime_of_a_run(orch: dict[str, Any], runtime: dict[str, Any]) -> dict[str, Any]:
    """The settings that *orch* would run with: its own over those of the run, as
    ``cof check`` puts them together for a document of the user's."""
    from ..cli.config import CircuitryConfig
    from ..cli.runtime_shim import runtime_of_a_run

    config = CircuitryConfig(runtime=runtime)
    return runtime_of_a_run(orch, config, trusted=True, document_name="")[0]


def _setting_errors(orch: dict[str, Any], runtime: dict[str, Any]) -> list[str]:
    """What is wrong with the settings in *runtime*, those that *orch* would run
    with, and with its own limits."""
    from ..cli.complexity_config import (
        ComplexityConfigError,
        resolve_complexity_settings,
    )
    from ..core.concurrency import parse_concurrency_groups, parse_max_concurrency
    from ..core.parsed_stdout import parsed_stdout_errors
    from ..core.prompt_record import prompt_sent_errors
    from ..core.run_limits import resolve_run_limits

    try:
        resolve_complexity_settings(runtime)
    except ComplexityConfigError as exc:
        return [str(exc)]
    _limit, errors = parse_max_concurrency(runtime.get("max_concurrency"))
    _groups, group_errors = parse_concurrency_groups(runtime.get("concurrency_groups"))
    return [*errors, *group_errors] or [
        *prompt_sent_errors(runtime),
        *parsed_stdout_errors(runtime),
        *resolve_run_limits(document=orch.get("runtime"))[1],
    ]


def _missing_ref_errors(
    orch: dict[str, Any], runtime: dict[str, Any], warnings: list[str], *, came_in: Any
) -> list[str]:
    """One error for each ``use: ref:`` of *orch* that no library of the run has.
    One that an ``on_error`` lets the run go on without is a warning.

    A document may have libraries of its own. Those are folders of the user's, so
    a library's document isn't told what is in them. *came_in* is the folder that
    the document with the step came in, if it is a library's."""
    from ..cli.library_sources import LibrarySourceError
    from ..core.library_ref import check_use_refs

    own_runtime = orch.get("runtime")
    has_own_libraries = isinstance(own_runtime, dict) and "library" in own_runtime
    if came_in is not None and has_own_libraries:
        return []
    try:
        problems = check_use_refs(
            orch,
            runtime=runtime,
            came_in=Path(came_in) if isinstance(came_in, str) else None,
            is_deep=False,
        )
    except LibrarySourceError as exc:
        # A mistake in the configuration isn't one of the document.
        return [str(exc)] if has_own_libraries else []
    missing = [problem for problem in problems if not problem.needs_fetch]
    warnings += [problem.message for problem in missing if problem.is_absorbed]
    return [problem.message for problem in missing if not problem.is_absorbed]


def _capped(sentences: list[str], limit: int, kind: str) -> list[str]:
    if len(sentences) <= limit:
        return sentences
    return [*sentences[:limit], f"... and {len(sentences) - limit} more {kind}(s)."]


PARAMS = ToolParams(
    group="Values and text",
    about="Checks a Circuitry document.",
    takes=(
        Param("yaml", "text", "The document.", default_about="an empty document, which has an error"),
        Param("strip_fences", "bool", "Takes away the marks that a model often puts around YAML (three backticks, and lone `---` lines).", default=True),
        Param("compile", "bool", "Checks the meaning too, for instance that no two steps have the same name, and not only the form.", default=True),
        Param("max_errors", "int", "How many errors to give at most, and how many warnings.", default=_DEFAULT_MAX_ERRORS),
    ),
    electricity=True,
    example="""
- type: tool
  name: verdict
  provider: validate_yaml
  params:
    yaml: "{{{prime.draft.value}}}"
""",
)


@dataclass(frozen=True)
class ValidateYamlPlugin:
    name: str = "validate_yaml"
    #: The run's own configuration, for the libraries and the names of adapters
    #: that it has.
    runtime: dict[str, Any] = field(default_factory=dict)

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        document = params.get("yaml")
        if document is None:
            document = ""
        if not isinstance(document, str):
            raise ValueError(
                "ValidateYamlPlugin requires params['yaml'] as a string "
                f"(got {type(document).__name__})."
            )

        if _as_bool(params.get("strip_fences"), default=True):
            from ..core.use import _clean_yaml_fences

            document = _clean_yaml_fences(document)

        max_errors = params.get("max_errors")
        try:
            limit = int(max_errors) if max_errors is not None else _DEFAULT_MAX_ERRORS
        except (TypeError, ValueError) as exc:
            raise ValueError(
                f"ValidateYamlPlugin params['max_errors'] must be an integer: {exc}"
            ) from exc
        if limit < 1:
            raise ValueError("ValidateYamlPlugin params['max_errors'] must be >= 1.")

        errors, warnings = _validate_document(
            document,
            run_compile=_as_bool(params.get("compile"), default=True),
            runtime=self.runtime,
        )
        errors = _capped(errors, limit, "error")

        value: dict[str, Any] = {
            "ok": not errors,
            "errors": errors,
            "warnings": _capped(warnings, limit, "warning"),
            "yaml": document,
        }
        return ToolResult(
            value=value,
            raw=dict(value),
            stdout=None,
            stderr="\n".join(errors) or None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        # pyyaml and jsonschema are core dependencies — nothing to probe.
        return CheckResult(ok=True, missing=[])


def make_plugin(runtime: dict[str, Any] | None = None) -> ValidateYamlPlugin:
    return ValidateYamlPlugin(runtime=runtime or {})
