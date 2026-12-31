"""Warnings about expressions that do what CEL doesn't have.

``cof`` counts with true and false, adds ``0.5 + 1``, goes through a text letter by
letter, and reads ``int('1_000')``. CEL has none of that, and in a later release it
is an error here too, as in electricity. A run says so of an expression that it
evaluates (:func:`circuitry.core.cel_eval._evaluate`); this module says it
before, in the same words, where the expression itself shows it: with a literal,
a comparison, or an input whose declared type is known. A value whose type only
the run knows gets no warning here.

A comparison of ``string(x)`` with ``'True'`` is another matter: it was right
until ``string()`` wrote true and false as CEL does, and never is now (#1232). And
``1 / 2.0`` is an error already, which a run only meets when it gets there (#1237).
"""

from __future__ import annotations

from collections.abc import Iterator, Mapping
from typing import Any

import lark
from celpy.evaluation import celstr

from .cel_eval import (
    COUNTS_WITH_BOOL,
    COUNTS_WITH_DOUBLE,
    COUNTS_WITH_DURATION,
    COUNTS_WITH_UINT,
    FILLS_IN_TEXT,
    HAS_NO_MIN,
    LIST_MACROS,
    MINUS_DURATION,
    NUMBER_AS_BOOL,
    NUMBER_AS_DURATION,
    OF_ONE_VALUE,
    ONLY_METHODS,
    CelError,
    _compile,
    _dotted_chain,
    called_as_function,
    called_as_method,
    inner_node,
    later_error,
    more_than_one,
    no_conversion,
    not_yes_or_no,
    one_kind_hint,
    text_as_list,
    why_not_read,
)
from .finding import Finding

__all__ = ["cel_warnings", "input_kinds"]

#: The declared types that say what an expression gives, by the names of JSON
#: Schema. A ``number`` can be whole or decimal: which, only a run knows.
_KNOWN_KINDS = frozenset({"boolean", "integer", "number", "string"})
#: The kinds that an expression shows by itself, and how a run names them.
_WHOLE_AND_DECIMAL = {"integer": "an int", "unsigned": "a uint", "decimal": "a double"}
_NUMBERS = frozenset({*_WHOLE_AND_DECIMAL, "number"})
_KINDS_OF_LITERALS = {
    "BOOL_LIT": "boolean",
    "FLOAT_LIT": "decimal",
    "INT_LIT": "integer",
    "NULL_LIT": "null",
    "UINT_LIT": "unsigned",
}
_KINDS_OF_FUNCTIONS = {
    "bool": "boolean",
    "double": "decimal",
    "duration": "duration",
    "has": "boolean",
    "int": "integer",
    "size": "integer",
    "string": "string",
    "uint": "unsigned",
}

_TO_NUMBER = frozenset({"double", "int", "uint"})
_READS_NULL = _TO_NUMBER | {"bool"}
_READS_TEXT = _READS_NULL | {"duration", "timestamp"}
_OPERATORS = {
    "addition_add": "+",
    "addition_sub": "-",
    "multiplication_div": "/",
    "multiplication_mod": "%",
    "multiplication_mul": "*",
}
_ARITHMETIC = frozenset({"addition", "multiplication"})
_YES_OR_NO_METHODS = frozenset(
    {"all", "contains", "endsWith", "exists", "exists_one", "matches", "startsWith"}
)
_TEXT_TOKENS = frozenset({"MLSTRING_LIT", "STRING_LIT"})

#: The kind of each path or name that is known.
_Kinds = Mapping[str, str]


def input_kinds(orch: Mapping[str, Any]) -> dict[str, str]:
    """The kinds of the inputs that *orch* declares, by their paths in an expression."""
    interface = orch.get("interface")
    inputs = interface.get("inputs") if isinstance(interface, Mapping) else None
    return _declared_kinds(inputs, "state.input.")


def _declared_kinds(declared: Any, prefix: str) -> dict[str, str]:
    if not isinstance(declared, Mapping):
        return {}
    return {
        f"{prefix}{name}": spec["type"]
        for name, spec in declared.items()
        if isinstance(spec, Mapping)
        and isinstance(spec.get("type"), str)
        and spec["type"] in _KNOWN_KINDS
    }


def cel_warnings(effect: Mapping[str, Any], where: str, inputs: _Kinds) -> list[Finding]:
    """What to say about the expressions of *effect*, the one at *where*."""
    return [
        Finding(f"{where}: {message}", code, where, at=at)
        for at, expr, kinds in _expressions(effect, inputs)
        for code, message in _about(expr, kinds)
    ]


