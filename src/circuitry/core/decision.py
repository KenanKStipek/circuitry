"""``mode: decision``: an ``if`` or ``while`` put to a decision model (#1000).

A decision model answers a yes/no question about a piece of state with the
probability that the answer is yes. The condition is true when that is at
least its ``threshold``.

It is one ``noul`` question of the ``systemone`` tool, asked through the same
plugin: the same request, host settings, limits and checks on the answer. So
it counts as using that tool wherever using it is allowed or refused -- a
server's tool allowlist, a library document's consent, a generated document's
ceiling. :func:`condition_tool` is how a walk over a document sees it, and
:func:`ask_decision` checks all three again right before it asks.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Literal

from .templates import render_template

#: The tool plugin that asks.
DECISION_PROVIDER = "systemone"

#: The question's id in the request. The model never sees it; an error about
#: the answer names it.
QUESTION_ID = "condition"

#: The keys of a condition that only this mode has.
DECISION_KEYS = ("model", "question", "state", "threshold", "criteria")

DEFAULT_THRESHOLD = 0.5

ConditionMode = Literal["model", "cel", "decision"]


@dataclass(frozen=True)
class DecisionDef:
    """What to ask, of which model, and where to cut its answer."""

    model: str
    #: A Mustache template: the yes/no question, or a statement to judge.
    question: str
    #: Any JSON value, with ``{from: ...}`` references and templates in it:
    #: what the question is about.
    state: Any
    #: What a yes (``"true"``) and a no (``"false"``) mean, as templates.
    criteria: Mapping[str, str] | None = None
    threshold: float = DEFAULT_THRESHOLD


@dataclass(frozen=True)
class Decision:
    """A decision model's answer."""

    probability: float
    #: The model that answered: the name the server reports, or the one asked.
    model: str
    tokens_sent: int | None = None
    tokens_received: int | None = None


def condition_mode(condition: Any) -> ConditionMode:
    """An ``if``'s or ``while``'s own ``mode``, ``model`` when it has none."""
    raw = condition.get("mode") if isinstance(condition, Mapping) else None
    mode = str(raw or "model").strip().lower()
    if mode == "cel":
        return "cel"
    return "decision" if mode == "decision" else "model"


def condition_tool(effect: Any) -> str | None:
    """The tool an uncompiled ``if`` or ``loop`` effect's own condition uses."""
    if not isinstance(effect, Mapping):
        return None
    for field in ("if", "while"):
        condition = effect.get(field)
        if isinstance(condition, Mapping) and condition_mode(condition) == "decision":
            return DECISION_PROVIDER
    return None


#: For the ``systemone`` server's answer, a few numbers and no written reply,
#: when the run's adapter has no ``timeout_seconds``.
_DECISION_TIMEOUT_SECONDS = 120


def ask_decision(
    defn: DecisionDef,
    *,
    field: str,
    effect_label: str,
    ctx: dict[str, Any],
    runtime_config: Mapping[str, Any],
    timeout_seconds: int | None,
) -> Decision:
    """Ask *defn*'s question. Anything but a usable answer raises, and the
    condition's own ``on_error`` decides what that means.

    *field* is the condition's key (``if``, ``while``), named in an error
    about what the document wrote.
    """
    from ..allowlist_gate import allowed_tools, require_tool
    from ..capability_gate import require_within_ceiling, without_the_users_addresses
    from ..generated_doc import dispatch_errors
    from ..plugins.capabilities import capabilities_of
    from ..plugins.factory import build_plugin
    from .tool import render_param

    config = dict(runtime_config)
    require_tool(DECISION_PROVIDER, allowed_tools(config))
    require_within_ceiling(
        f"tool '{DECISION_PROVIDER}'", capabilities_of(DECISION_PROVIDER), config
    )
    refused = dispatch_errors(
        provider=DECISION_PROVIDER,
        params={},
        runtime_config=config,
        effect_label=effect_label,
    )
    if refused:
        raise ValueError("; ".join(refused))

    def text(template: str, path: str) -> str:
        # What a model reads: ``{{x}}`` does not HTML-escape (#925).
        return render_template(template, ctx, label=path, escape=False)

    question: dict[str, Any] = {
        "type": "noul",
        "instructions": text(defn.question, f"{field}.question"),
    }
    if defn.criteria is not None:
        question["criteria"] = {
            key: text(value, f"{field}.criteria.{key}")
            for key, value in defn.criteria.items()
        }
    state = render_param(
        defn.state, ctx, path=f"{field}.state", label=lambda path: path, text=text
    )

    with without_the_users_addresses(config):
        result = build_plugin(plugin_name=DECISION_PROVIDER, runtime=config).execute(
            params={"model": defn.model, "state": state, "questions": {QUESTION_ID: question}},
            timeout_seconds=(
                _DECISION_TIMEOUT_SECONDS if timeout_seconds is None else timeout_seconds
            ),
        )
        if not result.ok:
            raise RuntimeError(result.stderr or f"{DECISION_PROVIDER} gave no answer")
    answered_by = result.raw.get("model")
    return Decision(
        probability=float(result.value[QUESTION_ID]["noul"]),
        model=answered_by if isinstance(answered_by, str) else defn.model,
        tokens_sent=result.tokens_sent,
        tokens_received=result.tokens_received,
    )


#: What ``meta`` of an ``if`` or a ``while`` loop says of the answer to its question.
_ANSWER = ("condition_result", "answer", "probability", "adapter", "model")
_TOKENS = ("tokens_sent", "tokens_received", "tokens_cached_in", "tokens_cache_write")


def forget_question(meta: dict[str, Any], *, keeps_answer: bool = False) -> None:
    """An ``if`` or a loop begins with the *meta* of an earlier run or pass. What that
    one was told isn't this one's, also when this one ends before it is told anything,
    or doesn't ask any more. *keeps_answer*: it goes on after the same question. The
    tokens aren't spent again either way."""
    for name in _TOKENS:
        meta.pop(name, None)
        meta.pop(f"{name}_total", None)
    if not keeps_answer:
        for name in _ANSWER:
            meta.pop(name, None)


def decision_meta(defn: DecisionDef, decision: Decision | None) -> dict[str, Any]:
    """What a condition's node records of its last question; *decision* is
    ``None`` when that had no usable answer."""
    return {
        "probability": decision.probability if decision is not None else None,
        "threshold": defn.threshold,
        "model": decision.model if decision is not None else defn.model,
    }


def probability_inputs(defn: DecisionDef, decision: Decision | None) -> dict[str, Any]:
    """What the ``decision`` line of ``--events`` says decided it."""
    return {
        "probability": decision.probability if decision is not None else None,
        "threshold": defn.threshold,
    }
