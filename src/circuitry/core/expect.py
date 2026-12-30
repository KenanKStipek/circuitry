"""`expect:` output check shared by `tool` and `use` effects (#273).

Either CEL (`expect: "has(value.prompt_id)"`, or the long form
`{mode: cel, expr: ...}`) evaluated over the effect's own `value` and
`meta`, plus `state` — see `cel_eval.evaluate_cel_expect` for exactly what
those three bindings mean — or model mode (`{mode: model, template: ...}`),
which asks yes/no the same way a model-mode `if` does, on the run's own
adapter/model, and records its tokens.

A false or unreadable expectation never raises past this module: it comes
back as `ExpectResult(passed=False, ...)`, and the caller (`core.tool`,
`core.use`) is the one that turns that into the effect's own failure
(`expect failed: <expr or template summary>`), where `retries` and
`on_error` apply exactly like any other attempt failure.
"""

from __future__ import annotations

from collections.abc import Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass
from typing import Any, Literal

from ..adapters import Adapter
from ..adapters.base import call_generate
from .answers import AnswerParseError, parse_boolean_answer
from .cel_eval import CelEvaluationError, evaluate_cel_expect
from .templates import render_template


@dataclass(frozen=True)
class ExpectDef:
    """`expect:` on a `tool`/`use` effect. A bare CEL string normalizes to
    `mode: cel` at compile time (see `core.compiler._compile_expect`)."""

    mode: Literal["cel", "model"] = "cel"
    expr: str | None = None  # mode: cel
    template: str | None = None  # mode: model


@dataclass(frozen=True)
class ExpectResult:
    passed: bool
    #: What the caller records verbatim at this effect's own `meta.expect`.
    meta: dict[str, Any]


def expect_failure_summary(defn: ExpectDef) -> str:
    """A short description of *defn* for the `expect failed: ...` message."""
    if defn.mode == "cel":
        return defn.expr or ""
    collapsed = " ".join((defn.template or "").split())
    return collapsed if len(collapsed) <= 80 else f"{collapsed[:80]}..."


def evaluate_expect(
    defn: ExpectDef,
    *,
    value: Any,
    meta: dict[str, Any],
    ctx: dict[str, Any],
    adapter: Adapter | None,
    model: str | None,
    timeout_seconds: int | None,
    effect_label: str,
    where: str = "",
) -> ExpectResult:
    """Run *defn* against this effect's own result, once it has one.

    Raises only on a configuration error (`mode: model` with no
    adapter/model available — the compiler already required a `template`
    for that mode, so this is an environment problem, not a document one).
    *where* names the step in a warning about the expression.
    """
    if defn.mode == "model":
        if adapter is None or model is None:
            raise ValueError(
                f"{effect_label}: expect mode 'model' requires the run's "
                "adapter/model, which is not available here."
            )
        # The rendered text is the model's question, so it is prompt text:
        # ``{{x}}`` does not HTML-escape (#925).
        rendered = render_template(
            defn.template or "",
            {**ctx, "value": value, "meta": meta},
            label="expect.template",
            escape=False,
        )
        prompt = (
            "Evaluate the following and respond with ONLY 'yes' or 'no':\n\n"
            f"{rendered}\n\nAnswer (yes/no):"
        )
        res = call_generate(
            adapter,
            model=model, prompt=prompt, timeout_seconds=timeout_seconds
        )
        result_meta: dict[str, Any] = {
            "mode": "model",
            "template": expect_failure_summary(defn),
            "answer": res.text,
            "tokens_sent": res.tokens_sent,
            "tokens_received": res.tokens_received,
        }
        if res.tokens_cached_in is not None:
            result_meta["tokens_cached_in"] = res.tokens_cached_in
        if res.tokens_cache_write is not None:
            result_meta["tokens_cache_write"] = res.tokens_cache_write
        if res.cost_usd is not None:
            result_meta["cost_usd"] = res.cost_usd
        try:
            passed = parse_boolean_answer(res.text or "")
        except AnswerParseError as e:
            result_meta["error"] = str(e)
            result_meta["result"] = False
            return ExpectResult(passed=False, meta=result_meta)
        result_meta["result"] = passed
        return ExpectResult(passed=passed, meta=result_meta)

    expr = defn.expr or ""
    cel_meta: dict[str, Any] = {"mode": "cel", "expr": expr}
    try:
        passed = evaluate_cel_expect(expr, value=value, meta=meta, state=ctx, where=where)
    except CelEvaluationError as e:
        cel_meta["error"] = str(e)
        cel_meta["result"] = False
        return ExpectResult(passed=False, meta=cel_meta)
    cel_meta["result"] = passed
    return ExpectResult(passed=passed, meta=cel_meta)


#: How many of ``meta.attempts`` an earlier run has made, while a ``use`` that went on with
#: them says that it ended. What they spent is in that run's totals.
_earlier_attempts: ContextVar[int] = ContextVar("earlier_attempts", default=0)


@contextmanager
def only_later_attempts(earlier: int) -> Iterator[None]:
    """In here, ``expect_attempts`` leaves the *earlier* ones out."""
    token = _earlier_attempts.set(earlier)
    try:
        yield
    finally:
        _earlier_attempts.reset(token)


def expect_attempts(meta: dict[str, Any]) -> list[dict[str, Any]]:
    """Every ``expect:`` check an effect's ``meta`` shows was run, one dict
    per attempt that had one (#866): ``meta.attempts``' own ``expect``
    entries when there were retries -- the deciding attempt's included, as
    that list's last entry -- else just ``meta.expect`` for a node that
    only ever ran one attempt, which never gets an ``attempts`` list at all
    (see ``docs/orchestration-reference.md``'s "Every attempt").

    Shared by the run's totals (``cli.events``) and a parent ``dynamic``'s
    own token sum (``core.dynamic._sum_tokens``), so both count a retried
    check's spend the same way.
    """
    attempts = meta.get("attempts")
    if isinstance(attempts, list) and (attempts := attempts[_earlier_attempts.get() :]):
        return [
            a["expect"]
            for a in attempts
            if isinstance(a, dict) and isinstance(a.get("expect"), dict)
        ]
    expect = meta.get("expect")
    return [expect] if isinstance(expect, dict) else []