def _expressions(effect: Mapping[str, Any], inputs: _Kinds) -> Iterator[tuple[str, str, _Kinds]]:
    """Each expression of *effect*, with the field that has it and what is known in it."""
    found: list[tuple[str, Any, _Kinds]] = []
    for key in ("if", "while", "expect"):
        given = effect.get(key)
        if isinstance(given, Mapping):
            if str(given.get("mode")).strip().lower() == "cel":
                found.append((f"{key}.expr", given.get("expr"), inputs))
        elif key == "expect":
            found.append((key, given, inputs))
    provider, params = effect.get("provider"), effect.get("params")
    if isinstance(provider, str) and isinstance(params, Mapping):
        tool = provider.strip().lower()
        if tool == "cel":
            found.append(("params.expr", params.get("expr"), inputs))
        fields = params.get("fields")
        if tool == "ask" and isinstance(fields, Mapping):
            # The `when` of a field reads the fields before it by their names.
            names = _declared_kinds(fields, "")
            for name, given in fields.items():
                if isinstance(given, Mapping):
                    found.append((f"params.fields.{name}.when", given.get("when"), names))
    for at, expr, kinds in found:
        if isinstance(expr, str):
            yield at, expr, kinds


def _about(expr: str, kinds: _Kinds) -> list[tuple[str, str]]:
    """The code and the sentence of each thing to say about *expr*."""
    try:
        tree = _compile(expr).runner.ast
    except CelError:
        return []  # An error of the check.
    found = dict.fromkeys(_mistakes(tree, kinds))
    return [(code, _sentence(code, expr, text)) for code, text in found]


def _sentence(code: str, expr: str, text: str) -> str:
    if code == "deprecated":
        return later_error(expr, text)
    if code == "wrong-type":
        return f"the expression {expr!r} has a mistake: {text}."
    return f"in the expression {expr!r}, {text}."


def _mistakes(tree: Any, kinds: _Kinds) -> Iterator[tuple[str, str]]:
    node = inner_node(tree)
    if not isinstance(node, lark.Tree):
        return
    rule = str(node.data)
    parts = node.children
    if rule in _ARITHMETIC:
        yield from _about_arithmetic(parts[0], parts[1], kinds)
    elif rule == "unary" and str(parts[0].data) == "unary_neg":
        if _kind(parts[1], kinds) == "duration":
            yield "deprecated", MINUS_DURATION
    elif rule == "relation" and str(parts[0].data) in ("relation_eq", "relation_ne"):
        both = (parts[0].children[0], parts[1])
        for one, other in (both, both[::-1]):
            text = _literal_text(other)
            if text in ("True", "False") and _is_text_of_yes_or_no(one, kinds):
                yield "no-effect", _never_equal(text)
    elif rule == "ident_arg" and str(parts[0]) in OF_ONE_VALUE:
        yield from _about_conversion(str(parts[0]), _arguments(node, 1), kinds)
    elif rule == "ident_arg" and str(parts[0]) in ONLY_METHODS:
        yield "deprecated", called_as_function(str(parts[0]))
    elif rule == "ident_arg" and str(parts[0]) in ("list", "map"):
        yield "deprecated", no_conversion(str(parts[0]))
    elif rule == "member_dot_arg" and str(parts[1]) == "min":
        yield "deprecated", HAS_NO_MIN
    elif rule == "member_dot_arg" and str(parts[1]) in OF_ONE_VALUE:
        yield "deprecated", called_as_method(str(parts[1]))
    elif rule == "member_dot_arg" and str(parts[1]) in LIST_MACROS:
        if _kind(parts[0], kinds) == "string":
            yield "deprecated", text_as_list(str(parts[1]))
        arguments = _arguments(node, 2)
        if len(arguments) == 2:
            inside = _without(inner_node(arguments[0]), kinds)
            if str(parts[1]) in ("filter", "exists_one") and _kind(arguments[1], inside) not in (None, "boolean"):
                yield "deprecated", not_yes_or_no(str(parts[1]))
            yield from _mistakes(parts[0], kinds)
            yield from _mistakes(arguments[1], inside)
            return
    for part in parts:
        yield from _mistakes(part, kinds)


def _about_arithmetic(
    left_and_operator: lark.Tree, right: Any, kinds: _Kinds
) -> Iterator[tuple[str, str]]:
    left = left_and_operator.children[0]
    symbol = _OPERATORS[str(left_and_operator.data)]
    one, other = _kind(left, kinds), _kind(right, kinds)
    both = {one, other}
    if "boolean" in both:
        # A text and true or false are an error already with `+`, `-` and `/`.
        # `*` gives the text once or not at all. `%` works for some texts, such as
        # `'%d' % true`, which only a run tells.
        if symbol == "*" or "string" not in both:
            yield "deprecated", COUNTS_WITH_BOOL
    elif symbol == "%" and "%" in (_literal_text(left) or ""):
        yield "deprecated", FILLS_IN_TEXT
    elif (one == "duration" and symbol in ("*", "/", "%")) or (other == "duration" and symbol == "*"):
        yield "deprecated", COUNTS_WITH_DURATION
    elif one is not None and other is not None and one != other and both <= _NUMBERS:
        if "number" in both:
            yield "other", _whole_or_decimal(symbol)
        elif "decimal" not in both:
            yield "deprecated", COUNTS_WITH_UINT
        elif one == "decimal" and symbol in ("+", "-", "*"):
            yield "deprecated", COUNTS_WITH_DOUBLE
        else:
            phrases = [_WHOLE_AND_DECIMAL[one], _WHOLE_AND_DECIMAL[other]]
            yield (
                "wrong-type",
                f"cannot apply {symbol!r} to {' and '.join(phrases)}{one_kind_hint(symbol, phrases)}",
            )


