#!/usr/bin/env python3
"""Generate electricity-cel's golden corpus from Circuitry's real CEL evaluator.

Every case's expected outcome comes from actually calling
``circuitry.core.cel_eval.evaluate_cel``/``evaluate_cel_expect`` (`cel-python`
underneath) against a synthetic ``state``/``value``/``meta`` -- not a
hand-written guess -- so the corpus is the empirical record DESIGN.md
§7.2 and issue #379 ask for: what `cel-python` actually does for the type
mapping, heterogeneous equality, the naive/aware datetime split, and the
absent-path convention.

Every case's inputs and expressions are synthetic, written for the rules
in `electricity/DESIGN.md` §7.2 and `electricity/docs/spec/runtime-
semantics.md` §4 -- nothing is copied from a real orchestration.

Tagged value encoding: the same small scheme as
`generate_value_corpus.py` (bytes as hex, floats as raw bits, dicts as
``[key, value]`` pairs, dates/date-times as ISO text plus a separate
offset) -- defined again here rather than imported, so this generator
has no dependency on another script.

Error cases record the exact exception text only when it is Circuitry's
own wording (`core/cel_eval.py`'s own messages for an empty expression, a
too-long expression, or an unresolved `strict: true` path) -- anything
sourced from `cel-python`/`lark` itself only has to fail at the same
place with a non-empty message (DESIGN.md §1, §12), so those cases carry
no expected text at all, just "this must raise".

Must be run with Python 3.11 (`actions/setup-python`
3.11 in CI). Usage: python3 generate_cel_corpus.py [--check]
"""

from __future__ import annotations

import datetime
import json
import struct
import sys
from pathlib import Path
from typing import Any

import re2

from circuitry.core.cel_eval import (
    MAX_CEL_NESTING_DEPTH,
    CelEvaluationError,
    evaluate_cel,
    evaluate_cel_expect,
    evaluate_cel_names,
    evaluate_cel_value,
    unset_path,
)

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "electricity-cel"
    / "tests"
    / "golden"
    / "corpus.json"
)

#: Distinguishes "not passed" (default to ``{}``) from an explicit
#: ``None`` for `expect()`'s ``value``/``meta``/``state`` -- a few cases
#: (null ordering) need the latter to actually reach `_to_cel` as CEL
#: `null`, not be silently defaulted away.
_UNSET = object()


# ---------------------------------------------------------------------
# Tagged encoding (see generate_value_corpus.py for the same scheme)
# ---------------------------------------------------------------------


def _matched(texts: list[str], pattern: str) -> dict[str, Any]:
    """The state for a case of ``matches()``: with how many of *texts* cof finds a
    match in, so that a wrong pick in the other engine makes the case false."""
    options = re2.Options()
    options.log_errors = False
    try:
        many = sum(re2.compile(pattern, options).search(text) is not None for text in texts)
    except re2.error:
        many = -1  # Never read: matches() fails.
    return {"texts": texts, "pattern": pattern, "many": many}


def encode(value: object) -> dict:
    if value is None:
        return {"t": "none"}
    if isinstance(value, bool):
        return {"t": "bool", "v": value}
    if isinstance(value, int):
        return {"t": "int", "v": str(value)}
    if isinstance(value, float):
        bits = struct.unpack("<Q", struct.pack("<d", value))[0]
        return {"t": "float", "bits": format(bits, "016x")}
    if isinstance(value, str):
        return {"t": "str", "v": value}
    if isinstance(value, (bytes, bytearray)):
        return {"t": "bytes", "v": bytes(value).hex()}
    if isinstance(value, list):
        return {"t": "list", "v": [encode(item) for item in value]}
    if isinstance(value, dict):
        return {"t": "dict", "v": [[encode(k), encode(v)] for k, v in value.items()]}
    if isinstance(value, datetime.datetime):
        naive = value.replace(tzinfo=None)
        offset = value.utcoffset()
        return {
            "t": "datetime",
            "naive": naive.isoformat(timespec="microseconds"),
            "offset_seconds": None if offset is None else round(offset.total_seconds()),
        }
    if isinstance(value, datetime.date):
        return {"t": "date", "v": value.isoformat()}
    raise TypeError(f"no tagged encoding for {type(value)!r}")


# ---------------------------------------------------------------------
# Case builders -- the expected outcome always comes from a real call
# ---------------------------------------------------------------------


def _outcome(call: Any) -> dict:
    try:
        result = call()
    except CelEvaluationError:
        return {"kind": "error", "message": None}
    return {"kind": "ok", "result": result}


def _outcome_exact(call: Any) -> dict:
    try:
        result = call()
    except CelEvaluationError as exc:
        return {"kind": "error", "message": str(exc)}
    return {"kind": "ok", "result": result}


def condition(
    expr: str,
    state: dict,
    *,
    strict: bool = False,
    exact_error: bool = False,
) -> dict:
    def call() -> bool:
        return evaluate_cel(expr, state, strict=strict)

    outcome = _outcome_exact(call) if exact_error else _outcome(call)
    try:
        named_path = unset_path(expr, state, strict=strict)
    except CelEvaluationError:
        # Only meaningful when the rule actually decided the result
        # (`outcome` is `{"kind": "ok", "result": False}` because of
        # it) -- any other failure, strict or not, has no path to pin.
        named_path = None
    return {
        "mode": "condition",
        "expr": expr,
        "strict": strict,
        "state": encode(state),
        "outcome": outcome,
        "unset_path": named_path,
    }


def divergent_condition(
    expr: str,
    state: dict,
    *,
    electricity_result: bool,
    strict: bool = False,
) -> dict:
    """A documented, permanent divergence (issue #400): both engines
    evaluate *expr* without ever raising, but to different `bool`
    results -- the one case shape `condition`/`expect` above can't
    express, since each only pins what *one* side's own outcome is.
    *electricity_result* is this crate's own, hand-stated outcome,
    checked against the real Rust evaluator by `golden_corpus.rs`
    itself; the Python side is never hand-written -- `python_result`
    still comes from an actual call into `evaluate_cel`, which this
    function asserts succeeds (a case written with this helper is, by
    definition, one where Circuitry itself never raises). Also asserts
    *python_result* actually differs from *electricity_result* -- a
    case where both engines agree, written with this helper by mistake,
    would otherwise pass silently rather than failing loudly: that
    shape belongs to `condition()`, not this one.
    """
    python_result = evaluate_cel(expr, state, strict=strict)
    if python_result == electricity_result:
        raise ValueError(
            f"divergent_condition({expr!r}, ...): both engines agree "
            f"({python_result!r}) -- this isn't a divergence, use condition() instead"
        )
    return {
        "mode": "condition",
        "expr": expr,
        "strict": strict,
        "state": encode(state),
        "outcome": {
            "kind": "both",
            "python_result": python_result,
            "electricity_result": electricity_result,
        },
    }


def kept(expr: str, state: dict, *, names: bool = False) -> dict:
    """What the ``cel`` tool gives for *expr*, or with *names* the ``when`` of a
    form, where each key of *state* is a name."""

    def call() -> dict:
        return encode(evaluate_cel_names(expr, state) if names else evaluate_cel_value(expr, state))

    outcome = _outcome_exact(call)
    if outcome["kind"] == "ok":
        outcome["kind"] = "kept"
    return {
        "mode": "names" if names else "value",
        "expr": expr,
        "state": encode(state),
        "outcome": outcome,
    }


def expect(
    expr: str,
    *,
    value: object = _UNSET,
    meta: object = _UNSET,
    state: object = _UNSET,
    exact_error: bool = False,
) -> dict:
    value = {} if value is _UNSET else value
    meta = {} if meta is _UNSET else meta
    state = {} if state is _UNSET else state
    make_outcome = _outcome_exact if exact_error else _outcome
    outcome = make_outcome(
        lambda: evaluate_cel_expect(expr, value=value, meta=meta, state=state)
    )
    return {
        "mode": "expect",
        "expr": expr,
        "state": encode(state),
        "value": encode(value),
        "meta": encode(meta),
        "outcome": outcome,
    }


# ---------------------------------------------------------------------
# The corpus itself
# ---------------------------------------------------------------------


def _nested_list(depth: int) -> Any:
    """*depth* singleton lists deep, bottoming out at a truthy leaf.

    Pairs with a `state[0][0]...` expression of the same *depth*: each
    `[0]` unwraps exactly one level.
    """
    value: Any = True
    for _ in range(depth):
        value = [value]
    return value


def _nested_dict(depth: int) -> Any:
    """*depth* levels of `{"a": ...}` deep, bottoming out at a truthy leaf.

    Pairs with a `state.a.a...` expression of the same *depth*: each
    `.a` descends exactly one level.
    """
    value: Any = True
    for _ in range(depth):
        value = {"a": value}
    return value


