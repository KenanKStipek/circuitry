"""Validate Circuitry orchestration YAML — structural checks + compiler, no LLM.

This is the deterministic half of any orchestration that *writes*
orchestrations (see ``curation/agents/wizard.yml``): a model drafts YAML,
this plugin says whether the draft is real, and the errors it returns are
specific enough to feed straight back into a revision prompt.

``ToolResult.value``::

    {"ok": bool, "errors": [str], "yaml": str}

``yaml`` echoes the cleaned document that was actually validated, so a
revision step can feed the exact text back to the model alongside the errors
without having to re-derive it.

``ToolResult.ok`` (distinct from ``value["ok"]``) stays ``True`` whenever
the plugin itself ran — an invalid document is a successful validation, not
a tool failure, so ``on_error`` never fires for one. Check ``value["ok"]``.
``exit_code`` is always ``None``; this plugin issues no process.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from ..core.document_check import structural_errors
from ..core.yaml_load import load_yaml
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Param, ToolParams

_DEFAULT_MAX_ERRORS = 20


def _validate_document(document: str, *, run_compile: bool) -> list[str]:
    """Return human-readable errors for *document*. Empty list means valid."""
    import yaml as _yaml

    if not document.strip():
        return ["Empty document — expected a Circuitry orchestration YAML."]

    try:
        parsed = load_yaml(document)
    except _yaml.YAMLError as exc:
        return [f"YAML parse error: {exc}"]

    if not isinstance(parsed, dict):
        return [
            (
                "Orchestration must be a YAML mapping with an 'effects' key, "
                f"got {type(parsed).__name__}."
            )
        ]
    if "effects" not in parsed:
        return ["Orchestration is missing the required top-level 'effects' key."]

    # The same gate ``cof check``, ``cof run`` and ``use: inline`` apply, so a
    # draft this tool passes is one the runtime will load.
    errors = structural_errors(parsed)
    if errors:
        return [str(error) for error in errors]

    if run_compile:
        # The compiler enforces what the schema cannot: duplicate sibling
        # names, reserved iter_N names, per-type required-field combinations.
        from ..core.compiler import compile_orchestration

        try:
            compile_orchestration(orch=parsed, root_name="prime")
        except Exception as exc:
            return [f"Compile error: {exc}"]

    return []


PARAMS = ToolParams(
    group="Values and text",
    about="Checks a Circuitry document.",
    takes=(
        Param("yaml", "text", "The document. A text with nothing in it is a document with an error, not a mistake in the step.", needed=True),
        Param("strip_fences", "bool", "Takes away the marks that a model often puts around YAML (three backticks, and lone `---` lines).", default=True),
        Param("compile", "bool", "Checks the meaning too, for instance that no two steps have the same name, and not only the form.", default=True),
        Param("max_errors", "int", "How many errors to give at most.", default=_DEFAULT_MAX_ERRORS),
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

        errors = _validate_document(
            document,
            run_compile=_as_bool(params.get("compile"), default=True),
        )
        if len(errors) > limit:
            hidden = len(errors) - limit
            errors = [*errors[:limit], f"... and {hidden} more error(s)."]

        value: dict[str, Any] = {
            "ok": not errors,
            "errors": errors,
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


def make_plugin() -> ValidateYamlPlugin:
    return ValidateYamlPlugin()