def _whole_or_decimal(symbol: str) -> str:
    instead = (
        "'%' is for whole numbers: write int(x) for such an x"
        if symbol == "%"
        else "Write double(x) for such an x, and 1.0 for 1"
    )
    return (
        f"a value of type number can be whole or decimal, and {symbol!r} takes only two "
        f"numbers of the same kind. {instead}"
    )


def _about_conversion(
    function: str, arguments: list[Any], kinds: _Kinds
) -> Iterator[tuple[str, str]]:
    if not arguments:
        return
    # The others take one value here, too.
    if len(arguments) > 1 and function not in ("bool", "double", "type"):
        yield "deprecated", more_than_one(function)
    kind, text = _kind(arguments[0], kinds), _literal_text(arguments[0])
    if function in _TO_NUMBER and kind == "boolean":
        yield "deprecated", COUNTS_WITH_BOOL
    elif function == "bool" and kind in _NUMBERS:
        yield "deprecated", NUMBER_AS_BOOL
    elif function == "duration" and kind in ("integer", "unsigned"):
        yield "deprecated", NUMBER_AS_DURATION
    elif (function in _READS_TEXT and text is not None) or (function in _READS_NULL and kind == "null"):
        reason = why_not_read(function, text)
        if reason is not None:
            yield "deprecated", reason


def _never_equal(text: str) -> str:
    return (
        f"string() of true or false gives 'true' or 'false', and never '{text}'. "
        f"Compare it with '{text.lower()}', or use the value itself"
    )


def _arguments(call: lark.Tree, after: int) -> list[Any]:
    given = call.children[after:]
    return list(given[0].children) if given and isinstance(given[0], lark.Tree) else []


def _without(variable: Any, kinds: _Kinds) -> _Kinds:
    """*kinds* in the body of a macro, where *variable* is what it is bound to."""
    chain = _dotted_chain(variable)
    name = chain[0] if chain else ""
    return {path: kind for path, kind in kinds.items() if path.split(".")[0] != name}


def _literal_text(node: Any) -> str | None:
    literal = inner_node(node)
    if isinstance(literal, lark.Tree) and str(literal.data) == "literal":
        token = literal.children[0]
        if isinstance(token, lark.Token) and token.type in _TEXT_TOKENS:
            return str(celstr(token))
    return None


def _is_text_of_yes_or_no(node: Any, kinds: _Kinds) -> bool:
    call = inner_node(node)
    if not isinstance(call, lark.Tree) or str(call.data) != "ident_arg":
        return False
    arguments = _arguments(call, 1)
    return (
        str(call.children[0]) == "string"
        and len(arguments) == 1
        and _kind(arguments[0], kinds) == "boolean"
    )


def _kind(tree: Any, kinds: _Kinds) -> str | None:
    """What *tree* gives if it gives anything, or None where only a run knows."""
    node = inner_node(tree)
    if not isinstance(node, lark.Tree):
        return None
    rule = str(node.data)
    parts = node.children
    if rule == "literal":
        token = parts[0]
        if isinstance(token, lark.Token) and token.type in _KINDS_OF_LITERALS:
            return _KINDS_OF_LITERALS[token.type]
        return None if _literal_text(node) is None else "string"
    if rule in _ARITHMETIC:
        one, other = _kind(parts[0].children[0], kinds), _kind(parts[1], kinds)
        return one if one == other and one in _NUMBERS else None
    if rule in ("relation", "conditionaland", "conditionalor"):
        return "boolean"
    if rule == "unary":
        if str(parts[0].data) == "unary_not":
            return "boolean"
        operand = _kind(parts[1], kinds)
        return operand if operand in _NUMBERS else None
    if rule == "expr":
        one, other = _kind(parts[1], kinds), _kind(parts[2], kinds)
        return one if one == other else None
    if rule == "ident_arg":
        return _KINDS_OF_FUNCTIONS.get(str(parts[0]))
    if rule == "member_dot_arg":
        name = str(parts[1])
        return "boolean" if name in _YES_OR_NO_METHODS else "integer" if name == "size" else None
    chain = _dotted_chain(node)
    return None if chain is None else kinds.get(".".join(chain))