def build_corpus() -> list[dict]:
    cases: list[dict] = []

    # --- Basic correctness, nested paths, operators -------------------
    cases += [
        condition("state.input.ok == true", {"input": {"ok": True}}),
        condition("state.input.ok == true", {"input": {"ok": False}}),
        condition("state.prime.get_role.value == 'admin'", {"prime": {"get_role": {"value": "admin"}}}),
        condition("size(state.items) >= 1", {"items": [1, 2, 3]}),
        condition("size(state.items) >= 1", {"items": []}),
        condition("state.a == true && state.b == true", {"a": True, "b": True}),
        condition("state.a == true || state.b == true", {"a": False, "b": True}),
        condition("state.status != 'ok'", {"status": "error"}),
        condition("state.msg == 'done!'", {"msg": "done!"}),
        condition("true", {}),
        condition("false", {}),
        condition("1 == 1", {}),
        condition("state.a.b.c.d.e.f == 42", {"a": {"b": {"c": {"d": {"e": {"f": 42}}}}}}),
    ]

    # --- Fail-loud: own messages, exact text ---------------------------
    cases += [
        condition("", {}, exact_error=True),
        condition("   ", {}, exact_error=True),
        condition("state.x == 'a'" + " && state.x == 'a'" * 500, {"x": "a"}, exact_error=True),
        expect("", exact_error=True),
    ]

    # --- Fail-loud: third-party text, just "must raise" -----------------
    cases += [
        condition("state.a ==", {"a": 1}),
        condition("size(state.input.n) == 1", {"input": {"n": 3}}),
    ]

    # --- Undeclared references (#658): Circuitry's own one-line text,
    # never cel-python's activation repr -- exact, not third-party.
    cases += [
        condition("size(state.a) > nope(1)", {"a": [1]}, exact_error=True),
        condition("nope(state.a)", {"a": 1}, exact_error=True),
        condition("unit == 1", {}, exact_error=True),
        condition("'a'.nope() == 1", {}, exact_error=True),
        condition("[1, 2].map(i, unit.text) == ['a', 'a']", {}, exact_error=True),
        condition("{'first': unit.text} == {'first': 'a'}", {}, exact_error=True),
        expect("nope(value)", value=1, exact_error=True),
    ]

    # --- Absent state is false by rule, not an error --------------------
    cases += [
        condition("state.nonexistent.key == 'x'", {}),
        condition("state.prime.a.value.count == 2", {"prime": {"a": {"value": None}}}),
        condition("size(state.prime.a.value) > 0", {"prime": {"a": {"value": None}}}),
        condition("state.prime.typo.value == 1", {}),
        condition("state.a.n == 0", {"a": {"n": 0, "s": "", "l": [], "b": False}}),
        condition("state.a.s == ''", {"a": {"n": 0, "s": "", "l": [], "b": False}}),
        condition("size(state.a.l) == 0", {"a": {"n": 0, "s": "", "l": [], "b": False}}),
        condition("state.a.b == false", {"a": {"n": 0, "s": "", "l": [], "b": False}}),
    ]

    # --- has() --------------------------------------------------------
    cases += [
        condition("has(state.input.name)", {"input": {"name": "x"}}),
        condition("has(state.input.name)", {"input": {}}),
        condition("has(state.input.n) && state.input.n > 1", {"input": {"n": 5}}),
        condition("has(state.input.n) && state.input.n > 1", {"input": {}}),
        condition("!has(state.input.n) || state.input.n > 1", {"input": {}}),
        # A doubly-missing path: `input` itself is absent, not just `n`.
        condition("!has(state.input.n) || state.input.n > 1", {}),
        condition("has(state.input.n)", {}),
        # A patched clone of `state` to make a prior `has()` gracious would
        # leak into this second, longer `has()` read of the same prefix
        # (issue #379): cel-python's own `has()` is "the
        # argument evaluated without error", never conjured data.
        condition("!has(state.a.b) || has(state.a.b.c)", {}),
        condition("has(state.a.b) || has(state.a.b.c)", {}),
        # `has()` through a non-map value partway down the chain (a
        # disabled node writes `{"value": None}`): cel-python's `has()`
        # reports `False`, not an evaluation error.
        condition(
            "has(state.prime.x.value.price)",
            {"prime": {"x": {"value": None}}},
        ),
    ]

    # --- Negation / ternary -------------------------------------------
    cases += [
        condition("!state.prime.x.value", {"prime": {"x": {"value": False}}}),
        condition("!!state.prime.x.value", {"prime": {"x": {"value": True}}}),
        condition(
            "(state.input.ok ? state.input.a : state.input.b) == 1",
            {"input": {"ok": True, "a": 1, "b": 2}},
        ),
        condition(
            "(state.input.ok ? state.input.a : state.input.b) == 2",
            {"input": {"ok": False, "a": 1, "b": 2}},
        ),
    ]

    # --- Macros ---------------------------------------------------------
    macro_ctx = {"input": {"items": [1, 2, 3], "empty": []}}
    cases += [
        condition("state.input.items.all(i, i > 0)", macro_ctx),
        condition("state.input.items.all(i, i > 1)", macro_ctx),
        condition("state.input.items.exists(i, i == 3)", macro_ctx),
        condition("state.input.items.exists(i, i == 9)", macro_ctx),
        condition("state.input.items.exists_one(i, i > 2)", macro_ctx),
        condition("state.input.items.exists_one(i, i > 1)", macro_ctx),
        condition("size(state.input.items.map(i, i * 2)) == 3", macro_ctx),
        condition("size(state.input.items.filter(i, i > 1)) == 2", macro_ctx),
        condition("state.input.empty.all(i, i > 0)", macro_ctx),
        condition("state.input.rows.exists(r, r.n > 4)", {"input": {"rows": [{"n": 1}, {"n": 5}]}}),
        # cel-python's own `map` macro raises on the three-argument form
        # (`target.map(x, predicate, transform)`) that the underlying
        # `cel` crate's copied expander would otherwise accept
        # (electricity-cel's `macros` module docs, issue #379): a real
        # third-party failure (an undeclared-reference error once
        # evaluated, not a parse-time rejection), not Circuitry's own
        # wording, so no exact message.
        condition("state.l.map(x, x > 1, x * 10) == [20]", {"l": [1, 2]}),
    ]

    # --- Heterogeneous equality (cel-spec #103) -------------------------
    cases += [
        condition("1 == true", {}),
        condition("1 != true", {}),
        condition("state.input.n == state.input.flag", {"input": {"n": 1, "flag": True}}),
        condition("'1' == 1", {}),
        condition("1 == 1.0", {}),
        condition("1 == 1u", {}),
        condition("state.input.a == [1, 2]", {"input": {"a": [1, 2], "m": {"k": "v"}}}),
        condition("state.input.m == {'k': 'v'}", {"input": {"a": [1, 2], "m": {"k": "v"}}}),
    ]

    # --- Standard functions ----------------------------------------------
    std_ctx = {"input": {"s": "abc", "l": [1, 2], "m": {"a": 1, "b": 2, "c": 3}, "n": 7, "sn": "42"}}
    cases += [
        condition("size(state.input.s) == 3", std_ctx),
        condition("size(state.input.l) == 2", std_ctx),
        condition("size(state.input.m) == 3", std_ctx),
        condition("string(state.input.n) == '7'", std_ctx),
        condition("int(state.input.sn) == 42", std_ctx),
        condition("state.input.s.startsWith('a')", std_ctx),
        condition("'bc' in state.input.l.map(x, string(x))", std_ctx),
        # What has a text, and which (#1232).
        condition("string(state.input.b) == 'true'", {"input": {"b": True}}),
        condition("string(1 == 2) == 'false'", {}),
        condition("string(state.input.f) == '2'", {"input": {"f": 2.0}}),
        condition("string(state.input.f) == '-0'", {"input": {"f": -0.0}}),
        condition("string(state.input.f) == '1000000000000000000000'", {"input": {"f": 1e21}}),
        condition("string(state.input.f) == '0.0000001'", {"input": {"f": 1e-7}}),
        condition("string(null) == 'None'", {}),
        condition("string(state.input.l) == '[1, 2]'", {"input": {"l": [1, 2]}}),
        condition("state.input.n == 9223372036854775808", {"input": {"n": 1}}),
        condition(
            "state.input.greeting.startsWith('hello')",
            {"input": {"greeting": "hello world"}},
        ),
        condition(
            "state.input.greeting.contains('lo wo')",
            {"input": {"greeting": "hello world"}},
        ),
        condition(
            "state.input.greeting.matches('^h.*d$')",
            {"input": {"greeting": "hello world"}},
        ),
        condition("'a' in state.input.items", {"input": {"items": ["a", "b"]}}),
    ]

    # --- matches(), whose patterns are RE2's (issue #1264) -----------------
    texts = ["Zo\u00eb", "\u0661\u0662", "\u00a0", "a\u00e9b", "k", "\u212a", "a{,2}", "[&]", "<a", "\n", "\v", ""]
    patterns = [
        # ASCII only, by themselves and in a class, and their opposites.
        r"^\w+$", r"^\W+$", r"\W", r"^\d+$", r"^\D+$", r"\s", r"^\S+$", r"o\b", r"o\B", r"a\b", r"b\B", r"\B",
        r"^[\w]+$", r"[^\w]", r"^[\W]+$", r"[^\W]", r"^[\d-]+$", r"[^\d]", r"[\D]", r"[\s]", r"[^\s]", r"^[^\S]$",
        r"(?i)^\w$", r"(?i)^\W$", r"(?i)^[^\W\d]$", r"^[[:alpha:]]+$", r"[[:^alpha:]]", r"[[:space:]]",
        # The rest of a pattern goes by characters.
        r"^Zo.$", r"^Zo\C\C$", r"(?i)zo\u00cb".replace(r"\u00cb", "\u00cb"), r"(?i)^k$", r"^\pL+$", r"^\p{L}+$",
        r"^\p{^L}+$", r"\p{Nd}", r"\p{Arabic}|\p{Lu}", r"^[\w\p{L}]+$",
        # What looks like something else in another syntax.
        r"a{,2}", r"^a{$|{", r"\Q{,\E", r"\Q{,", r"\<a", r"[a-z&&[&]]", r"[&&k]", r"[[a]", r"[]&]", r"\x{6b}|\x6B", r"\153",
        r"(?P<n>k)|(?<m>Z)", r"a||b", r"(|x)", r"^(?i:K)$", r"(?s).", r"(?m)^$", r"(?U)a+", r"k(?i)*", r"^(k{2}){0}$",
        # What RE2 refuses.
        r"(k", r"k)", r"[k", r"*", r"k**", r"k{2}{2}", r"k{1001}", r"(k{100}){11}", r"k{2,1}", r"(?x)k", r"(?=k)", r"(k)\1",
        r"\Z", r"\h", r"\u006b", r"\p{Letter}", r"\p{Grek}", r"\p{greek}", r"[z-a]", r"[[:foo:]]", r"[\b]", r"\x{110000}", "\\",
    ]
    cases += [
        condition("size(state.texts.filter(t, t.matches(state.pattern))) == state.many", state)
        for pattern in patterns
        for state in (_matched(texts, pattern),)
    ]
    cases += [
        condition("matches(state.text, state.pattern)", {"text": text, "pattern": r"\w"})
        for text in texts
    ]

    # --- Whole and decimal numbers, and what isn't one (#1237) ------------
    seven = {"input": {"passed": 7, "f": 2.5, "zero": 0.0}}
    cases += [
        condition("state.input.passed / 10.0 > 0.5", seven, exact_error=True),
        condition("10.0 / state.input.passed > 0.5", seven, exact_error=True),
        condition("7u / 100.0 > 0.0", {}, exact_error=True),
        condition("state.input.passed % 2.0 == 1.0", seven, exact_error=True),
        condition("state.input.passed + state.input.f > 9.0", seven, exact_error=True),
        condition("double(state.input.passed) / 10.0 > 0.5", seven),
        condition("7 / 2 == 3 && -7 / 2 == -3 && -7 % 2 == -1", {}),
        condition("-1.0 / state.input.zero > 0.0", seven),
        condition("-1.0 / state.input.zero < 0.0", seven),
        condition("1.0 / -0.0 < 0.0", {}),
        condition("0.0 / state.input.zero > 1.0", seven),
        condition("0.0 / 0.0 == 0.0 / 0.0", {}),
        condition("0.0 / 0.0 != 0.0 / 0.0", {}),
        condition("(0.0 / 0.0) in [0.0 / 0.0]", {}),
        condition("string(0.0 / 0.0) == 'NaN' && string(-1.0 / 0.0) == '-inf'", {}),
        condition("'a' / 0.0 > 1.0", {}),
        condition("false && int(1.0 / 0.0) > 1", {}),
        condition("has(int(1.0 / 0.0))", {}),
        condition("2 == 1.0 + 1.0", {}),
        condition("2 != 1.0 + 1.0", {}),
        condition("type(1.0 + 1.0) == double && type('a' + 'b') == string", {}),
        condition("string(duration('1.5s')) == '1.5s'", {}),
        condition("string(duration('-0.25s')) == '-0.25s'", {}),
        condition("string(duration('1h30m')) == '5400s'", {}),
        condition("string(duration('0s')) == '0s'", {}),
        # Seconds since 1970, and the forms of a time and of a duration (#1268).
        condition("timestamp(0) == timestamp('1970-01-01T00:00:00Z')", {}),
        condition("string(timestamp(-1)) == '1969-12-31T23:59:59Z'", {}),
        condition("string(timestamp(253402300799)) == '9999-12-31T23:59:59Z'", {}),
        condition("timestamp(253402300800) == timestamp(0)", {}),
        condition("timestamp(-62135596801) == timestamp(0)", {}),
        condition("timestamp(state.at) == timestamp('2026-01-02T03:04:05Z')", {"at": 1767323045}),
        condition("timestamp(5u) == timestamp(5)", {}),
        condition("timestamp(5.0) == timestamp(5)", {}),
        condition("timestamp(true) == timestamp(1)", {}),
        condition("timestamp('2026-01-02t03:04:05z') == timestamp('2026-01-02 03:04:05Z')", {}),
        condition("timestamp('0001-01-01T00:00:00+01:00') < timestamp(0)", {}),
        condition("duration('0') == duration('0s') && duration('-0') == duration('0s')", {}),
        condition(
            "string(timestamp('2026-01-02T03:04:05.5Z')) == '2026-01-02T03:04:05.5Z'", {}
        ),
        condition(
            "string(timestamp('2026-01-02T01:04:05+02:00')) == '2026-01-01T23:04:05Z'", {}
        ),
        # A type isn't a text, wherever it is.
        condition("type(1) == 'int'", {}),
        condition("type(1) != 'int'", {}),
        condition("'int' in [type(1)]", {}),
        condition("[type(1)] == ['int']", {}),
        condition("[type(1)] == [int] && type(1) in [int] && type(1) == type(2)", {}),
        condition("type([type(1)][0]) == type", {}),
        condition("type(1) < 'z'", {}, exact_error=True),
        condition("{'int': true}[type(1)]", {}),
        # Two `!` don't cancel each other for what isn't true or false.
        condition("!!'a'", {}),
        condition("!!state.input.passed", seven),
        condition("!!true && !!!false && !(!true)", {}),
        condition("--'a' == 'a'", {}),
        condition("--state.input.passed == 7 && ---1 == -1", seven),
    ]

    # --- String literals are data, not rewritten paths -------------------
    cases += [
        condition("state.input.msg == 'state.x.y'", {"input": {"msg": "state.x.y"}}),
        condition(
            "state.input.msg == 'a && b || !c ? d : e'",
            {"input": {"msg": "a && b || !c ? d : e"}},
        ),
        condition("state.a == 'state.b.c'", {"a": "state.b.c", "b": {"c": "unrelated"}}),
        condition('state.a == "state.b.c"', {"a": "state.b.c"}),
        condition(r"state.a == 'it\'s state.b.c'", {"a": "it's state.b.c"}),
        condition(
            "state.a == 'state.b.c' && state.x == 1",
            {"a": "state.b.c", "x": 1},
        ),
    ]

    # --- strict: true ----------------------------------------------------
    cases += [
        condition("state.prime.tick.value.price <= 10", {}, strict=True, exact_error=True),
        condition(
            "state.prime.tick.value.price <= 10",
            {"prime": {"tick": {"value": None}}},
            strict=True,
            exact_error=True,
        ),
        condition(
            "state.prime.tick.value.price <= state.input.stop",
            {"prime": {"tick": {"value": {"price": 9}}}, "input": {"stop": 10}},
            strict=True,
        ),
        condition("state.prime.tick.value.price <= 10", {}, strict=False),
        # Circuitry's own strict message is built with Python's `repr()`
        # (`{expr!r}`/`{unresolved!r}`), not a bare `'...'` wrap: a `'` in
        # the expression switches to double quotes (issue #379).
        condition(
            "state.prime.tick.value == 'open'", {}, strict=True, exact_error=True
        ),
    ]

    # --- whole numbers at the ends of CEL's 64 bits and outside of them, which are
    # doubles there (issue #1336)
    for number in (
        2**63 - 1,
        2**63,
        -(2**63),
        -(2**63) - 1,
        2**64,
        12345678901234567891,
        10**30,
        10**400,
        -(10**400),
    ):
        state = {"n": number, "l": [1, number], "m": {"a": number}, "k": {number: 1, "a": 2}}
        in_every_place = [
            "1 + 1 == 2",
            "@n == @l[1]",
            "@n < 1.5",
            "@n in [1, 2.0]",
            "has(@m.a)",
            "size(@k) == 1",
            "int(@n) == 1",
        ]
        in_conditions = [
            "@n == 1",
            "@n != @m.a",
            "1 <= @n",
            "@n > 9223372036854775807",
            "@n >= 1.2e19",
            "@n in @l",
            "1 in @l",
            "@l.exists(x, x > 1e18)",
            "@l == [1, @n]",
            "has(@m.b)",
            "@m.a == null",
            "double(@n) * 2.0 < 0.0",
            "type(@n) == double",
            "'a' in @k && @k.a == 2",
            "@n.a == 1",
            "@n",
        ]
        results = [
            "@n",
            "[@l[0], {'x': @m}]",
            "@l[0]",
            "@k",
            "@n > 1.0",
            "double(@n) / 1e18",
            "-double(@n)",
            "string(@n)",
            "string(double(@n))",
            "int(@n)",
        ]

        def read_by(text: str, state: dict = state) -> dict:
            read = {key: value for key, value in state.items() if f"@{key}" in text}
            return read or {"n": state["n"]}

        cases += [
            condition(text.replace("@", "state."), read_by(text), exact_error=True)
            for text in in_every_place + in_conditions
        ]
        cases += [
            expect(text.replace("@", "value."), value=read_by(text), state={"n": number}, exact_error=True)
            for text in in_every_place
        ]
        cases += [
            kept(text.replace("@", ""), read_by(text), names=True)
            for text in [*in_every_place, "@n"]
            if "has(" not in text
        ]
        cases += [kept(text.replace("@", "state."), read_by(text)) for text in results]
        cases += [kept("state", state), expect("value == 2", value=2, meta=state)]
        if number > 0:
            cases.append(kept("uint(state.n)", {"n": number}))
    cases += [
        condition("state.n == null", {"n": 10**20}),
        condition("state.input.ok == true", {"n": 10**20, "input": {"ok": True}}),
    ]
    near = {"low": -(2**63), "lower": -(2**63) - 1, "one": 2**64, "other": 2**64 + 1, "f": 1.2e19}
    cases += [
        # The lowest whole number is itself, also where the one below it is read.
        kept("[state.low, state.lower][0]", near),
        kept("[state.one, state.lower]", near),
        kept("[state.other, state.one][0]", near),
        # A double that was one before, and one that is calculated.
        kept("state.f", near),
        kept("[state.one > state.f, 1e30]", near),
        kept("uint(state.f)", near),
        kept("uint(1e30)", {}),
        kept("uint(-1.0)", {}),
        kept("int(0.0 / 0.0)", {}),
        kept("int(-9223372036854775808.0)", {}),
        kept("int(9223372036854774784.0)", {}),
        kept("state.n", {"n": 10**39}),
        kept("state.n", {"n": -(10**40)}),
    ]
    # Written in the expression, they are an error.
    cases += [
        condition(text, {}, exact_error=True)
        for text in (
            "1 == 9223372036854775808",
            "-9223372036854775809 < 0",
            "[1, -12000000000000000000] == []",
            "1 - 12000000000000000000 == 0",
            "1-12345678901234567890 == 0",
            "'é' == ''\n || 0x8000000000000000 == 1",
            "18446744073709551616u == 1u",
            f"1{'0' * 30} == 1",
            f"1{'0' * 400} == 1",
            f"2 == 1{'0' * 20} || 1{'0' * 19} == 2",
        )
    ]

    # --- numbers of two kinds compare on the number line, in either order ------------------------
    cases += [
        condition("state.n < 1.5", {"n": 1}),
        condition("state.n > 1.5", {"n": 1}),
        condition("1.5 > state.n", {"n": 1}),
        condition("1.5 < state.n", {"n": 1}),
        condition("state.n < 2", {"n": 1}),
        condition("state.n < 2u", {"n": 1}),
        condition("2 < 1u", {}),
        condition("1u < 2", {}),
    ]
    # Two different numbers that are the same double, the largest ones, and what
    # has no place on the line or is at its ends (issue #1263).
    two_kinds = [
        ("9007199254740993", "9007199254740992.0"),
        ("9007199254740992", "9007199254740992.0"),
        ("9007199254740993u", "9007199254740992.0"),
        ("-9007199254740993", "-9007199254740992.0"),
        ("9223372036854775807", "9223372036854775808.0"),
        ("-9223372036854775808", "-9223372036854775808.0"),
        ("18446744073709551615u", "18446744073709551616.0"),
        ("9223372036854775807", "9223372036854775808u"),
        ("-1", "18446744073709551615u"),
        ("0", "-0.0"),
        ("1", "0.0 / 0.0"),
        ("1u", "0.0 / 0.0"),
        ("9223372036854775807", "1.0 / 0.0"),
        ("-9223372036854775808", "-1.0 / 0.0"),
        ("18446744073709551615u", "1.0 / 0.0"),
    ]
    cases += [
        condition(f"{left} {operator} {right}", {})
        for one, other in two_kinds
        for left, right in ((one, other), (other, one))
        for operator in ("<", "<=", ">", ">=", "==", "!=")
    ]
    cases += [
        condition("state.score >= 0.8", {"score": 1}),
        condition("state.score >= 0.8", {"score": 0}),
        condition("[0.9, 1, 2u].all(x, x >= 0.8) && [0.9, 1, 2u].all(x, 0.8 <= x)", {}),
        condition("1 in [1.0]", {}),
        condition("state.n in [0.5, 1, 2.0]", {"n": 2}),
        condition("2.5 in [1, 2]", {}),
        condition("1.0 in {1: 'a'}", {}),
        condition("1 in ['a', 2.0]", {}, exact_error=True),
        condition("[1] in [[1.0]]", {}, exact_error=True),
        condition("1 < true", {}, exact_error=True),
    ]

    # --- bytes -------------------------------------------------------------
    cases += [
        condition("state.a == b'abc'", {"a": b"abc"}),
        condition("state.a == state.b", {"a": b"abc", "b": b"abd"}),
        condition("size(state.a) == 3", {"a": b"abc"}),
    ]

    # --- datetimes: naive vs aware never diverge inside CEL -----------------
    naive_10 = datetime.datetime(2020, 1, 1, 10, 0, 0)  # noqa: DTZ001
    aware_10_utc = datetime.datetime(2020, 1, 1, 10, 0, 0, tzinfo=datetime.timezone.utc)
    aware_15_plus5 = datetime.datetime(
        2020, 1, 1, 15, 0, 0, tzinfo=datetime.timezone(datetime.timedelta(hours=5))
    )
    aware_15_plus1 = datetime.datetime(
        2020, 1, 1, 15, 0, 0, tzinfo=datetime.timezone(datetime.timedelta(hours=1))
    )
    cases += [
        condition("state.a == state.b", {"a": naive_10, "b": aware_10_utc}),
        condition("state.a != state.b", {"a": naive_10, "b": aware_10_utc}),
        condition("state.a == state.b", {"a": naive_10, "b": aware_15_plus5}),
        condition("state.a < state.b", {"a": naive_10, "b": aware_15_plus5}),
        condition("state.a < state.b", {"a": naive_10, "b": aware_15_plus1}),
        condition("state.a > state.b", {"a": naive_10, "b": aware_15_plus1}),
        # Pinned under strict: true too -- ordering a naive against an
        # aware datetime never raises inside CEL, strict or not (DESIGN.md
        # §3.2).
        condition("state.a < state.b", {"a": naive_10, "b": aware_15_plus1}, strict=True),
        expect(
            "value < state.b",
            value=naive_10,
            state={"b": aware_15_plus1},
        ),
    ]

    # --- a Duration's truthiness is "nonzero", not always true: the top-
    # level expression result (not a CEL `bool(...)` call, which doesn't
    # accept a duration) is what `evaluate_cel`'s own `bool(result)` sees
    # (issue #379) -----------------------------------------------
    cases += [
        condition("state.a - state.b", {"a": aware_10_utc, "b": aware_10_utc}),
        condition("state.a - state.b", {"a": aware_15_plus1, "b": aware_10_utc}),
    ]

    # --- a bare date has no CEL counterpart: it is null ---------------------
    cases += [
        condition("state.d == null", {"d": datetime.date(2020, 1, 1)}),
    ]

    # --- evaluate_cel_expect: value/meta/state, and Quirk Q6 ------------------
    cases += [
        expect("has(value.prompt_id)", value={}, meta={}, state={}),
        expect("has(value.prompt_id)", value={"prompt_id": 1}, meta={}, state={}),
        expect("value.prompt_id == 1", value={}, meta={}, state={}),
        expect(
            "value.prompt_id == 1 && meta.ok && state.input.n == 2",
            value={"prompt_id": 1},
            meta={"ok": True},
            state={"input": {"n": 2}},
        ),
        expect(
            "value.prompt_id == 1 && meta.ok && state.input.n == 2",
            value={"prompt_id": 1},
            meta={"ok": False},
            state={"input": {"n": 2}},
        ),
        expect("meta.missing == 1", value={}, meta={}, state={}),
    ]

    # --- issue #379: `paths::project` must not corrupt
    # a scalar a longer, has()-guarded path extends past it. A previous
    # version inserted `{}` over an already-placed, non-dict value the
    # moment a longer path tried to continue through it, which made an
    # *unrelated, unguarded* read of the shorter path see the wrong thing.
    cases += [
        condition(
            "state.p.v == 'done' || has(state.p.v.price)",
            {"p": {"v": "done"}},
        ),
        condition(
            "has(state.p.v.price) ? state.p.v.price > 1 : state.p.v == 'skip'",
            {"p": {"v": "skip"}},
        ),
        condition(
            "has(state.t.primary) || size(state.t) > 0",
            {"t": [1]},
        ),
    ]

    # --- issue #379: has() beyond a plain dotted
    # chain. `cel`'s own, native `has()` only evaluates gracefully for
    # the *last* segment; everything before it is a plain selection that
    # raises the moment it hits an index, a missing key or the wrong
    # type. cel-python's own `has()` is "the whole argument evaluated
    # without error" (`evaluation.py`'s `ident_arg` `has`), covering an
    # index and a comprehension's own loop variable too.
    cases += [
        condition("has(state.l[0].x)", {"l": []}),
        condition("has(state.m[state.k].x)", {"m": {}, "k": "a"}),
        condition(
            "state.rows.all(r, !has(r.a.b) || r.a.b > 0)",
            {"rows": [{}]},
        ),
        # A loop variable named like one of the usual roots must shadow
        # it: a root-matched-by-name version of this rewrite always read
        # the *outer* `value` instead of the comprehension's own.
        expect(
            "value.items.all(value, has(value.x))",
            value={"items": [{"x": 1}]},
        ),
    ]

    # --- issue #379: the ordering matrix's
    # remaining gaps --------------------------------------------------
    cases += [
        # `bytes` ordering: the earlier `Value::partial_cmp` fallback
        # had no `Bytes` arm and raised here, a regression from plain `cel`.
        condition("state.a < state.b", {"a": b"a", "b": b"b"}),
        condition("state.a <= state.b", {"a": b"ab", "b": b"ab"}),
        # `bool` is a plain `int` subclass in celpy with no ordering
        # override, so it tolerates a numeric type on either side --
        # unlike `int` itself, which raises against anything but another
        # `int` (`state.n > state.flag` below).
        condition("state.flag < state.n", {"flag": True, "n": 2}),
        condition("state.f > state.flag", {"f": 1.5, "flag": True}),
        condition("state.n > state.flag", {"n": 2, "flag": True}),
        # A `NaN` resolves every comparison to `false` in celpy (plain
        # `float` behaviour), never raising the way plain `cel`'s own
        # comparer does.
        condition("state.n < 1.0", {"n": float("nan")}),
        # `null` never orders against anything, including itself --
        # exercised in `expect` mode so the absent-path convention (a
        # `None` leaf under `state.` is itself "absent") doesn't
        # short-circuit the comparison before it runs.
        expect("value <= value", value=None),
        expect("value < 1", value=None),
    ]

    # --- issue #379: equality/`in` inside a container.
    # celpy's own `ListType`/`MapType.__eq__` delegate to each element's
    # `__eq__`, which for `IntType`/`UintType`/`DoubleType` raises unless
    # the other side is the exact same type -- caught by the top-level
    # `_==_`/`_!=_` override and turned into "not equal" (never true for
    # two containers); `in` has no such fallback and raises outright.
    cases += [
        condition("state.a == [1, 2]", {"a": [1.0, 2.0]}),
        condition("state.a != [1, 2]", {"a": [1.0, 2.0]}),
        condition("state.m != {'a': 1.0}", {"m": {"a": 1}}),
        condition("state.m == {'a': 1.0}", {"m": {"a": 1}}),
        condition("1 in state.l", {"l": [1.0]}),
        condition("state.x in ['a', 'b']", {"x": 1}),
    ]

    # --- issue #379: exact message text, more
    # characters. `{expr!r}` (Python's `repr()`) switches outer quote and
    # escapes based on content; each of these exercises a character
    # the original bare `'` case didn't.
    cases += [
        condition(
            "state.prime.tick.value == \"it's open\"",
            {},
            strict=True,
            exact_error=True,
        ),
        condition(
            "state.prime.tick.value == 'she said \"hi\"'",
            {},
            strict=True,
            exact_error=True,
        ),
        condition(
            "state.prime.tick.value == 'back\\\\slash'",
            {},
            strict=True,
            exact_error=True,
        ),
        condition(
            "state.prime.tick.value == '''line1\nline2'''",
            {},
            strict=True,
            exact_error=True,
        ),
        condition(
            "state.prime.tick.value == 'h\u00e9llo w\u00f6rld'",
            {},
            strict=True,
            exact_error=True,
        ),
    ]

    # --- issue #400: a dict key that converts to Python's `None` in
    # `_to_cel` (a bare `None` key, or a bare `date`, never a
    # `datetime.datetime`) collapses into a single `null` key holding
    # the last value written -- fixed, not just documented: electricity
    # routes every such key to one reserved sentinel `Key::String`
    # (`convert::NULL_KEY_SENTINEL`), so `size()` and `null in ...`
    # both match.
    cases += [
        condition(
            "size(state.m) == 1",
            {"m": {None: "n", datetime.date(2020, 1, 1): "d"}},
        ),
        condition(
            "null in state.m",
            {"m": {None: "n", datetime.date(2020, 1, 1): "d"}},
        ),
    ]

    # --- issue #400: a `map`/`exists`/`all`/`filter` comprehension's
    # own loop variable, iterating the collapsed `None`/bare-`date` key
    # slot, is bound to Circuitry's real `None` in Python but to
    # electricity's own internal sentinel string (not `null`) here --
    # `k == null` is `true` in Python, `false` here, a divergence the
    # `in`/`size()` fix above does not reach, since that is `cel`'s own
    # map-comprehension machinery iterating its keys, not this crate's
    # own code.
    cases += [
        divergent_condition(
            "state.m.exists(k, k == null)",
            {"m": {None: "n"}},
            electricity_result=False,
        ),
    ]

    # --- issue #400: a key that keeps its own, real CEL value in
    # Python instead of becoming `None` -- a `float` key is kept as its
    # own `DoubleType`, reachable through `in`/`size()`, never
    # collapsing with a `None` key the way the case above does -- is a
    # known, permanent divergence (`lib.rs`'s crate docs): dropped
    # here, because `cel::objects::Key` has no `float` variant at all,
    # unlike the `None`/bare-`date` case above, which needed no new
    # `Key` variant to fix. Pinned with [`divergent_condition`] (issue
    # #400's new corpus case kind) rather than left undocumented in the
    # corpus: both engines succeed, but electricity's own map is one
    # entry short of Circuitry's real one.
    cases += [
        divergent_condition(
            "size(state.m) == 1",
            {"m": {2.5: "f"}},
            electricity_result=False,
        ),
        divergent_condition(
            "2.5 in state.m",
            {"m": {2.5: "f"}},
            electricity_result=False,
        ),
        # A `datetime.datetime`/`bytes` key keeps its own, real CEL
        # value the same way a `float` key does above -- `cel::objects
        # ::Key` has no `Timestamp`/`Bytes` variant either, so the same
        # divergence applies.
        divergent_condition(
            "size(state.m) == 1",
            {"m": {datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc): "t"}},
            electricity_result=False,
        ),
        divergent_condition(
            "size(state.m) == 1",
            {"m": {b"k": "b"}},
            electricity_result=False,
        ),
    ]

    # --- issue #379: `in` must decide `false` on a
    # type mismatch that doesn't actually raise in celpy (a plain Python
    # `==` resolving through the two-sided `NotImplemented` fallback),
    # not raise on every mismatch -- a regression an earlier fix for the
    # case below introduced.
    cases += [
        condition("'b' in state.tags", {"tags": ["a", None]}),
        # YAML 1.1 reads a bare `yes`/`no` as a `bool`.
        condition("state.input.answer in ['yes', 'no']", {"input": {"answer": True}}),
        expect("!(value.status in ['failed'])", value={"status": None}),
    ]

    # --- issue #379: list indexing is celpy's own
    # `list.__getitem__` (Python's), not `cel`'s native one -- negative
    # wraps from the end, `bool` is `0`/`1`, a `double` always raises,
    # both inside `has()` and out.
    cases += [
        condition(
            "state.h[-1].s == 'done'",
            {"h": [{"s": "x"}, {"s": "done"}]},
        ),
        condition("has(state.l[-1].x)", {"l": [{"x": 1}]}),
        condition("has(state.l[0.0].x)", {"l": [{"x": 1}]}),
        condition("state.l[true] == 2", {"l": [1, 2]}),
    ]

    # --- issue #379: `has()`'s own safe-navigation
    # rewrite previously only accepted an identifier or a literal as the
    # root of the chain it rewrites, leaving anything else (a macro or
    # function-call result) to `cel`'s own, non-graceful `has()`.
    cases += [
        condition(
            "has(state.results.filter(r, r.ok)[0].id)",
            {"results": [{"ok": False}]},
        ),
    ]

    # --- issue #379: `has()`'s own index *key*
    # expression needs the same strict-operator/nested-`has()` rewriting
    # as everything else, not `cel`'s native evaluation of it -- a nested
    # `has()` over a two-level-missing chain inside the key is exactly
    # the kind of thing `cel`'s own, native `has()` raises on.
    cases += [
        condition(
            "has(state.m[has(state.sub.deep) ? 'a' : 'b'].x)",
            {"m": {"b": {"x": 1}}},
        ),
    ]

    # --- issue #379: `paths::project` must not
    # corrupt a `NaN` leaf a longer, `has()`-guarded path extends past it
    # -- comparing the freshly read and already-placed values for
    # equality to decide whether to keep descending is itself `false` for
    # `NaN` (`NaN != NaN`), which silently reintroduced the bug already
    # fixed for every other value.
    cases += [
        condition(
            "has(state.a.n.x) || state.a.n > 0.0",
            {"a": {"n": float("nan")}},
        ),
    ]

    # --- issue #379: celpy's `BoolType` has no
    # `__eq__` override, so a `bool` on the *left* of an `int`/`uint`
    # resolves through the plain `int` it subclasses instead of raising
    # -- an asymmetry the reverse order, and `double` either way, don't
    # share.
    cases += [
        condition("true == 1", {}),
        condition("1 in [true]", {}),
        condition("true in [1]", {}),
    ]

    # --- issue #379: comparing a `double` against
    # an `int`/`uint` must not round the integer operand to the nearest
    # representable `double` first -- Python's own `float`/`int`
    # comparison is exact.
    cases += [
        condition(
            "state.f < state.n",
            {"f": 9007199254740992.0, "n": 9007199254740993},
        ),
    ]

    # --- issue #379: a bare `string`/`bytes`
    # operand indexes by character/byte, and `in` iterates it the same
    # way, matching celpy's own `str`/`bytes.__getitem__` and
    # `for c in container` -- `cel`'s own `_[_]`/`@in` have no indexer
    # for either at all.
    cases += [
        condition("state.code[0] == 'A'", {"code": "ABC"}),
        condition("state.s[-1] == 'c'", {"s": "abc"}),
        condition("state.grade in 'ABC'", {"grade": "A"}),
        condition("'lo' in state.s", {"s": "hello"}),
        condition("1 in state.s", {"s": "hello"}),
        condition("state.b[0] == 97", {"b": b"abc"}),
        condition("97 in state.b", {"b": b"abc"}),
    ]

    # --- issue #379: `has(X)` is "X
    # evaluated without error", for *any* `X` -- an argument that was
    # never a field selection (`cel`'s own `has()` macro fails to even
    # parse this), and a root that is itself a macro/function-call result
    # which fails to evaluate (not just one that succeeds but indexes
    # into an empty result, already covered above).
    cases += [
        condition("has(state.items[0])", {"items": [1]}),
        condition("has(state.items[0])", {"items": []}),
        condition("has(state.results.filter(r, r.ok)[0].id)", {}),
    ]

    # --- issue #379: a nested `list`/`map`
    # comparison inside `in` must compare every element before deciding,
    # not stop at the first one that raises -- celpy's own container
    # equality folds its elements with CEL's error-absorbing `&&`, where
    # a `false` element anywhere wins over a raising one anywhere else.
    cases += [
        condition("[1, 2] in [[1.0, 3]]", {}),
        condition("{'a': 1, 'b': 2} in [{'a': 1.0, 'b': 3}]", {}),
    ]

    # --- issue #379: celpy's own `IntType`/
    # `UintType.__eq__` is `@type_matched` and raises on the other
    # integer type as a map key rather than finding the entry the way
    # `cel`'s own cross-converting map indexing does.
    cases += [
        condition("state.m[1u] == 'a'", {"m": {1: "a"}}),
    ]

    # --- issue #400: celpy's own asymmetry between a `bool` key and an
    # `int`/`uint` lookup, now reproduced -- `BoolType` has no
    # `__eq__` override, so a plain dict lookup with an `int`/`uint`
    # probe resolves through the plain `int` it subclasses and finds a
    # `bool`-keyed entry, while the reverse (a `bool` probe against an
    # `int`/`uint`-keyed entry) still raises either way.
    cases += [
        condition("state.m[1] == 'a'", {"m": {True: "a"}}),
        condition("state.m[1u] == 'a'", {"m": {True: "a"}}),
        condition("state.m[0] == 'a'", {"m": {False: "a"}}),
        # The reverse direction is not a divergence at all: a `bool`
        # probe still raises against an `int`/`uint`-keyed entry, since
        # `IntType`/`UintType.__eq__`'s own `@type_matched` has no
        # exemption for it either way.
        condition("state.m[true] == 'a'", {"m": {1: "a"}}),
    ]

    # --- issue #379: additional case shapes for gaps the
    # ordering/equality cases above hadn't exercised yet.
    cases += [
        # A `null` list element partway down a `has()` chain.
        condition("has(state.l[0].x)", {"l": [None]}),
        # An `int`/`bool` partway down, not just a `string`/`list`.
        condition("has(state.a.n.x)", {"a": {"n": 5}}),
        condition("has(state.a.n.x)", {"a": {"n": True}}),
        # A negative index still out of range after wrapping.
        condition("state.l[-3] == 1", {"l": [1, 2]}),
        # A `double` index outside `has()` too (not just guarded by one).
        condition("state.l[0.0] == 1", {"l": [1, 2]}),
        # A wrong-type map key, outside and inside `has()`.
        condition("state.m[1] == 'a'", {"m": {"a": "a"}}),
        condition("has(state.m[1].x)", {"m": {"a": {"x": 1}}}),
        # A present key whose value is itself `null`.
        condition("has(state.x.value)", {"x": {"value": None}}),
        # `meta` as a `has()` root in condition mode, where only `state`
        # is ever bound.
        condition("has(meta.x)", {}),
        # `meta`/`state` as the root of a `has()` in expect mode.
        expect("has(meta.x)", meta={}),
        expect("has(meta.x)", meta={"x": 1}),
        expect("has(state.input.n)", state={}),
        # `has()` nested inside the other five standard macros.
        condition("state.rows.exists(r, has(r.a.b))", {"rows": [{}, {"a": {"b": 1}}]}),
        condition("state.rows.exists_one(r, has(r.a))", {"rows": [{"a": 1}, {}]}),
        condition(
            "size(state.rows.filter(r, has(r.a.b))) == 1",
            {"rows": [{"a": {"b": 1}}, {"a": 1}]},
        ),
        condition("state.rows.map(r, has(r.a)) == [true, false]", {"rows": [{"a": 1}, {}]}),
        # Expect mode, `!has(value.error)` with a value that isn't a map
        # at all.
        expect("!has(value.error)", value="ok"),
        expect("!has(value.error)", value=None),
        expect("!has(value.error)", value=[1]),
        # A failing index *expression* (not just the lookup it performs)
        # inside `has()`.
        condition("has(state.m[state.k].x)", {"m": {"a": {"x": 1}}}),
    ]

    # --- issue #778: one explicit nesting-depth limit
    # (`MAX_CEL_NESTING_DEPTH`, 32), the same on both engines and the
    # same regardless of calling context -- replaces the seven
    # per-shape, context-dependent caps issue #403 measured (no padding
    # needed any more: the explicit check counts the expression's own
    # structure, never however much of Python's recursion budget the
    # calling context already spent). Every shape the limit's own
    # module docs (`core/cel_eval.py`) enumerate gets one case exactly
    # at the limit (accepted) and one past it (rejected).
    _AT_LIMIT = MAX_CEL_NESTING_DEPTH
    cases += [
        # Ternary (`?:`): an else-if ladder, nesting on the right.
        condition(" : ".join("true ? 1" for _ in range(_AT_LIMIT)) + " : 0", {}),
        condition(" : ".join("true ? 1" for _ in range(_AT_LIMIT + 1)) + " : 0", {}),
        # A macro's own predicate body, not just its own call: the
        # body here is one level short of the limit on its own, so the
        # macro's own extra level is what tips the second case over.
        condition(
            "[1].exists(x, " + "(" * (_AT_LIMIT - 2) + "x" + ")" * (_AT_LIMIT - 2) + " > 0)",
            {},
        ),
        condition(
            "[1].exists(x, " + "(" * (_AT_LIMIT - 1) + "x" + ")" * (_AT_LIMIT - 1) + " > 0)", {}
        ),
        # A grouping parenthesis around a different-shaped operand adds
        # to that operand's own depth instead of being checked against
        # it separately: half the limit in parens, around a `+` chain
        # already half the limit long.
        condition(
            "(" * (_AT_LIMIT // 2) + "0" + "+1" * (_AT_LIMIT // 2) + ")" * (_AT_LIMIT // 2),
            {},
        ),
        condition(
            "(" * (_AT_LIMIT // 2 + 1)
            + "0"
            + "+1" * (_AT_LIMIT // 2)
            + ")" * (_AT_LIMIT // 2 + 1),
            {},
        ),
        # A `||`/`&&` run's own left fold: the deep operand at either
        # end of the run sits under a different number of links than
        # the AST's own balanced tree would suggest.
        condition(
            " || ".join(["(" * (_AT_LIMIT - 3) + "false" + ")" * (_AT_LIMIT - 3)] + ["false"] * 3),
            {},
        ),
        condition(
            " || ".join(["(" * (_AT_LIMIT - 2) + "false" + ")" * (_AT_LIMIT - 2)] + ["false"] * 3),
            {},
        ),
        condition("(" * _AT_LIMIT + "1" + ")" * _AT_LIMIT, {}),
        condition("(" * (_AT_LIMIT + 1) + "1" + ")" * (_AT_LIMIT + 1), {}),
        condition("int(" * _AT_LIMIT + "1" + ")" * _AT_LIMIT, {}),
        condition("int(" * (_AT_LIMIT + 1) + "1" + ")" * (_AT_LIMIT + 1), {}),
        condition("[" * _AT_LIMIT + "1" + "]" * _AT_LIMIT, {}),
        condition("[" * (_AT_LIMIT + 1) + "1" + "]" * (_AT_LIMIT + 1), {}),
        condition("{'a':" * _AT_LIMIT + "1" + "}" * _AT_LIMIT, {}),
        condition("{'a':" * (_AT_LIMIT + 1) + "1" + "}" * (_AT_LIMIT + 1), {}),
        condition("0" + "+1" * _AT_LIMIT, {}),
        condition("0" + "+1" * (_AT_LIMIT + 1), {}),
        condition("0" + "<1" * _AT_LIMIT, {}),
        condition("0" + "<1" * (_AT_LIMIT + 1), {}),
        condition(" && ".join(["true"] * (_AT_LIMIT + 1)), {}),
        condition(" && ".join(["true"] * (_AT_LIMIT + 2)), {}),
        condition(" || ".join(["true"] * (_AT_LIMIT + 1)), {}),
        condition(" || ".join(["true"] * (_AT_LIMIT + 2)), {}),
        condition("!" * _AT_LIMIT + "true", {}),
        condition("!" * (_AT_LIMIT + 1) + "true", {}),
        # A space between each `-` keeps the lexer from absorbing one
        # of them into the numeric literal's own optional leading sign
        # (`-1` is one token, not `-` applied to `1`).
        condition("- " * _AT_LIMIT + "1", {}),
        condition("- " * (_AT_LIMIT + 1) + "1", {}),
        # Member-access (`.`): a real matching state, so the expression
        # actually evaluates rather than hitting the absent-path rule.
        condition("state" + ".a" * _AT_LIMIT, _nested_dict(_AT_LIMIT)),
        condition("state" + ".a" * (_AT_LIMIT + 1), _nested_dict(_AT_LIMIT + 1)),
        # Index (`[]`).
        condition("state" + "[0]" * _AT_LIMIT, _nested_list(_AT_LIMIT)),
        condition("state" + "[0]" * (_AT_LIMIT + 1), _nested_list(_AT_LIMIT + 1)),
        # Method-call chain (`.map(x, x)`...): one link short of the
        # limit, since the base list literal itself is the first level.
        condition("[1]" + ".map(x, x)" * (_AT_LIMIT - 1), {}),
        condition("[1]" + ".map(x, x)" * _AT_LIMIT, {}),
        # Nested function calls (`size(size(...))`): governed by the
        # same limit as parentheses/global calls above, but fails for
        # an unrelated reason well before the limit matters at all --
        # `size()` returns an `int`, which has no `size()` of its own,
        # so Circuitry's own evaluator (and electricity-cel's `cel`
        # dependency, the same stdlib function) rejects any depth
        # beyond 1 on a type mismatch, not a nesting failure.
        condition("size(state)", [1, 2, 3]),
        condition("size(size(state))", [1, 2, 3]),
    ]

    # --- issue #400: the `==`/`!=` short-circuit for a container
    # against a scalar, `null`, or a container of the other kind, and
    # ordering raising for the same shapes -- celpy's own top-level
    # override never crosses a container with anything but its own
    # kind, and never orders one at all.
    cases += [
        condition("state.l == 1", {"l": [1]}),
        condition("1 == state.l", {"l": [1]}),
        condition("state.l == null", {"l": []}),
        condition("state.m != null", {"m": {}}),
        condition("state.l == state.m", {"l": [], "m": {}}),
        condition("[1.0] == 1", {}),
        condition("state.l < 1", {"l": [1]}),
        condition("state.m <= state.m", {"m": {}}),
        condition("[1] < [2]", {}),
    ]

    # --- issue #400: a representative subset of `in`'s remaining gaps
    # against a non-container, mixed-numeric and bool/int map keys, and
    # a `null` probe against a map that holds no None/bare-date key
    # slot for it to match (the sentinel case is pinned above).
    cases += [
        condition("1 in state.n", {"n": 1}),
        condition("1u in state.m", {"m": {1: "a"}}),
        condition("1 in state.m", {"m": {True: "a"}}),
        condition("true in state.m", {"m": {1: "a"}}),
        condition("null in state.l", {"l": [None]}),
        condition("null in state.m", {"m": {"a": 1}}),
        condition("null in state.m", {"m": {1: "a"}}),
        condition("[1] in state.l", {"l": [[1]]}),
    ]

    # --- issue #400: a representative subset of indexing's remaining
    # gaps -- out of range, a uint index (in range and absurdly out of
    # it), a wrong index type, a non-container operand, a missing map
    # key outside `has()`, a non-ASCII string index, bytes out of
    # range, and indexing a comprehension's own result. The ones that
    # error are exact text now (issue #629): a key/index/type-mismatch
    # message is Circuitry's own wording in both engines, never a
    # container's contents.
    cases += [
        condition("state.l[5] == 1", {"l": [1]}, exact_error=True),
        condition(
            "state.l[18446744073709551615u] == 1", {"l": [1]}, exact_error=True
        ),
        condition("state.l[0u] == 1", {"l": [1]}),
        condition("state.l['a'] == 1", {"l": [1]}, exact_error=True),
        condition("state.m[1.0] == 'a'", {"m": {"a": "a"}}, exact_error=True),
        condition("state.n[0] == 1", {"n": 1}, exact_error=True),
        condition("state.m['missing'] == 1", {"m": {"a": 1}}, exact_error=True),
        condition("state.s[1] == '\u00e9'", {"s": "h\u00e9llo"}),
        condition("state.b[-4] == 97", {"b": b"abc"}, exact_error=True),
        condition("state.l.map(x, x)[0] == 1", {"l": [1]}),
    ]

    # --- issue #629: every row of the error-text table, exact in both
    # engines -- a missing map key (string and int), a list index out
    # of range, a list indexed by a string, an int indexed by an int,
    # division and modulus by zero, and one case of each through
    # `expect()` (the `cel` tool shares this same evaluator, #735). A
    # negative list index and float division by zero still give no
    # error in either engine, unaffected by this issue.
    cases += [
        condition(
            "state.m['zz'] == 1",
            {"m": {"a": 1, "b": [1, 2]}},
            exact_error=True,
        ),
        condition(
            "state.m[7] == 1", {"m": {"a": 1, "b": [1, 2]}}, exact_error=True
        ),
        condition("state.l[5] == 1", {"l": [1, 2, 3]}, exact_error=True),
        condition("state.l['a'] == 1", {"l": [1, 2, 3]}, exact_error=True),
        condition("state.n[0] == 1", {"n": 5}, exact_error=True),
        condition("1 / 0 == 1", {}, exact_error=True),
        condition("1 % 0 == 1", {}, exact_error=True),
        condition("state.l[-1] == 3", {"l": [1, 2, 3]}),
        condition("1.0 / 0.0 == 1.0", {}),
        # From the issue's own follow-up: an unset read that doesn't
        # decide the result reports its own error (division by zero)
        # instead of quietly being False.
        condition(
            "(state.m.x == 1 || true) && 1/0 == 1",
            {"m": {"a": 1, "b": [1, 2]}},
            exact_error=True,
        ),
        # A type mismatch on a relational operator cel-python's own
        # base evaluator raises on, not one `_StateEvaluator` gives its
        # own text for -- cel-python's underlying `TypeError` embeds
        # both operands' own repr for this one, so it is exact here
        # too, confirming the generic cleanup catches it.
        condition("state.n < state.m", {"n": 5, "m": {"a": 1}}, exact_error=True),
        expect("value[5] == 1", value=[1, 2, 3], exact_error=True),
        expect("1 / value == 1", value=0, exact_error=True),
    ]

    # --- issue #629: every other cel-python error that embeds a
    # Python class repr or value -- an int/uint overflow (add and
    # multiply), a map literal's duplicate key and an invalid key
    # type, field selection on a non-map, `in`'s own two mismatch
    # shapes, and a map key of a mismatched integer type (celpy's own
    # `IntType`/`UintType.__eq__` being `@type_matched`, raising rather
    # than missing when the probe's hash collides with an existing key
    # of a different exact type) -- exact in both engines, mapped to
    # the same wording arm by arm against `evaluation_error_text`.
    cases += [
        condition("9223372036854775807 + 1 == 1", {}, exact_error=True),
        condition("9223372036854775807 * 2 == 1", {}, exact_error=True),
        condition("18446744073709551615u + 1u == 1u", {}, exact_error=True),
        condition("18446744073709551615u * 2u == 1u", {}, exact_error=True),
        condition("{'a': 1, 'a': 2}.a == 1", {}, exact_error=True),
        condition("{[1]: 2} == {}", {}, exact_error=True),
        condition("[1, 2].zz == 1", {}, exact_error=True),
        condition("5 in 5", {}, exact_error=True),
        condition("1 in ['a']", {}, exact_error=True),
        condition("state.n + state.l == 1", {"n": 5, "l": [1, 2, 3]}, exact_error=True),
        condition("state.n * state.l == 1", {"n": 5, "l": [1, 2, 3]}, exact_error=True),
        condition("1.5 % 2.0 == 1", {}, exact_error=True),
        condition("state.n / state.l == 1", {"n": 5, "l": [1, 2, 3]}, exact_error=True),
        condition("state.n - state.l == 1", {"n": 5, "l": [1, 2, 3]}, exact_error=True),
        condition("state.m[1u] == 1", {"m": {1: "a"}}, exact_error=True),
        condition("state.m[true] == 1", {"m": {1: "a"}}, exact_error=True),
        condition("state.m[5u] == 1", {"m": {1: "a"}}, exact_error=True),
    ]

    # --- issue #783: `list + <non-list>` fails instead of appending the
    # right-hand operand's iterated items -- `list + list` (already
    # covered elsewhere) is unaffected.
    cases += [
        condition("state.l + state.m == state.l", {"l": [1], "m": {"a": 2}}, exact_error=True),
        condition("state.l + state.s == state.l", {"l": [1], "s": "x"}, exact_error=True),
        condition("state.l + state.n == state.l", {"l": [1], "n": 1}, exact_error=True),
    ]

    # --- issue #400: ordering's remaining gaps -- string/string
    # (bytes/bytes is already pinned above), a computed duration
    # against another (celpy's own `DurationType` has no state-side
    # tagged encoding of its own, so both sides are built inside the
    # expression itself, the same way the existing duration-truthiness
    # cases already do), `-0.0`, and `inf` against a large int.
    inf_base = datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc)
    cases += [
        condition("state.a < state.b", {"a": "abc", "b": "abd"}),
        condition(
            "(state.b - state.a) < (state.c - state.b)",
            {
                "a": inf_base,
                "b": inf_base + datetime.timedelta(seconds=5),
                "c": inf_base + datetime.timedelta(seconds=25),
            },
        ),
        condition("state.f <= 0.0", {"f": -0.0}),
        condition("state.f > state.n", {"f": float("inf"), "n": 2**62}),
    ]

    # --- issue #657: the unset-path rule follows evaluation, not every
    # path written -- has()/?:/&&/||/all/exists guard a read exactly
    # the way CEL defines those constructs.
    guard_input = {"input": {"a": {"q": 1}, "items": [1, 2]}}
    cases += [
        condition("has(state.input.a.b) ? state.input.a.b.c : 'fallback'", guard_input),
        condition("false ? state.input.x.y : 'fallback'", guard_input),
        condition("has(state.input.a.b.c) ? state.input.a.b.c : 'fallback'", guard_input),
        condition("!has(state.input.a.b) || state.input.a.b.c == 1", guard_input),
        condition("has(state.input.a.b) && state.input.a.b.c == 1", guard_input),
        condition("false && state.input.x.y == 1", guard_input),
        condition("state.input.x.y == 1 || true", guard_input),
        condition("state.input.items.exists(i, i == 2 || state.input.z.y == 1)", guard_input),
        condition("state.input.a.b.c == 1", guard_input),
        condition("state.input.x.y == 1 || state.input.z.w == 1", guard_input),
        condition("{'k': state.input.missing}", guard_input),
        condition(
            "has(state.prime.x.value) && state.prime.x.value > 1",
            {"prime": {"x": {"value": None}}},
        ),
        condition(
            "(state.input.m.x == 1 || true) && 1/0 == 1",
            guard_input,
        ),
        condition(
            "has(state.input.a.b) ? state.input.a.b.c == 1 : true",
            guard_input,
            strict=True,
        ),
        condition("false && state.input.z == 1", guard_input, strict=True),
        condition("state.input.a.b.c == 1", guard_input, strict=True, exact_error=True),
        condition(
            "state.prime.tick.value.price <= 10 || state.input.force",
            {"input": {"force": True}},
            strict=True,
        ),
        # A deciding element of `all`/`exists` wins over an earlier
        # error; a guarded macro body (map/filter/exists_one) never
        # lets its own unset read escape past a deciding `||`/`&&`.
        condition(
            "state.input.items.all(i, i == 1 && state.input.z.y == 1)",
            guard_input,
        ),
        condition(
            "true || [1].map(i, state.input.z.y).size() == 1",
            guard_input,
        ),
        condition(
            "true || state.input.items.filter(i, i > state.input.z.y).size() > 0",
            guard_input,
        ),
        condition(
            "true || state.input.items.exists_one(i, i == state.input.z.y)",
            guard_input,
        ),
        # `size(null)` is 0.
        condition("size(state.n) == 0 && state.n.size() == 0", {"n": None}),
    ]

    # --- issue #1198: a path that is compared with the word `null` is read as it
    # is, `null` when it is missing or leads to `null`. The first of these paths is
    # there, the last three go on after a number, need a key that isn't there, and
    # are one of another read that isn't.
    asked = {
        "n": 1,
        "none": None,
        "m": {"none": None},
        "l": [None, {"n": None}],
        "big": 10**30,
    }
    paths = [
        "n",
        "none",
        "missing",
        "missing.a.b",
        "missing['a'][0].b",
        "none.a",
        "none['a']",
        "m.none",
        "m['none']",
        "l[0]",
        "l.a",
        "big.a",
        "n.a",
        "m['missing']",
        "m[state.missing]",
    ]
    for path in (f"state.{name}" for name in paths):
        cases += [
            condition(f"{path} == null", asked, exact_error=True),
            condition(f"null != ({path})", asked, strict=True, exact_error=True),
            condition(f"!has({path}) || {path} == null", asked),
            condition(
                f"[1].exists(i, {path} == (null)) ? true : state.none > i", asked
            ),
        ]
    cases += [
        condition("state.missing == null && state.none > 3", asked),
        condition("state.missing == null || state.none > 3", asked, strict=True),
        condition("state.none == state.missing", asked),
        condition("(true ? state.none : 1) == null", asked),
        condition("[state.none] == [null]", asked),
        condition("has(state.missing == null)", asked),
        condition("state.missing == null == true", asked, strict=True),
        condition("[{}].exists(m, m.x == null)", asked, exact_error=True),
        condition("[{}].exists(state, state.x == null)", {}),
        expect("value.a == null && null == value.a.b && meta.b['c'] == null", value={"a": None}),
        expect("state.missing.a == null && value['a'] == null", value=None),
        expect("value.a == null", value="text", exact_error=True),
        expect("value.a == 1", value={}, exact_error=True),
        expect("[{}].exists(value, value.x == null)", value={}, exact_error=True),
    ]

    return cases


def render(cases: list[dict]) -> str:
    return json.dumps(cases, indent=2, ensure_ascii=False, sort_keys=True) + "\n"


def main() -> int:
    text = render(build_corpus())
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    if "--check" in sys.argv[1:]:
        current = OUTPUT.read_text() if OUTPUT.exists() else ""
        if current != text:
            print(f"{OUTPUT} is stale; run without --check to regenerate", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_text(text)
    print(f"wrote {OUTPUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
