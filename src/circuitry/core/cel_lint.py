"""Warnings about expressions that do what CEL doesn't have.

``cof`` counts with true and false, goes through a text letter by letter, and
reads ``int('1_000')``. CEL has none of that, and in a later release it is an
error here too, as in electricity. A run says so of an expression that it
evaluates (:func:`circuitry.core.cel_eval._evaluate`); this module says it
before, in the same words, where the expression itself shows it: with a literal,
a comparison, or an input whose declared type is known. A value whose type only
the run knows gets no warning here.

A comparison of ``string(x)`` with ``'True'`` is another matter: it was right
until ``string()`` wrote true and false as CEL does, and never is now (#1232).
"""

from __future__ import annotations

from collections.abc import Iterator, Mapping
from typing import Any

import lark
from celpy.evaluation import celstr

from .cel_eval import (
    COUNTS_WITH_BOOL,
    LIST_MACROS,
    CelError,
    _compile,
    _dotted_chain,
    has_space_or_underscore,
    later_error,
    spaced_number,
    text_as_list,
)
from .finding import Finding

__all__ = ["cel_warnings", "input_kinds"]

#: What an expression can be known to give here, by the names of JSON Schema.
_KNOWN_KINDS = frozenset({"boolean", "string"})

_TO_NUMBER = frozenset({"double", "int", "uint"})
_ARITHMETIC = frozenset({"addition", "multiplication"})
_YES_OR_NO_FUNCTIONS = frozenset({"bool", "has"})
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
    return [
        (code, later_error(expr, text) if code == "deprecated" else f"in the expression {expr!r}, {text}.")
        for code, text in found
    ]


def _mistakes(tree: Any, kinds: _Kinds) -> Iterator[tuple[str, str]]:
    node = _inner(tree)
    if not isinstance(node, lark.Tree):
        return
    rule = str(node.data)
    parts = node.children
    if rule in _ARITHMETIC:
        of_both = {_kind(parts[0].children[0], kinds), _kind(parts[1], kinds)}
        # A text and true or false are an error already with `+`, `-` and `/`.
        # `*` gives the text once or not at all. `%` works for some texts, such as
        # `'%d' % true`, which only a run tells.
        repeats = str(parts[0].data) == "multiplication_mul"
        if "boolean" in of_both and (repeats or "string" not in of_both):
            yield "deprecated", COUNTS_WITH_BOOL
    elif rule == "relation" and str(parts[0].data) in ("relation_eq", "relation_ne"):
        both = (parts[0].children[0], parts[1])
        for one, other in (both, both[::-1]):
            text = _literal_text(other)
            if text in ("True", "False") and _is_text_of_yes_or_no(one, kinds):
                yield "no-effect", _never_equal(text)
    elif rule == "ident_arg" and str(parts[0]) in _TO_NUMBER:
        for argument in _arguments(node, 1)[:1]:
            if _kind(argument, kinds) == "boolean":
                yield "deprecated", COUNTS_WITH_BOOL
            text = _literal_text(argument)
            if text is not None and has_space_or_underscore(text):
                yield "deprecated", spaced_number(str(parts[0]))
    elif rule == "member_dot_arg" and str(parts[1]) in LIST_MACROS:
        if _kind(parts[0], kinds) == "string":
            yield "deprecated", text_as_list(str(parts[1]))
        arguments = _arguments(node, 2)
        if len(arguments) == 2:
            yield from _mistakes(parts[0], kinds)
            yield from _mistakes(arguments[1], _without(_inner(arguments[0]), kinds))
            return
    for part in parts:
        yield from _mistakes(part, kinds)


def _never_equal(text: str) -> str:
    return (
        f"string() of true or false gives 'true' or 'false', and never '{text}'. "
        f"Compare it with '{text.lower()}', or use the value itself"
    )


def _inner(node: Any) -> Any:
    """*node* without the rules around it that only pass on what is in them."""
    while (
        isinstance(node, lark.Tree)
        and len(node.children) == 1
        and isinstance(node.children[0], lark.Tree)
        and str(node.data) not in ("list_lit", "map_lit")
    ):
        node = node.children[0]
    return node


def _arguments(call: lark.Tree, after: int) -> list[Any]:
    given = call.children[after:]
    return list(given[0].children) if given and isinstance(given[0], lark.Tree) else []


def _without(variable: Any, kinds: _Kinds) -> _Kinds:
    """*kinds* in the body of a macro, where *variable* is what it is bound to."""
    chain = _dotted_chain(variable)
    name = chain[0] if chain else ""
    return {path: kind for path, kind in kinds.items() if path.split(".")[0] != name}


def _literal_text(node: Any) -> str | None:
    literal = _inner(node)
    if isinstance(literal, lark.Tree) and str(literal.data) == "literal":
        token = literal.children[0]
        if isinstance(token, lark.Token) and token.type in _TEXT_TOKENS:
            return str(celstr(token))
    return None


def _is_text_of_yes_or_no(node: Any, kinds: _Kinds) -> bool:
    call = _inner(node)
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
    node = _inner(tree)
    if not isinstance(node, lark.Tree):
        return None
    rule = str(node.data)
    parts = node.children
    if rule == "literal":
        token = parts[0]
        if isinstance(token, lark.Token) and token.type == "BOOL_LIT":
            return "boolean"
        return None if _literal_text(node) is None else "string"
    if rule in ("relation", "conditionaland", "conditionalor"):
        return "boolean"
    if rule == "unary":
        return "boolean" if str(parts[0].data) == "unary_not" else None
    if rule == "expr":
        one, other = _kind(parts[1], kinds), _kind(parts[2], kinds)
        return one if one == other else None
    if rule == "ident_arg":
        name = str(parts[0])
        return "boolean" if name in _YES_OR_NO_FUNCTIONS else "string" if name == "string" else None
    if rule == "member_dot_arg":
        return "boolean" if str(parts[1]) in _YES_OR_NO_METHODS else None
    chain = _dotted_chain(node)
    return None if chain is None else kinds.get(".".join(chain))
