"""CEL expression evaluator backed by `cel-python <https://pypi.org/project/cel-python/>`_.

CEL is a core language of the DOL — a ``mode: cel`` conditional is the
only way to branch a run deterministically — so this module runs a real
CEL implementation (the ``celpy`` package) rather than a translation into
some other expression language. Everything the CEL spec defines is
available: the comprehension macros (``all``, ``exists``, ``exists_one``,
``map``, ``filter``), ``has()``, ``!``, the ternary ``?:``, the standard
function library (``size``, ``int``, ``string``, ``matches``, …) and CEL's
own type rules — so ``1 == true`` is ``false``, not ``true`` the way
Python's ``1 == True`` would have it.

Expressions are parsed once and cached by source string; a hot loop
condition pays the parser cost on its first iteration only.

The evaluator is **fail-loud about the expression**: a malformed
expression, an unknown function, or a type error raises
:class:`CelEvaluationError` rather than silently answering ``False``. A
silent ``false`` is indistinguishable from a legitimately false
condition, so a typo in an expression used to quietly route every run
down the ``else`` branch.

**Absent state is not an expression error.** An unset ``state.`` path —
a disabled node, an effect that has not run yet, a dry run with no
outputs — makes the whole expression ``False`` by rule, matching the
framework's absent-reads-empty convention (a template referencing a
disabled node renders empty; a CEL condition on one is false). That rule
follows evaluation rather than preceding it: each unguarded ``state.``
read is decided, against the run state, only when evaluation actually
reaches it, and the rule applies only if the whole expression's result
turns out to be that one read. ``has()``, the ternary ``?:``, ``&&``/
``||`` and the ``all``/``exists`` macros guard a read exactly the way CEL
defines those constructs — an untaken ternary branch, the short-circuited
side of ``&&``/``||``, or an ``exists`` element that already matched
never triggers the rule. When it does apply, it is logged at warning
level naming the path — not swallowed from an exception, which is what
hides real defects. An expression whose unset read does not decide the
result reports whatever other error it has instead of quietly being
``False``.

Three escape hatches from that rule:

* ``state.prime.x.value == null`` and ``!= null`` answer the question whether
  the value is there: a path held against the word ``null`` reads as ``null``
  when it is missing (:func:`_marks_of_null_questions`), with no warning and
  under ``strict`` too (#1198). The same holds for the names that ``expect:``
  and the ``when`` of a field have.

* ``has(state.prime.x.value)`` is true exactly when that read would
  evaluate without error — unaffected by this rule either way.
  ``has(state.prime.x.value) && state.prime.x.value > 1`` evaluates
  properly instead of collapsing to ``False``.
* ``strict: true`` on the conditional (or the loop's ``while``) turns an
  unresolved read back into a :class:`CelEvaluationError`, but only for a
  read that decides the result. An order-exit rule like
  ``state.prime.tick.value.price <= state.input.stop_price`` must never
  take the no-exit branch because a field went missing.

The same parser backs :func:`validate_cel_syntax`, which the compiler
calls for every ``mode: cel`` expression so ``cof check`` rejects a bad
expression before a run ever dispatches, and :func:`state_paths`, which
``core.state_ns`` uses to police the ``state.<namespace>`` grammar
against the parse tree rather than against a regex over the source.

**Nesting has one explicit limit.** :func:`_compile` rejects an
expression nested deeper than :data:`MAX_CEL_NESTING_DEPTH` as soon as it
parses, before anything -- the state-path walk below, or evaluation
itself -- recurses over its tree. electricity enforces the identical
limit, the identical depth count and the identical message, so the two
engines reject exactly the same expressions rather than each failing
wherever its own recursion happens to give out, which used to differ by
shape and by Python version. An expression compiled only at run time (a
``use: inline`` child rendered from a template) gets the same check the
first time it compiles, with the same message.
"""

from __future__ import annotations

import copy
import datetime
import logging
import math
import operator
import re
import threading
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass, field
from decimal import ROUND_HALF_UP, Decimal
from functools import cmp_to_key
from functools import reduce as functools_reduce
from typing import Any, cast

import celpy
import lark
import re2
from celpy import celtypes
from celpy.evaluation import (
    CELEvalError,
    CELSyntaxError,
    Evaluator,
    NameContainer,
    base_functions,
)

from .finding import Finding

logger = logging.getLogger(__name__)

_MAX_EXPR_LENGTH = 4096

#: How many compiled expressions to keep. An orchestration has a bounded
#: number of distinct CEL expressions; the cap only matters for a
#: long-lived process compiling many different documents.
_CACHE_MAX_ENTRIES = 512


class CelError(Exception):
    """Base class for CEL parse, validation and evaluation errors."""

    def __init__(
        self, message: str, *, expression: str, too_deeply_nested: bool = False
    ) -> None:
        super().__init__(message)
        self.expression = expression
        #: Set only when *expression* is over :data:`MAX_CEL_NESTING_DEPTH`
        #: -- lets :func:`validate_cel_syntax` report the one-line "nested
        #: too deeply" text instead of wrapping it as a generic parse
        #: failure (which would repeat the whole, deeply nested
        #: expression back in the message).
        self.too_deeply_nested = too_deeply_nested


class CelValidationError(CelError, ValueError):
    """A CEL expression was rejected at compile time (``cof check``).

    Subclasses ``ValueError`` so it flows through the compiler's existing
    error handling alongside every other compile-time rejection.
    """


class CelEvaluationError(CelError, RuntimeError):
    """A CEL expression failed to parse or evaluate at runtime.

    Carries the offending ``expression``; the underlying failure is
    chained as ``__cause__``.
    """



class _Refused(CELEvalError):
    """Stands in for what still works and will be an error (:func:`_old_way`)."""

    def __init__(self, reason: str) -> None:
        super().__init__(reason)
        self.reason = reason


#: What a node of a parse tree gives instead of its own value, by its ``id()``:
#: the path of an unset read, or ``None`` for CEL's ``null``.
_Marks = dict[int, "str | None"]


class _UnsetRead(CELEvalError):
    """Stands in for one unguarded ``state.`` read while it is unset.

    Raised by :class:`_StateEvaluator`'s ``member_dot`` in place of
    evaluating the chain, so the surrounding expression decides — via the
    ordinary CEL rules for ``has()``, ``?:``, ``&&``/``||`` and
    ``all``/``exists`` — whether this read ends up deciding the result.
    Only then does :func:`_evaluate_in_state` apply the absent-state rule,
    naming :attr:`path`.
    """

    def __init__(self, path: str) -> None:
        super().__init__(f"unset state path {path!r}", KeyError, (path,))
        self.path = path


def _error_text(exc: CELEvalError) -> str:
    """*exc* in Circuitry's own words, never cel-python's activation repr,
    a Python exception's args tuple, or a bare Python type repr.

    cel-python's own ``CELEvalError`` carries its message as ``args[0]``
    and, for most of its own raise sites, appends the Python exception
    class and *its* ``args`` as two more positional arguments — harmless
    until something ``str()``s the exception, which for a multi-arg
    ``Exception`` is ``repr(args)``, not ``args[0]``. That is where every
    one of this function's cases actually originates: an index/key
    lookup's or an arithmetic operator's own ``args[0]`` is already the
    final text (``_StateEvaluator`` builds those directly, elsewhere in
    this module); every other binary or unary operator type mismatch
    (``<``, ``in``, ``+``, unary ``!``/``-``, ...) is left to cel-python's
    base ``Evaluator``, whose ``args[0]`` names the operator and the
    *types* involved as Python class reprs (never a value), while the
    *trailing* positional arguments are the wrapped Python exception's own
    ``args`` — which, for a relational comparison, is cel-python's own
    ``no such overload: <left repr> <type> != <right repr> <type>``,
    carrying the operands themselves. Taking only ``args[0]`` drops that
    unconditionally; the regex below then turns its Python class reprs
    into CEL type names.

    cel-python words an undeclared identifier, function or method as
    ``"undeclared reference to '<name>' (in activation '<repr>')"``, with
    the name recoverable from ``exc.args[2][0]`` regardless of which of
    the three raised it. The activation repr holds the whole
    ``google.protobuf`` annotation tree, every registered function, and —
    for :func:`evaluate_cel_expect` — the converted run state, so it is
    never included.
    """
    args = exc.args
    message = args[0] if args and isinstance(args[0], str) else str(exc)
    if (
        message.startswith("undeclared reference to ")
        and len(args) > 2
        and isinstance(args[2], tuple)
        and args[2]
    ):
        return f"undeclared reference to {args[2][0]!r}"
    overload = _OVERLOAD_RE.fullmatch(message)
    if overload:
        symbol = _overload_symbol(overload["op"])
        phrases = [
            _class_repr_to_phrase(m) for m in _CLASS_REPR_RE.finditer(overload["types"])
        ]
        if symbol in _COMPARISON_SYMBOLS and len(phrases) == 2:
            # Matches `electricity-cel`'s own wording for the same
            # failure (its `cel::ExecutionError::ValuesNotComparable`,
            # raised by the same four operators) exactly.
            return f"cannot compare {phrases[0]} to {phrases[1]}"
        hint = one_kind_hint(symbol, phrases)
        return f"cannot apply {symbol!r} to {_join_phrases(phrases)}{hint}"
    return message


#: The four operators whose type mismatch is a comparison, not a
#: generic overload failure -- worded like one ("cannot compare a map
#: to an int"), matching `electricity-cel`'s own wording for the same
#: `cel` crate failure (`ExecutionError::ValuesNotComparable`) exactly,
#: never the generic "cannot apply '<' to ..." template every other
#: operator here gets.
_COMPARISON_SYMBOLS = frozenset({"<", "<=", ">", ">="})


def one_kind_hint(symbol: str, phrases: list[str]) -> str:
    """What to write instead of *symbol* between a whole number and a decimal
    one, in the words of electricity's ``one_kind_hint``; else nothing."""
    if len(phrases) != 2 or "a double" not in phrases or not {"an int", "a uint"} & {*phrases}:
        return ""
    if symbol == "%":
        return ". '%' is for whole numbers: write int(x) for a decimal x"
    if symbol in ("+", "-", "*", "/"):
        return ". Make both of one kind: double(x) for a whole number x, or 2.0 instead of 2"
    return ""


def _join_phrases(phrases: list[str]) -> str:
    """*phrases* as an English list: ``"a, b and c"``, never an
    ``(a, b, c)`` tuple."""
    if len(phrases) <= 1:
        return ", ".join(phrases)
    return f"{', '.join(phrases[:-1])} and {phrases[-1]}"


#: cel-python's own grammar-rule names (a binary or unary operator
#: node's ``tree.data``, which its base ``Evaluator`` methods -- never
#: overridden here, since they raise only on a type mismatch rather than
#: a container/key error -- report via ``!r}`` on the parsed lark Token,
#: printing as ``Token('RULE', '<name>')``) to the CEL operator text.
_CEL_RULE_SYMBOLS: dict[str, str] = {
    "relation_lt": "<",
    "relation_le": "<=",
    "relation_gt": ">",
    "relation_ge": ">=",
    "relation_eq": "==",
    "relation_ne": "!=",
    "relation_in": "in",
    "addition_add": "+",
    "addition_sub": "-",
    "multiplication_mul": "*",
    "multiplication_div": "/",
    "multiplication_mod": "%",
    "unary_not": "!",
    "unary_neg": "-",
}

#: ``_StateEvaluator``'s own overload failures (``&&``/``||``/``?:``)
#: spell cel-python's function name literally rather than via a Token's
#: repr, so they need no un-reproing -- just the CEL spelling.
_CEL_FUNCTION_SYMBOLS: dict[str, str] = {
    "_||_": "||",
    "_&&_": "&&",
    "_?_:_": "?:",
}

_OVERLOAD_RE = re.compile(
    r"found no matching overload for (?P<op>.+?) applied to '\((?P<types>.*)\)'"
)
_RULE_TOKEN_RE = re.compile(r"Token\('RULE', '(\w+)'\)")
_CLASS_REPR_RE = re.compile(r"<class '(?:celpy\.celtypes\.)?(\w+)'>")


def _overload_symbol(op: str) -> str:
    """*op*, cel-python's own spelling of a failed overload's operator,
    as the CEL operator text (never a lark Token repr or a bare function
    name)."""
    if op in _CEL_FUNCTION_SYMBOLS:
        return _CEL_FUNCTION_SYMBOLS[op]
    rule = _RULE_TOKEN_RE.fullmatch(op)
    if rule:
        return _CEL_RULE_SYMBOLS.get(rule[1], rule[1])
    return op


#: CEL's own type names (the ``type()``/conversion-function vocabulary
#: cel-python's own ``evaluation.py`` already uses, ``null_type`` read as
#: ``null`` per that vocabulary's own comment), keyed by the concrete
#: ``celtypes`` class every value of that type is an instance of.
_CEL_TYPE_NAMES: dict[type, str] = {
    celtypes.BoolType: "bool",
    celtypes.BytesType: "bytes",
    celtypes.DoubleType: "double",
    celtypes.DurationType: "duration",
    celtypes.IntType: "int",
    celtypes.ListType: "list",
    celtypes.MapType: "map",
    celtypes.NullType: "null",
    celtypes.StringType: "string",
    celtypes.TimestampType: "timestamp",
    celtypes.UintType: "uint",
    type(None): "null",
}

#: The indefinite article each CEL type name takes ("a map", "an int",
#: "a uint" — "uint" starts with a vowel letter but a consonant sound,
#: so it takes "a" the way "a user" does, not "an").
_CEL_TYPE_ARTICLES: dict[str, str] = {
    "bool": "a",
    "bytes": "a",
    "double": "a",
    "duration": "a",
    "int": "an",
    "list": "a",
    "map": "a",
    "null": "a",
    "string": "a",
    "timestamp": "a",
    "uint": "a",
}


def _cel_type_name(value: Any) -> str:
    """*value*'s CEL type name, never a Python class name."""
    return _CEL_TYPE_NAMES.get(type(value), type(value).__name__.lower())


def _cel_type_phrase(value: Any) -> str:
    """*value*'s CEL type name with its indefinite article, e.g. ``"an int"``."""
    name = _cel_type_name(value)
    return f"{_CEL_TYPE_ARTICLES.get(name, 'a')} {name}"


#: ``_CEL_TYPE_NAMES`` keyed by the ``celtypes`` class's own name instead
#: of the class itself -- what a Python class repr (``<class
#: 'celpy.celtypes.IntType'>``) spells it as, for :func:`_class_repr_to_phrase`.
_CEL_CLASS_NAME_TO_CEL: dict[str, str] = {
    cls.__name__: name for cls, name in _CEL_TYPE_NAMES.items() if cls is not type(None)
}


def _class_repr_to_phrase(match: re.Match[str]) -> str:
    """A ``<class 'celpy.celtypes.XxxType'>`` regex match as its CEL type
    phrase, e.g. ``"an int"`` -- never the class repr itself, which names
    cel-python's own implementation, not CEL's vocabulary."""
    name = _CEL_CLASS_NAME_TO_CEL.get(match[1], match[1].lower())
    return f"{_CEL_TYPE_ARTICLES.get(name, 'a')} {name}"


def _repr_key(value: Any) -> str:
    """*value* the way a key or index belongs in an error: a string in
    single quotes, every other CEL scalar bare — never a container's
    own repr, which :func:`_cel_type_phrase` names only by type."""
    if isinstance(value, celtypes.StringType):
        return repr(str(value))
    if isinstance(value, celtypes.BytesType):
        return repr(bytes(value))
    if isinstance(value, celtypes.BoolType):
        return "true" if value else "false"
    if isinstance(value, (celtypes.IntType, celtypes.UintType)):
        return str(int(value))
    if isinstance(value, celtypes.DoubleType):
        return repr(float(value))
    return str(value)


class _StateEvaluator(Evaluator):
    """Evaluates CEL the way :mod:`cel_eval` needs, not the way cel-python does.

    Every method below that walks the tree replaces its base-class
    counterpart's body outright (never a ``super()`` call, never a shared
    helper called per tree level). Every tree this evaluator ever walks already passed
    :func:`_compile`'s own :data:`MAX_CEL_NESTING_DEPTH` check, well under
    where cel-python's own recursive evaluator (or this one) could
    exhaust Python's recursion budget for any shape -- see
    :func:`_nesting_depth`. ``marks`` is ``id(node) -> path`` for
    the ``member_dot`` occurrences this one evaluation found unset —
    computed once, before evaluating, by :func:`_mark_unset`; it is shared
    unchanged with every :meth:`sub_evaluator` this evaluator builds for a
    macro body, so a mark inside ``all``/``exists``/``map``/``filter``
    still fires. A mark of ``None`` is a path that is asked for ``null`` and
    isn't there. The cached parse tree itself is shared and read-only.
    """

    def __init__(self, ast: lark.Tree, activation: Any, marks: _Marks) -> None:
        super().__init__(ast, activation)
        self._marks = marks

    def sub_evaluator(self, ast: lark.Tree) -> _StateEvaluator:
        return _StateEvaluator(ast, self.activation, self._marks)

    def function_eval(self, name_token: lark.Token, exprlist: Any = None) -> Any:
        result = super().function_eval(_called(name_token), exprlist)
        if name_token.value in ONLY_METHODS and not isinstance(result, CELEvalError):
            return _old_way(called_as_function(name_token.value)) or result
        return result

    def method_eval(self, object: Any, method_ident: lark.Token, exprlist: Any = None) -> Any:
        result = super().method_eval(object, _called(method_ident), exprlist)
        if method_ident.value in OF_ONE_VALUE and not isinstance(result, CELEvalError):
            return _old_way(called_as_method(method_ident.value)) or result
        return result

    def member_dot(self, tree: lark.Tree) -> Any:
        if id(tree) in self._marks:
            path = self._marks[id(tree)]
            return None if path is None else _UnsetRead(path)
        member_tree, property_name_token = cast(
            "tuple[lark.Tree, lark.Token]", tree.children
        )
        member = self.visit(member_tree)
        property_name = property_name_token.value
        if isinstance(member, CELEvalError):
            return member
        if isinstance(member, NameContainer):
            if property_name in member:
                return member[property_name].value
            err = f"no such name {property_name!r} in {sorted(member.keys())!r}"
            return CELEvalError(err, tree=tree)
        if isinstance(member, celtypes.MessageType):
            return member.get(property_name)
        if isinstance(member, celtypes.MapType):
            try:
                return member[property_name]
            except KeyError:
                return CELEvalError(f"no such key: {property_name!r}", tree=tree)
        return CELEvalError(
            f"cannot select field {property_name!r} on {_cel_type_phrase(member)}",
            tree=tree,
        )

    def member_index(self, tree: lark.Tree) -> Any:
        if id(tree) in self._marks:
            return None  # Asked for null, and not there.
        # ``visit_children`` (not two direct ``self.visit()`` calls),
        # matching the base method's own frame count per nesting level
        # -- see conditionalor's comment. ``func`` is ``_[_]``'s own
        # registered function, wrapped by ``_propagate_first_error``
        # (module level, near ``_FUNCTIONS``): either operand already
        # being a ``CELEvalError`` (an unset read, or any other) is
        # returned outright, before the real lookup ever runs, so the
        # except clauses below only ever see a genuine lookup failure.
        member, index = self.visit_children(tree)
        func = self.activation.resolve_function("_[_]")
        try:
            return func(member, index)
        except KeyError as ex:
            value = CELEvalError(f"no such key: {_repr_key(index)}", tree=tree)
            value.__cause__ = ex
            return value
        except IndexError as ex:
            value = CELEvalError(
                f"{_cel_type_name(member)} index out of range: {_repr_key(index)}",
                tree=tree,
            )
            value.__cause__ = ex
            return value
        except TypeError as ex:
            value = CELEvalError(
                f"cannot index {_cel_type_phrase(member)} with "
                f"{_cel_type_phrase(index)}",
                tree=tree,
            )
            value.__cause__ = ex
            return value

    def expr(self, tree: lark.Tree) -> Any:
        if len(tree.children) == 1:
            values = self.visit_children(tree)
            return values[0]
        if len(tree.children) == 3:
            cond_value = self.visit(tree.children[0])
            if isinstance(cond_value, CELEvalError):
                return cond_value
            if isinstance(cond_value, celtypes.BoolType):
                return self.visit(tree.children[1] if cond_value else tree.children[2])
            func = self.activation.resolve_function("_?_:_")
            left: Any = celtypes.BoolType(False)
            right: Any = celtypes.BoolType(False)
            try:
                if cond_value:
                    left = self.visit(tree.children[1])
                else:
                    right = self.visit(tree.children[2])
                return func(cond_value, left, right)
            except TypeError as ex:
                err = (
                    f"found no matching overload for _?_:_ applied to "
                    f"'({type(cond_value)}, {type(left)}, {type(right)})'"
                )
                value = CELEvalError(err, ex.__class__, ex.args, tree=tree)
                value.__cause__ = ex
                return value
        raise CELSyntaxError(
            f"{tree.data} {tree.children}: bad expr node",
            line=tree.meta.line,
            column=tree.meta.column,
        )

    def conditionalor(self, tree: lark.Tree) -> Any:
        if len(tree.children) == 1:
            values = self.visit_children(tree)
            return values[0]
        if len(tree.children) == 2:
            # Both sides are visited unconditionally, exactly like the base
            # method's own ``visit_children(tree)`` call (never two direct
            # ``self.visit()`` calls here, which would shed the frames that
            # call goes through and move the nesting-depth boundary this
            # left-recursive grammar rule shares with every other left
            # operand). cel-python turns every relevant failure (an unset
            # read, a bad operand) into a value rather than raising, so
            # visiting the side that does not end up deciding has no
            # observable effect beyond the one real short-circuiting buys:
            # not raising on a *catastrophic* failure (nesting) there — the
            # same limit the base method already has.
            left, right = self.visit_children(tree)
            if isinstance(left, celtypes.BoolType) and bool(left):
                return left
            if isinstance(right, celtypes.BoolType) and bool(right):
                return right
            if isinstance(right, CELEvalError):
                return right
            if isinstance(left, CELEvalError):
                return left
            if isinstance(left, celtypes.BoolType) and isinstance(
                right, celtypes.BoolType
            ):
                return celtypes.BoolType(bool(left) or bool(right))
            err = (
                f"found no matching overload for _||_ applied to "
                f"'({type(left)}, {type(right)})'"
            )
            return CELEvalError(err, TypeError, None, tree=tree)
        raise CELSyntaxError(
            f"{tree.data} {tree.children}: bad conditionalor node",
            line=tree.meta.line,
            column=tree.meta.column,
        )

    def conditionaland(self, tree: lark.Tree) -> Any:
        if len(tree.children) == 1:
            values = self.visit_children(tree)
            return values[0]
        if len(tree.children) == 2:
            # See conditionalor's comment: both sides visited unconditionally.
            left, right = self.visit_children(tree)
            if isinstance(left, celtypes.BoolType) and not bool(left):
                return left
            if isinstance(right, celtypes.BoolType) and not bool(right):
                return right
            if isinstance(right, CELEvalError):
                return right
            if isinstance(left, CELEvalError):
                return left
            if isinstance(left, celtypes.BoolType) and isinstance(
                right, celtypes.BoolType
            ):
                return celtypes.BoolType(bool(left) and bool(right))
            err = (
                f"found no matching overload for _&&_ applied to "
                f"'({type(left)}, {type(right)})'"
            )
            return CELEvalError(err, TypeError, None, tree=tree)
        raise CELSyntaxError(
            f"{tree.data} {tree.children}: bad conditionaland node",
            line=tree.meta.line,
            column=tree.meta.column,
        )

    def multiplication(self, tree: lark.Tree) -> Any:
        if len(tree.children) == 1:
            values = self.visit_children(tree)
            return values[0]
        if len(tree.children) == 2:
            left_op = cast("lark.Tree", tree.children[0])
            op_name = {
                "multiplication_div": "_/_",
                "multiplication_mul": "_*_",
                "multiplication_mod": "_%_",
            }[left_op.data]
            func = self.activation.resolve_function(op_name)
            # NOTE: values have the structure [[left], right] -- see
            # conditionalor's comment: matching the base method's own
            # access pattern, not a simplification of it, keeps the
            # frame count per nesting level identical.
            (left, *_), right = cast(
                "tuple[list[Any], Any]", self.visit_children(tree)
            )
            try:
                return func(left, right)
            except TypeError as ex:
                err = (
                    f"found no matching overload for {left_op.data!r} "
                    f"applied to '({type(left)}, {type(right)})'"
                )
                value = CELEvalError(err, ex.__class__, ex.args, tree=tree)
                value.__cause__ = ex
                return value
            except ZeroDivisionError as ex:
                text = "division by zero" if op_name == "_/_" else "modulus by zero"
                value = CELEvalError(text, tree=tree)
                value.__cause__ = ex
                return value
            except (ValueError, OverflowError) as ex:
                value = CELEvalError(
                    "return error for overflow", ex.__class__, ex.args, tree=tree
                )
                value.__cause__ = ex
                return value
        raise CELSyntaxError(
            f"{tree.data} {tree.children}: bad multiplication node",
            line=tree.meta.line,
            column=tree.meta.column,
        )

    def mapinits(self, tree: lark.Tree) -> Any:
        # ``visit_children`` (not a per-child ``self.visit()`` loop), to
        # match the base method's own frame count per nesting level — see
        # conditionalor's comment.
        values = self.visit_children(tree)
        for value in values:
            if isinstance(value, CELEvalError):
                return value
        result = celtypes.MapType()
        for key, value in zip(values[0::2], values[1::2], strict=True):
            try:
                duplicate = key in result
            except TypeError as ex:
                raise ValueError(
                    f"cannot use {_cel_type_phrase(key)} as a key"
                ) from ex
            if duplicate:
                raise ValueError(f"duplicate key: {_repr_key(key)}")
            result[cast(Any, key)] = cast(Any, value)
        return result

    def member_dot_arg(self, tree: lark.Tree) -> Any:
        member_tree, method_name_token = cast(
            "tuple[lark.Tree, lark.Token]", tree.children[:2]
        )
        if method_name_token.value in {
            "map",
            "filter",
            "all",
            "exists",
            "exists_one",
            "reduce",
            "min",
        }:
            member_list = self.visit(member_tree)
            if isinstance(member_list, CELEvalError):
                return member_list
            name = method_name_token.value
            if isinstance(member_list, str) and name in LIST_MACROS:
                refused = _old_way(text_as_list(name))
                if refused is not None:
                    return refused
            if name == "map":
                # build_ss_macro_eval (not build_macro_eval), matching all/exists
                # below: the base build_macro_eval's sub_expr *raises* a
                # CELEvalError, which would escape list construction as a
                # Python exception instead of a value, bypassing the
                # enclosing &&/|| and reaching strict/the unset-path rule
                # directly rather than letting the operator decide.
                sub_expr = self.build_ss_macro_eval(tree)
                mapped: list[Any] = []
                for item in member_list:
                    value = sub_expr(item)
                    if isinstance(value, CELEvalError):
                        return value
                    mapped.append(value)
                return celtypes.ListType(mapped)
            if name == "filter":
                sub_expr = self.build_ss_macro_eval(tree)
                filtered: list[Any] = []
                for item in member_list:
                    value = sub_expr(item)
                    value = _yes_or_no(name, value)
                    if isinstance(value, CELEvalError):
                        return value
                    if value:
                        filtered.append(item)
                return celtypes.ListType(filtered)
            if name in ("all", "exists"):
                sub_expr = self.build_ss_macro_eval(tree)
                decisive = name == "exists"
                last_error: Any = None
                for item in member_list:
                    value = sub_expr(item)
                    if isinstance(value, celtypes.BoolType) and bool(value) == decisive:
                        return celtypes.BoolType(decisive)
                    if isinstance(value, CELEvalError):
                        last_error = value
                    elif not isinstance(value, celtypes.BoolType):
                        last_error = CELEvalError(
                            "no such overload", TypeError, None, tree=tree
                        )
                if last_error is not None:
                    return last_error
                return celtypes.BoolType(not decisive)
            if name == "exists_one":
                sub_expr = self.build_ss_macro_eval(tree)
                count = 0
                for item in member_list:
                    value = sub_expr(item)
                    value = _yes_or_no(name, value)
                    if isinstance(value, CELEvalError):
                        return value
                    if bool(value):
                        count += 1
                return celtypes.BoolType(count == 1)
            if name == "reduce":
                reduce_expr, init_expr_tree = self.build_reduce_macro_eval(tree)
                initial_value = self.visit(init_expr_tree)
                return functools_reduce(reduce_expr, member_list, initial_value)
            # name == "min"
            try:
                smallest = min(member_list, key=cmp_to_key(_smaller_first))
                return _old_way(HAS_NO_MIN) or smallest
            except ValueError as ex:
                err = (
                    "Attempt to reduce an empty sequence or a sequence with a "
                    "None value"
                )
                return CELEvalError(err, ex.__class__, ex.args, tree=tree)
        if len(tree.children) == 2:
            member, ident = self.visit_children(tree)
            return self.method_eval(member, cast(lark.Token, ident))
        member, ident, expr_iter = self.visit_children(tree)
        return self.method_eval(
            member, cast(lark.Token, ident), cast(Any, expr_iter)
        )


def _yes_or_no(macro: str, value: Any) -> Any:
    """What the condition of *macro* gives, which can be anything here."""
    if isinstance(value, (*_BOOL, CELEvalError)):
        return value
    return _old_way(not_yes_or_no(macro)) or value


def _mark_unset(
    occurrences: tuple[tuple[Any, str], ...], ctx: Mapping[str, Any]
) -> _Marks:
    """``id(node) -> path`` for every occurrence in *occurrences* that *ctx* lacks.

    Runs once per evaluation, not once per tree level — unlike
    :class:`_StateEvaluator`'s methods, this has no nesting-depth budget to
    respect.
    """
    return {
        id(node): path
        for node, path in occurrences
        if _first_unresolved([path], ctx) is not None
    }


def _marks_of_null_questions(
    questions: Sequence[_NullQuestion], names: Mapping[str, Any]
) -> _Marks:
    """A mark for each of *questions* whose path isn't there in *names*, the
    values that the expression has: it gives ``null``."""
    return {id(asked.node): None for asked in questions if _is_not_there(asked.path, names)}


# ---------------------------------------------------------------------------
# What still works, and will be an error (#1185, #1232, #1237, #1268)
# ---------------------------------------------------------------------------


@dataclass
class _OldWays:
    """What one evaluation does with an expression that CEL has no answer to, and
    what it has seen of that."""

    #: Whether it is an error already, to see what a later release will give.
    refuse: bool = False
    reasons: list[str] = field(default_factory=list)
    #: Whether ``string()`` gives ``True`` and ``False``, to see what an earlier
    #: release gave.
    python_texts: bool = False
    #: Whether ``string()`` takes true for false, to see what the expression
    #: gives for the other one.
    flipped: bool = False
    #: Whether what ``string()`` made of true or false met ``'True'`` or ``'False'``.
    met_python_text: bool = False


_old_ways: ContextVar[_OldWays | None] = ContextVar("cel_old_ways", default=None)


def _old_way(reason: str) -> _Refused | None:
    """Called where cel-python gives an answer and CEL has none: what to give
    instead of that answer, if anything."""
    old = _old_ways.get()
    if old is None:
        return None
    if old.refuse:
        return _Refused(reason)
    old.reasons.append(reason)
    return None


#: Why each of them will be an error, and what to write instead. ``cof check``
#: (``core.cel_lint``) and a run say it in the same words.
COUNTS_WITH_BOOL = (
    "true and false aren't numbers in CEL, and count as 1 and 0 here. "
    "Write (x ? 1 : 0) to count an x that is true or false"
)


def spaced_number(function: str) -> str:
    return (
        f"a number has no spaces and no underscores in CEL, and {function}() leaves them out "
        "here. Take them out of the text before, in the step that it comes from"
    )


def digits_only(function: str) -> str:
    return (
        f"{function}() reads only the digits 0 to 9 in CEL, and more than them here, such as "
        "0x1f. Write the number with these digits, in the step that it comes from"
    )


COUNTS_WITH_DOUBLE = (
    "CEL counts whole and decimal numbers only with their own kind. "
    "Write double(x) for a whole number x, and 1.0 for 1"
)
COUNTS_WITH_UINT = (
    "CEL counts numbers with and without a 'u' only with their own kind. "
    "Write int(x) for an x with a 'u'"
)
COUNTS_WITH_DURATION = (
    "a duration has only + and - with another one or with a time in CEL. "
    "Count with its seconds, as in duration(string(x.getSeconds() * 2) + 's')"
)
MINUS_DURATION = "CEL has no minus before a duration. Write duration('0s') - x"
FILLS_IN_TEXT = (
    "CEL has no '%' after a text, which fills in its places here. "
    "Write 'a text ' + string(x), or use a template"
)
NUMBER_AS_BOOL = (
    "a number isn't true or false in CEL, and bool() makes one of them of it here. "
    "Write x != 0"
)
NUMBER_TEXT_AS_BOOL = (
    "of all numbers in a text, bool() reads only '1' and '0' in CEL, and every one here. "
    "Write int(x) != 0 for such a text x"
)


def bytes_as_text(function: str) -> str:
    return (
        f"{function}() reads a text and no bytes in CEL, and both here. "
        f"Write {function}(string(x)) for bytes x"
    )


def null_as_value(function: str) -> str:
    empty = {"bool": "false", "double": "0.0", "uint": "0u"}.get(function, "0")
    return (
        f"null has no value in CEL, and {function}() makes {empty} of it here. "
        f"Write (x == null ? {empty} : {function}(x)) for an x that can be null"
    )


def more_than_one(function: str) -> str:
    return f"{function}() takes one value in CEL, and more here. Write {function}(x)"


def called_as_method(function: str) -> str:
    return f"CEL has no x.{function}(), which works here. Write {function}(x)"


def called_as_function(method: str) -> str:
    return f"CEL has no {method}(x), which works here. Write x.{method}()"


def no_conversion(name: str) -> str:
    return f"CEL makes no {name} with {name}(x), which works here. Write x for an x that is a {name}"


LIST_CONTAINS = (
    "contains() looks into a text in CEL, and into a list and a map here, too. "
    "Write 'a' in x for x.contains('a')"
)


def not_yes_or_no(macro: str) -> str:
    return (
        f"the condition of {macro}() gives true or false in CEL, and here it can give anything, "
        "which counts as true if it isn't empty, 0 or null. Write x != '', x != 0 or x != null"
    )


HAS_NO_MIN = (
    "CEL has no x.min(), which works here. "
    "Write x.filter(a, x.all(b, a <= b))[0] for the smallest value in x"
)
NOT_A_WHOLE_TIME = (
    "timestamp() reads only a date with a time and a zone in CEL, such as "
    "'2026-01-02T00:00:00Z', and more than that here. Write all three, as in "
    "timestamp(x + 'T00:00:00Z') for a date x"
)
TIME_AS_UINT = "uint() reads no time in CEL, and one here. Write uint(int(x)) for a time x"
UNIT_OF_DURATION = (
    "duration() reads only numbers with the units h, m, s, ms, us and ns in CEL, and more than "
    "that here. Write 24h for 1d"
)
NUMBER_AS_DURATION = (
    "duration() reads a text with a unit in CEL, and a number of seconds here. "
    "Write duration(string(x) + 's') for a whole number x"
)
LONG_DURATION = (
    "a duration in CEL has at most 292 years, which are 2562047h, and here it can have more. "
    "Count with a number of hours or days instead"
)


def text_as_list(macro: str) -> str:
    return (
        f"a text isn't a list in CEL, and {macro}() goes through its letters here. "
        "Write x.contains('a') or x.matches('[a-z]') to look into a text x"
    )


def later_error(expr: str, reason: str) -> str:
    """The warning for *expr*, which still works."""
    return f"the expression {expr!r} relies on something that will be an error in a later release: {reason}."


def changed_text(expr: str) -> str:
    """The warning for *expr*, which an earlier release may have answered
    in another way."""
    return (
        f"the expression {expr!r} compares with 'True' or 'False': string() gives 'true' and "
        "'false' now, as CEL does, and no longer 'True' and 'False'. Compare with 'true' or "
        "'false', or use the value itself."
    )


#: The step, the expression, and which of the two warnings.
_Warning = tuple[str, str, Callable[..., str]]


@dataclass
class _Said:
    lock: threading.Lock = field(default_factory=threading.Lock)
    warnings: set[_Warning] = field(default_factory=set)


_said: ContextVar[_Said | None] = ContextVar("cel_warnings_said", default=None)


@contextmanager
def cel_warnings_of_a_run() -> Iterator[None]:
    """Around a run, which says of an expression only once that it will be an
    error, and once that it has changed, in all of its threads and however often
    it is evaluated."""
    token = _said.set(_Said())
    try:
        yield
    finally:
        _said.reset(token)


def _was_said(warning: _Warning) -> bool:
    said = _said.get()
    return said is not None and warning in said.warnings


def _say(warning: _Warning, *reason: str) -> None:
    said = _said.get()
    if said is not None:
        with said.lock:
            if warning in said.warnings:
                return
            said.warnings.add(warning)
    where, expr, sentence = warning
    logger.warning("%s%s", f"{where}: " if where else "", sentence(expr, *reason))


def _outcome(
    compiled: _Compiled, bindings: dict[str, Any], marks: _Marks, old: _OldWays
) -> Any:
    """What *compiled* gives, or the exception that it raises."""
    evaluator = _StateEvaluator(compiled.runner.ast, compiled.runner.new_activation(), marks)
    token = _old_ways.set(old)
    try:
        return evaluator.evaluate(bindings)
    except Exception as exc:
        return exc
    finally:
        _old_ways.reset(token)


def _shown(outcome: Any) -> str:
    """*outcome* as a text, to compare it with another one."""
    return _error_text(outcome) if isinstance(outcome, CELEvalError) else repr(outcome)


def _evaluate(
    expr: str,
    compiled: _Compiled,
    bindings: dict[str, Any],
    marks: _Marks,
    *,
    where: str | None,
) -> Any:
    """The CEL value of *compiled*. Raises what the evaluation raises.

    An expression that a later release answers in another way, because it does
    what CEL doesn't have, gets a warning that begins with *where*; none if that
    is ``None``. What doesn't change the result, such as the side of an ``||``
    that doesn't decide, is no reason for one.

    So does one that an earlier release answered in another way, because it
    compares the text of true or false with Python's. It is looked at for both of
    them: ``string(x) == 'False'`` is wrong while *x* is true, too, and what
    compares with ``'true'`` as well as with ``'True'`` is right.
    """
    old = _OldWays()
    outcome = _outcome(compiled, bindings, marks, old)
    works = not isinstance(outcome, Exception) or isinstance(outcome, _UnsetRead)
    warning: _Warning
    if old.reasons and works and where is not None:
        warning = (where, expr, later_error)
        if not _was_said(warning):
            later = _outcome(compiled, bindings, marks, _OldWays(refuse=True))
            if _shown(later) != _shown(outcome):
                _say(warning, later.reason if isinstance(later, _Refused) else old.reasons[0])
    if old.met_python_text and where is not None:
        warning = (where, expr, changed_text)
        if not _was_said(warning) and any(
            _shown(_outcome(compiled, bindings, marks, _OldWays(flipped=flipped)))
            != _shown(
                _outcome(compiled, bindings, marks, _OldWays(flipped=flipped, python_texts=True))
            )
            for flipped in (False, True)
        ):
            _say(warning)
    if isinstance(outcome, Exception):
        raise outcome
    return outcome


def _evaluate_in_state(
    expr: str, ctx: dict[str, Any], *, strict: bool, unset_outcome: str, where: str
) -> Any:
    """*expr*'s CEL result with *ctx* bound as ``state``: what
    :func:`evaluate_cel` and :func:`evaluate_cel_value` share.

    Returns the :class:`_UnsetRead` it caught, after a warning that names
    its path and ends with *unset_outcome* (what the caller gives
    instead), when an unguarded ``state.`` path the expression reads is
    unset, unless *strict*. Raises :class:`CelEvaluationError` on an
    empty, over-long, unparseable or failing expression, and on an unset
    path when *strict*.
    """
    if not expr or not expr.strip():
        raise CelEvaluationError(
            "CEL expression is empty; nothing to evaluate.", expression=expr
        )

    if len(expr) > _MAX_EXPR_LENGTH:
        raise CelEvaluationError(
            f"CEL expression too long ({len(expr)} chars, max "
            f"{_MAX_EXPR_LENGTH}).",
            expression=expr,
        )

    try:
        compiled = _compile(expr)
    except CelError as exc:
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {exc}", expression=expr
        ) from exc

    marks = {
        **_mark_unset(compiled.occurrences, ctx),
        **_marks_of_null_questions(compiled.null_questions, {"state": ctx}),
    }
    try:
        result = _evaluate(expr, compiled, {"state": compiled.context(ctx)}, marks, where=where)
    except _UnsetRead as exc:
        if strict:
            raise CelEvaluationError(
                f"CEL expression {expr!r} reads unset state path "
                f"{exc.path!r} and is marked strict.",
                expression=expr,
            ) from exc
        logger.warning(
            "CEL expression %r reads unset state path %r; %s",
            expr,
            exc.path,
            unset_outcome,
        )
        return exc
    except CELEvalError as exc:
        text = _error_text(exc)
        logger.error("CEL evaluation failed for expr %r: %s", expr, text)
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {text}", expression=expr
        ) from exc
    except Exception as exc:
        logger.error("CEL evaluation failed for expr %r: %s", expr, exc)
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {exc}", expression=expr
        ) from exc
    return result


def evaluate_cel(
    expr: str, ctx: dict[str, Any], *, strict: bool = False, where: str = ""
) -> bool:
    """Evaluate a CEL expression against *ctx* and return a bool.

    *ctx* is exposed as ``state`` inside the expression, converted to CEL
    types. Nothing else is in scope: there is no way to reach a Python
    object's attributes, module or class from an expression.

    Raises :class:`CelEvaluationError` on an empty, over-long,
    unparseable or failing expression. Callers that want a branch instead
    of a failure must catch it explicitly; see the ``on_error`` handling
    in ``core.conditional`` / ``core.loop``.

    Returns ``False`` — with a warning naming the path — when an
    unguarded ``state.`` path the expression reads is unset. Pass
    ``strict=True`` to raise :class:`CelEvaluationError` for that case
    instead. See the module docstring: absent state is data, not a defect,
    unless the author says otherwise.

    *where* names the step, for a warning (:func:`_evaluate`).
    """
    result = _evaluate_in_state(
        expr, ctx, strict=strict, unset_outcome="condition is false", where=where
    )
    return False if isinstance(result, _UnsetRead) else bool(result)


def unset_path(expr: str, ctx: dict[str, Any], *, strict: bool = False) -> str | None:
    """Which path, if any, the unset-path rule named for *expr* against *ctx*.

    Not a public evaluator entry point -- it exists so the CEL golden
    corpus can pin, across both engines, which path the rule names, not
    only the resulting bool :func:`evaluate_cel` gives. Returns ``None``
    when the rule didn't fire (an ordinary result, or *strict* raised).
    """
    result = _evaluate_in_state(
        expr, ctx, strict=strict, unset_outcome="condition is false", where=""
    )
    return result.path if isinstance(result, _UnsetRead) else None


def evaluate_cel_value(
    expr: str, ctx: dict[str, Any], *, strict: bool = False, where: str = ""
) -> Any:
    """Evaluate a CEL expression against *ctx* and return its result as JSON.

    The ``cel`` tool's evaluator: the same binding (``state``), the same
    absent-state rule and the same ``strict`` switch as :func:`evaluate_cel`,
    but the result is the expression's value converted to JSON
    (:func:`cel_to_json`) rather than a bool. An unguarded ``state.`` path
    that is unset makes the result ``None``, with a warning naming the path,
    unless *strict*.

    Raises :class:`CelEvaluationError` for every case :func:`evaluate_cel`
    raises on, for a result JSON cannot carry, and for one with a number of
    *ctx* that CEL has rounded.
    """
    result = _evaluate_in_state(
        expr, ctx, strict=strict, unset_outcome="value is null", where=where
    )
    if isinstance(result, _UnsetRead):
        return None
    try:
        _refuse_rounded(result, _compile(expr).read_of(ctx))
    except ValueError as exc:
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {exc}", expression=expr
        ) from exc
    try:
        return cel_to_json(result)
    except ValueError as exc:
        raise CelEvaluationError(
            f"CEL expression {expr!r} has no JSON value: {exc}", expression=expr
        ) from exc


def evaluate_cel_expect(
    expr: str,
    *,
    value: Any,
    meta: Mapping[str, Any],
    state: Mapping[str, Any],
    where: str = "",
) -> bool:
    """Evaluate a tool/use ``expect:`` CEL expression and return a bool.

    Three root bindings, not one: ``value`` and ``meta`` are this effect's
    own result (``has(value.prompt_id)``), and ``state`` is the full run
    state exactly as :func:`evaluate_cel` binds it — unlike every other CEL
    site in the framework, which only ever binds ``state``. There is no
    absent-path-is-false convention here (that rule exists so a branch
    doesn't need a ``has()`` guard for every optional field; `expect` is a
    single check, not a branch): a path that doesn't resolve —
    ``value.prompt_id`` on a value with no such key — raises
    :class:`CelEvaluationError` the same as any other evaluation failure,
    which the caller (``core.tool``/``core.use``) treats the same as a
    false expectation. Only ``value.prompt_id == null`` is answered.
    """
    if not expr or not expr.strip():
        raise CelEvaluationError(
            "CEL expression is empty; nothing to evaluate.", expression=expr
        )
    if len(expr) > _MAX_EXPR_LENGTH:
        raise CelEvaluationError(
            f"CEL expression too long ({len(expr)} chars, max "
            f"{_MAX_EXPR_LENGTH}).",
            expression=expr,
        )
    try:
        compiled = _compile(expr)
    except CelError as exc:
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {exc}", expression=expr
        ) from exc
    bindings = {
        "value": _to_cel(value),
        "meta": _to_cel(dict(meta)),
        "state": _to_cel(state),
    }
    marks = _marks_of_null_questions(
        compiled.null_questions, {"value": value, "meta": meta, "state": state}
    )
    try:
        result = _evaluate(expr, compiled, bindings, marks, where=where)
    except CELEvalError as exc:
        text = _error_text(exc)
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {text}", expression=expr
        ) from exc
    except Exception as exc:
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {exc}", expression=expr
        ) from exc
    return bool(result)


def evaluate_cel_names(expr: str, names: Mapping[str, Any], *, where: str | None = None) -> Any:
    """*expr*'s result as JSON, with each of *names* bound by itself instead
    of the state: a field's ``when`` in a form reads the answers before it.

    Raises :class:`CelEvaluationError` for every failure, and logs none: the
    caller has its own words for it. A form is evaluated with every key that
    somebody types, so what will be an error is only said with a *where*.
    """
    try:
        compiled = _compile(expr)
        bindings = {name: _to_cel(value) for name, value in names.items()}
        marks = _marks_of_null_questions(compiled.null_questions, names)
        result = _evaluate(expr, compiled, bindings, marks, where=where)
        _refuse_rounded(result, names)
        return cel_to_json(result)
    except Exception as exc:
        raise CelEvaluationError(
            f"CEL evaluation failed for {expr!r}: {exc}", expression=expr
        ) from exc


def validate_cel_syntax(
    expr: str,
    *,
    effect_path: str,
    effect_name: str | None = None,
    label: str = "CEL expression",
) -> None:
    """Compile-time check for a single ``mode: cel`` expression.

    "Parses" means the CEL parser accepts it — the same parse the
    evaluator performs, so whatever compile time accepts, runtime can
    read.

    Raises :class:`CelValidationError` naming the effect and the
    expression. Never evaluates anything — no state is available at
    compile time, so an expression that parses may still fail at run
    time (loudly, via :class:`CelEvaluationError`).
    """
    where = f"{label} at '{effect_path}'"
    if effect_name:
        where = f"{where} (effect '{effect_name}')"

    if not expr or not expr.strip():
        raise CelValidationError(
            Finding(f"{where}: expression is empty.", "cel-syntax", None),
            expression=expr,
        )

    if len(expr) > _MAX_EXPR_LENGTH:
        raise CelValidationError(
            Finding(
                f"{where}: expression is too long ({len(expr)} chars, max "
                f"{_MAX_EXPR_LENGTH}).",
                "cel-syntax",
                None,
            ),
            expression=expr,
        )

    try:
        _compile(expr)
    except CelError as exc:
        if exc.too_deeply_nested:
            raise CelValidationError(
                Finding(
                    f"{where}: expression is nested too deeply "
                    f"(limit {MAX_CEL_NESTING_DEPTH})",
                    "cel-syntax",
                    None,
                ),
                expression=expr,
            ) from exc
        raise CelValidationError(
            Finding(
                f"{where}: expression does not parse ({exc}). Expression: {expr!r}",
                "cel-syntax",
                None,
            ),
            expression=expr,
        ) from exc


def state_paths(expr: str) -> tuple[str, ...]:
    """Every dotted ``state.`` path *expr* reads, taken from the parse tree.

    Includes paths that appear as ``has()`` arguments — a guard is still a
    reference, and the ``state.<namespace>`` grammar applies to it. A
    quoted ``'state.x.y'`` is a string literal, not a path, and does not
    appear here.

    Raises :class:`CelValidationError` if *expr* does not parse.
    """
    return tuple(path for path, _guarded in _compile(expr).paths)


@dataclass(frozen=True)
class ConditionPaths:
    """:func:`condition_paths`'s own result — ``electricity-cel``'s
    ``ConditionPaths`` struct, ported."""

    #: Every ``state.``-rooted path *expr* reads, raw and unfiltered —
    #: :func:`state_paths`'s own shape, guarded or not.
    paths: tuple[str, ...]
    #: Whether *expr* also reads ``state`` as a whole value (``size(state)``,
    #: say) — when ``True``, no projection by *paths* could narrow what the
    #: expression might read.
    reads_whole_state: bool


def condition_paths(expr: str) -> ConditionPaths:
    """Every ``state.``-rooted path *expr* reads, plus whether it also
    reads ``state`` as a whole value — everything an ``if``/``while``
    condition's own ``--events`` ``decision`` line (#628) needs to
    report what a CEL condition read, before :func:`evaluate_cel` ever
    runs it. :func:`state_paths` returns less (``reads_whole_state`` is
    dropped) and exists for a different caller (``core.state_ns``'s own
    grammar check).

    Raises :class:`CelValidationError` if *expr* does not parse.
    """
    compiled = _compile(expr)
    return ConditionPaths(
        paths=tuple(path for path, _guarded in compiled.paths),
        reads_whole_state=compiled.reads_whole_state,
    )


def decision_inputs(expr: str, ctx: Mapping[str, Any]) -> tuple[dict[str, Any], list[str]]:
    """The ``values``/``unset`` a CEL condition's own ``decision`` line
    (#628) records: every path :func:`condition_paths` returns, in order,
    split into what *ctx* (the ``state`` binding :func:`evaluate_cel`
    itself takes) has a value for and what it doesn't — a value of
    ``None`` counts as unset, the same absent-reads-empty rule this
    module's own evaluation already applies. A path that *expr* only
    compares with ``null`` is ``None`` in the values instead: that is what the
    comparison has read. A duplicate path (the same
    ``state.`` read occurring twice in *expr*) is reported once, at its
    first occurrence. An expression that reads ``state`` as a whole
    (:attr:`ConditionPaths.reads_whole_state`) records ``{"state": ctx}``
    instead, with nothing unset — no projection could narrow it.

    Raises :class:`CelValidationError` if *expr* does not parse, the same
    as :func:`condition_paths`.

    Every value kept is :func:`copy.deepcopy`'d out of *ctx* first: a
    ``decision`` line's own writer serializes this later, on its own
    schedule, and *ctx* is the live run state -- a concurrent branch
    could still be mutating the very dict or list a whole-node read
    (``has(state.x)``) captured a reference to.
    """
    compiled = _compile(expr)
    if compiled.reads_whole_state:
        return {"state": copy.deepcopy(ctx)}, []
    read_as_null = {
        id(node)
        for asked in compiled.null_questions
        if _is_not_there(asked.path, {"state": ctx})
        for node in asked.reads
    }
    not_only_null = {
        path for node, path in compiled.reads if id(node) not in read_as_null
    }
    values: dict[str, Any] = {}
    unset: list[str] = []
    seen: set[str] = set()
    for path, _guarded in compiled.paths:
        if path in seen:
            continue
        seen.add(path)
        current: Any = ctx
        resolved = True
        for part in path.split(".")[1:]:
            if isinstance(current, Mapping) and part in current:
                current = current[part]
            else:
                resolved = False
                break
        if resolved and current is not None:
            values[path] = copy.deepcopy(current)
        elif path not in not_only_null:
            values[path] = None
        else:
            unset.append(path)
    return values, unset


def free_identifiers(expr: str) -> tuple[str, ...]:
    """Every free identifier *expr* reads, in source order.

    A macro variable — the exactly-two-argument form of ``all``,
    ``exists``, ``exists_one``, ``map`` and ``filter`` — is bound only in
    the macro's own body (its last argument), not in its target or in any
    other argument. Nested macros accumulate: an inner variable shadows a
    same-named outer one. Nothing else binds a name — not cel-python's
    ``reduce``, not a three-argument ``map``, not a call to a method named
    ``existsOne`` (an ordinary, undeclared method, not a macro).

    A property name after ``.`` and a function or method name are never
    identifiers here; a message-construction type name (``Msg{f: 1}``) is,
    because it is read the same way any other bare name is.

    Raises :class:`CelValidationError` if *expr* does not parse, or is
    over :data:`MAX_CEL_NESTING_DEPTH`.
    """
    out: list[str] = []
    try:
        _walk_free_identifiers(_compile(expr).runner.ast, frozenset(), out)
    except RecursionError:
        # Unreachable: _compile already proved this tree is within
        # MAX_CEL_NESTING_DEPTH, and this walk is a plain recursive pass
        # over the same, already-depth-bounded tree -- kept only as a
        # last-resort guard.
        raise _too_deeply_nested_error(expr) from None
    return tuple(out)


#: The macros that go through a list or a map: with exactly two arguments, whose
#: first names the variable bound in the second.
LIST_MACROS = frozenset({"all", "exists", "exists_one", "filter", "map"})


def _walk_free_identifiers(
    node: Any, bound: frozenset[str], out: list[str]
) -> None:
    if not isinstance(node, lark.Tree):
        return
    data = str(node.data)
    if data == "ident":
        name = str(node.children[0])
        if name not in bound:
            out.append(name)
        return
    if data == "dot_ident":
        # `.unit` (a leading-dot identifier, CEL's absolute-scope form)
        # is a bare name the same as `unit` is -- and never exempt as a
        # macro variable, since the leading dot explicitly asks CEL to
        # skip local scoping and resolve against the root package,
        # bypassing any macro binding that would otherwise shadow it.
        out.append(str(node.children[0]))
        return
    if data == "member_dot_arg":
        member_tree = node.children[0]
        method_name = str(node.children[1])
        exprlist = node.children[2] if len(node.children) > 2 else None
        _walk_free_identifiers(member_tree, bound, out)
        args = list(exprlist.children) if exprlist is not None else []
        if method_name in LIST_MACROS and len(args) == 2:
            var_idents = list(args[0].find_data("ident"))
            if var_idents:
                bound = bound | {str(var_idents[0].children[0])}
            _walk_free_identifiers(args[1], bound, out)
            return
        for arg in args:
            _walk_free_identifiers(arg, bound, out)
        return
    for child in node.children:
        _walk_free_identifiers(child, bound, out)


# ---------------------------------------------------------------------------
# Compilation and caching
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class _NullQuestion:
    """One side of an ``==`` or ``!=`` whose other side is the word ``null``:
    a path, such as ``state.a.b``, ``state.a['b']`` or ``(state.a).b``."""

    #: What the evaluator visits for the path.
    node: lark.Tree
    #: The names at its beginning, up to the first ``[``.
    path: tuple[str, ...]
    #: Every selection and index in it, from the last one to the first.
    reads: tuple[lark.Tree, ...]


@dataclass(frozen=True)
class _Compiled:
    """A parsed expression plus the state paths its parse tree reads."""

    runner: celpy.Runner
    #: ``(dotted path, guarded by has())`` for every ``state.`` read.
    paths: tuple[tuple[str, bool], ...]
    #: ``(member_dot node, dotted path)`` for every unguarded ``state.``
    #: read occurrence — every occurrence counts, even one whose path also
    #: appears, elsewhere, as a ``has()`` argument.
    occurrences: tuple[tuple[Any, str], ...]
    #: Every read of :attr:`paths`, guarded or not, with its ``member_dot`` node.
    reads: tuple[tuple[Any, str], ...]
    null_questions: tuple[_NullQuestion, ...]
    #: True when the expression names ``state`` other than as the root of a
    #: dotted read (``size(state)``), so :func:`_project` cannot narrow it.
    reads_whole_state: bool

    def context(self, ctx: Mapping[str, Any]) -> Any:
        """*ctx* as CEL values, narrowed to what this expression reads.

        Converting a whole run's state costs time proportional to the state,
        not to the expression, and a condition typically reads two or three
        paths out of a store holding every effect's output.
        """
        return _to_cel(self.read_of(ctx))

    def read_of(self, ctx: Mapping[str, Any]) -> Mapping[str, Any]:
        """What this expression reads of *ctx*."""
        if self.reads_whole_state:
            return ctx
        return _project(ctx, [path for path, _ in self.paths])


def _project(ctx: Mapping[str, Any], paths: Sequence[str]) -> dict[str, Any]:
    """A minimal mapping carrying just *paths* out of *ctx*.

    Interior mappings are rebuilt rather than shared, so nothing here can
    write back into the caller's state; leaf values are referenced as-is.
    Shortest paths are placed first, so a whole subtree taken by
    ``state.a`` is never re-entered and partially overwritten by
    ``state.a.b``.
    """
    root: dict[str, Any] = {}
    for path in sorted(set(paths), key=lambda p: (p.count("."), p)):
        source: Any = ctx
        target = root
        segments = path.split(".")[1:]
        for index, part in enumerate(segments):
            if not isinstance(source, Mapping) or part not in source:
                break
            value = source[part]
            placed = target.get(part, _ABSENT)
            if placed is value:
                break  # a shorter path already took this subtree whole
            if index == len(segments) - 1:
                target[part] = value
                break
            if not isinstance(placed, dict):
                target[part] = {}
            target = target[part]
            source = value
    return root


#: Sentinel for "no value placed yet" — ``None`` is a legitimate value.
_ABSENT = object()


#: CEL's numeric family. ``BoolType`` subclasses ``int`` in celpy, so it
#: has to be excluded explicitly — ``1 == true`` is precisely the case
#: heterogeneous equality has to get right.
_NUMERIC = (celtypes.IntType, celtypes.UintType, celtypes.DoubleType)


def _numeric(value: Any) -> bool:
    return isinstance(value, _NUMERIC) and not isinstance(value, celtypes.BoolType)


_TEXTS_OF_PYTHON = ("True", "False")


def _look_for_python_text(one: Any, other: Any) -> None:
    """Notes that one of two compared values is ``string()``'s text of true or
    false, and the other one Python's."""
    for text, met in ((one, other), (other, one)):
        if _is_text_of_bool(text) and isinstance(met, str) and met in _TEXTS_OF_PYTHON:
            old = _old_ways.get()
            if old is not None:
                old.met_python_text = True


def _in(item: Any, container: Any) -> Any:
    """``in``, which compares *item* with each value of a list or key of a map."""
    may_meet = isinstance(item, str) and (item in _TEXTS_OF_PYTHON or _is_text_of_bool(item))
    if may_meet and isinstance(container, (list, Mapping)):
        for each in container:
            _look_for_python_text(item, each)
    result = base_functions["_in_"](item, container)
    if isinstance(result, CELEvalError) and _numeric(item) and isinstance(container, (list, Mapping)):
        # cel-python compares a number only with those of its own kind.
        others = [each for each in container if not _of_two_kinds(item, each)]
        if len(others) < len(container):
            if any(_spec_eq(item, each) for each in container if _of_two_kinds(item, each)):
                return celtypes.BoolType(True)
            return base_functions["_in_"](item, celtypes.ListType(others))
    return result


def _of_two_kinds(one: Any, other: Any) -> bool:
    """Whether they are two numbers, and not both ``int``, ``uint`` or ``double``."""
    kinds = {_number_kind(one), _number_kind(other)}
    return len(kinds) == 2 and None not in kinds


def _comparison(name: str, op: Callable[[Any, Any], bool]) -> Callable[[Any, Any], Any]:
    """The operator *name*, which cel-python has for an ``int`` on the left only with
    another ``int``. Python compares numbers of two kinds as they are on the number
    line, without making a double of the whole one (#1263)."""

    def wrapped(left: Any, right: Any) -> Any:
        if _of_two_kinds(left, right):
            return celtypes.BoolType(op(_of_python(left), _of_python(right)))
        return base_functions[name](left, right)

    return wrapped


def _smaller_first(left: Any, right: Any) -> int:
    return -1 if _FUNCTIONS["_<_"](left, right) else 0


def _of_python(number: Any) -> int | float:
    return float(number) if isinstance(number, float) else int(number)


def _spec_eq(left: Any, right: Any) -> Any:
    """``==`` per the CEL spec: cross-numeric compares, other cross-type is false."""
    _look_for_python_text(left, right)
    if isinstance(left, CELEvalError) or isinstance(right, CELEvalError):
        return _BASE_EQ(left, right)
    try:
        return _BASE_EQ(left, right)
    except TypeError:
        if _numeric(left) and _numeric(right):
            return celtypes.BoolType(float(left) == float(right))
        return celtypes.BoolType(False)


def _spec_ne(left: Any, right: Any) -> Any:
    """``!=`` per the CEL spec — the negation of :func:`_spec_eq`."""
    _look_for_python_text(left, right)
    if isinstance(left, CELEvalError) or isinstance(right, CELEvalError):
        return _BASE_NE(left, right)
    try:
        return _BASE_NE(left, right)
    except TypeError:
        if _numeric(left) and _numeric(right):
            return celtypes.BoolType(float(left) != float(right))
        return celtypes.BoolType(True)


_BASE_EQ = base_functions["_==_"]
_BASE_NE = base_functions["_!=_"]


def _propagate_first_error(op: Any) -> Any:
    """Wrap a binary operator so a ``CELEvalError`` operand wins outright.

    Without this, ``err + 1`` or ``l[err]`` would reach the real operator,
    which raises a Python ``TypeError`` the tree-level handler turns into
    a generic "no such overload" error — discarding whichever error
    (``_UnsetRead`` or any other) was actually in play. The left operand
    is checked first, matching left-to-right evaluation order.
    """

    def wrapped(left: Any, right: Any) -> Any:
        if isinstance(left, CELEvalError):
            return left
        if isinstance(right, CELEvalError):
            return right
        return op(left, right)

    return wrapped


#: ``true`` and ``false``. Some of cel-python's operators give Python's own.
_BOOL = (celtypes.BoolType, bool)


#: CEL's own type for each that Python's operators give, such as ``float`` for
#: the sum of two doubles. Nothing in CEL is equal to that, or of its type.
_OF_PYTHON: dict[type, Callable[[Any], Any]] = {
    bytes: celtypes.BytesType,
    datetime.timedelta: celtypes.DurationType,
    float: celtypes.DoubleType,
    list: celtypes.ListType,
    str: celtypes.StringType,
}


def _arithmetic(symbol: str, op: Callable[[Any, Any], Any]) -> Callable[[Any, Any], Any]:
    """*op*, which cel-python lets count with more than CEL does."""

    def wrapped(left: Any, right: Any) -> Any:
        kinds = {_number_kind(left), _number_kind(right)}
        if symbol in ("/", "%") and "double" in kinds and kinds & {"int", "uint"}:
            # cel-python drops what is behind the point.
            raise TypeError("a whole and a decimal number")
        result = op(left, right)
        result = _OF_PYTHON.get(type(result), lambda same: same)(result)
        reason = _why_not_in_cel(symbol, left, right)
        return result if reason is None else _old_way(reason) or result

    return _propagate_first_error(wrapped)


def _number_kind(value: Any) -> str | None:
    if isinstance(value, _BOOL):
        return None
    if isinstance(value, celtypes.UintType):
        return "uint"
    if isinstance(value, int):
        return "int"
    return "double" if isinstance(value, float) else None


def _why_not_in_cel(symbol: str, left: Any, right: Any) -> str | None:
    """Why CEL has no answer to ``left symbol right``, which works here."""
    both = (left, right)
    if any(isinstance(value, _BOOL) for value in both):
        return COUNTS_WITH_BOOL
    if symbol == "%" and isinstance(left, (str, bytes)):
        return FILLS_IN_TEXT
    if symbol in ("*", "/", "%") and any(isinstance(v, datetime.timedelta) for v in both):
        return COUNTS_WITH_DURATION
    kinds = {_number_kind(value) for value in both}
    if len(kinds) == 2 and None not in kinds:
        return COUNTS_WITH_DOUBLE if "double" in kinds else COUNTS_WITH_UINT
    return None


def _divide(left: Any, right: Any) -> Any:
    """``/``, which cel-python makes endless for everything divided by ``0.0``."""
    if not isinstance(right, float) or right != 0.0 or isinstance(left, _BOOL):
        return left / right
    if not isinstance(left, float):
        raise TypeError("no number")
    if left == 0.0 or math.isnan(left):
        return math.nan
    return math.copysign(math.inf, left) * math.copysign(1.0, right)


def _negate(value: Any) -> Any:
    if isinstance(value, CELEvalError):
        return value
    result = base_functions["-_"](value)
    if isinstance(value, datetime.timedelta):
        return _old_way(MINUS_DURATION) or celtypes.DurationType(result)
    return result


#: The functions of CEL that make another value of one value.
OF_ONE_VALUE = frozenset(
    {"bool", "bytes", "double", "duration", "int", "string", "timestamp", "type", "uint"}
)


def _of_one_value(name: str, convert: Callable[..., Any]) -> Callable[..., Any]:
    """The function *name* of CEL. In cel-python some of them take more than one value."""

    def wrapped(source: Any, *others: Any) -> Any:
        try:
            result = convert(source, *others)
        except ValueError as ex:
            if name not in _READS or not isinstance(source, str):
                raise
            unread = CELEvalError(_READS[name])
            unread.__cause__ = ex
            return unread
        if others and not isinstance(result, CELEvalError):
            return _old_way(more_than_one(name)) or result
        return result

    return wrapped


#: The functions of CEL that are only called as ``x.contains('a')``. cel-python
#: has ``contains(x, 'a')``, too.
ONLY_METHODS = frozenset(
    {
        "contains", "endsWith", "getDate", "getDayOfMonth", "getDayOfWeek", "getDayOfYear",
        "getFullYear", "getHours", "getMilliseconds", "getMinutes", "getMonth", "getSeconds",
        "startsWith",
    }
)


#: What each of them says of a text that it can't read.
_READS = {
    "bool": "bool() reads only a text such as 'true' or 'false'",
    "double": "double() reads only a number in a text, such as '1.5'",
    "duration": "duration() reads only numbers with a unit in a text, such as '90s' or '1h30m'",
    "int": (
        "int() reads only a whole number in a text, such as '12', "
        "from -9223372036854775808 to 9223372036854775807"
    ),
    "timestamp": (
        "timestamp() reads only a date with a time and a zone in a text, "
        "such as '2026-01-02T03:04:05Z'"
    ),
    "uint": "uint() reads only a whole number in a text, such as '12', from 0 to 18446744073709551615",
}


#: The texts that CEL reads as a number, and those that it reads as true or false.
_NUMBER_TEXTS = {
    "double": re.compile(r"[\x00-\x7f]*"),
    "int": re.compile(r"[+-]?[0-9]+"),
    "uint": re.compile(r"\+?[0-9]+"),
}
_YES_OR_NO = frozenset(
    {"1", "t", "true", "TRUE", "True", "0", "f", "false", "FALSE", "False"}
)


def _to_number(name: str, convert: Callable[..., Any]) -> Callable[..., Any]:
    """The function *name* of CEL, which cel-python lets read more than CEL does."""

    def wrapped(source: Any, *args: Any) -> Any:
        if name != "double" and isinstance(source, float) and not _fits(name, source):
            return CELEvalError(_outside_of(name, float(source)))
        number = _whole(convert, source, *args)
        reason = None
        if isinstance(source, _BOOL):
            reason = COUNTS_WITH_BOOL
        elif source is None:
            reason = null_as_value(name)
        elif isinstance(source, bytes):
            reason = bytes_as_text(name)
        elif name == "uint" and isinstance(source, datetime.datetime):
            reason = TIME_AS_UINT
        elif isinstance(source, str):
            reason = _why_no_number(name, source)
        return number if reason is None else _old_way(reason) or number

    return _of_one_value(name, wrapped)


def _whole(convert: Callable[..., Any], source: Any, *args: Any) -> Any:
    """What *convert* gives. An endless double, of which Python makes no whole
    number, is an error of the expression as every other one is."""
    try:
        return convert(source, *args)
    except OverflowError as ex:
        raise ValueError("overflow") from ex


def _fits(function: str, number: float) -> bool:
    """Whether *function*, ``int`` or ``uint``, has a whole number for *number*.
    CEL leaves out the lowest ``int``: what was rounded to it may have been lower."""
    return -(2.0**63) < number < 2.0**63 if function == "int" else -1 < number < 2.0**64


def _outside_of(function: str, number: float) -> str:
    """Why *function*, ``int`` or ``uint``, has no whole number for *number*."""
    limits = f"{_LOWEST} to {_HIGHEST}" if function == "int" else "0 to 18446744073709551615"
    return f"{function}() goes from {limits}, and {_double_text(number)} is outside of that"


def _why_no_number(function: str, text: str) -> str | None:
    """Why *function* reads no number in *text* in CEL, if it does here."""
    if has_space_or_underscore(text):
        return spaced_number(function)
    return None if _NUMBER_TEXTS[function].fullmatch(text) else digits_only(function)


def _to_bool(source: Any) -> Any:
    """``bool()``, which cel-python lets take every number for true or false."""
    value = _whole(celtypes.BoolType, source)
    reason = None
    if isinstance(source, _BOOL):
        pass
    elif source is None:
        reason = null_as_value("bool")
    elif isinstance(source, (int, float)):
        reason = NUMBER_AS_BOOL
    elif isinstance(source, bytes):
        reason = bytes_as_text("bool")
    elif source not in _YES_OR_NO:
        reason = NUMBER_TEXT_AS_BOOL
    return value if reason is None else _old_way(reason) or value


_WHOLE_TIME = re.compile(
    r"[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt ][0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?([Zz]|[+-][0-9]{2}:[0-9]{2})"
)
_EPOCH = datetime.datetime(1970, 1, 1, tzinfo=datetime.timezone.utc)


def _to_time(source: Any, *others: Any) -> Any:
    """``timestamp()``, for which cel-python takes many forms of a date, such as
    one without a time or a zone, and no seconds since 1970, which CEL has."""
    if _number_kind(source) == "int" and not others:
        try:
            return celtypes.TimestampType(_EPOCH + datetime.timedelta(seconds=int(source)))
        except OverflowError:
            return CELEvalError("a time goes from the year 1 to the year 9999")
    if not isinstance(source, str):
        return celtypes.TimestampType(source, *others)
    whole = _WHOLE_TIME.fullmatch(source)
    try:
        time = celtypes.TimestampType(source.upper() if whole else source, *others)
    except (AttributeError, OverflowError) as ex:
        # pendulum also reads 'P1D' and '2026-01-01/2026-02-01', which are no time.
        raise ValueError("not a time") from ex
    try:
        time.astimezone(datetime.timezone.utc)
    except OverflowError as ex:
        raise ValueError("before the year 1 or after the year 9999") from ex
    return time if whole else _old_way(NOT_A_WHOLE_TIME) or time


_DURATION_IN_UNITS = re.compile(r"[+-]?(([0-9]+\.?[0-9]*|\.[0-9]+)(h|m|s|ms|us|ns))+")
#: CEL has an ``int`` of nanoseconds for a duration.
_LONGEST_DURATION = datetime.timedelta(microseconds=2**63 // 1000 + 1)


def _to_duration(source: Any, *others: Any) -> Any:
    """``duration()``, for which cel-python takes days and numbers, too, and no ``0``."""
    if isinstance(source, str) and source in ("0", "-0"):
        return celtypes.DurationType(0)
    duration = celtypes.DurationType(source, *others)
    reason = None
    if isinstance(source, int):
        reason = NUMBER_AS_DURATION
    elif isinstance(source, str) and not _DURATION_IN_UNITS.fullmatch(source):
        reason = UNIT_OF_DURATION
    elif abs(duration) > _LONGEST_DURATION:
        reason = LONG_DURATION
    return duration if reason is None else _old_way(reason) or duration


def why_not_read(function: str, given: str | None) -> str | None:
    """Why the function *function* of CEL has no answer to the text or null
    *given*, if it works here."""
    old = _OldWays()
    token = _old_ways.set(old)
    try:
        _FUNCTIONS[f"@{function}"](None if given is None else celtypes.StringType(given))
    except (TypeError, ValueError):
        return None  # It doesn't.
    finally:
        _old_ways.reset(token)
    return old.reasons[0] if old.reasons else None


def _contains(container: Any, item: Any) -> Any:
    """``contains()``, which cel-python has for a list and a map, too."""
    result = base_functions["contains"](container, item)
    if isinstance(result, CELEvalError) or isinstance(container, (str, bytes)):
        return result
    return _old_way(LIST_CONTAINS) or result


def _same(name: str, convert: Callable[..., Any]) -> Callable[..., Any]:
    """The function *name*, which CEL has only as a type."""

    def wrapped(*given: Any) -> Any:
        result = convert(*given)
        return _old_way(no_conversion(name)) or result

    return wrapped


_QUIET = re2.Options()
#: Or RE2 writes what is wrong with a pattern to stderr by itself.
_QUIET.log_errors = False


def _matches(text: Any, pattern: Any) -> Any:
    try:
        return celtypes.BoolType(re2.compile(pattern, _QUIET).search(text) is not None)
    except re2.error as ex:
        said = ex.args[0] if ex.args else ""
        # What is wrong, and after a colon where: "missing ): (foo".
        reason = (said.decode() if isinstance(said, bytes) else str(said)).split(": ")[0]
        return CELEvalError(f"matches() can't read the pattern {str(pattern)!r}: {reason}")


def _called(name: lark.Token) -> lark.Token:
    """The name in :data:`_FUNCTIONS` of the function that an expression calls *name*."""
    own = f"@{name.value}"
    return name.update(value=own) if own in _FUNCTIONS else name


def has_space_or_underscore(text: str) -> bool:
    return "_" in text or text != text.strip()


def _to_text(source: Any, *args: Any) -> Any:
    """``string()``: of true, false, numbers and times as CEL writes them. Python
    has a text for everything, such as ``None``, and CEL hasn't."""
    if _is_text_of_bool(source):
        return source
    if isinstance(source, _BOOL):
        return _text_of_bool(bool(source))
    if isinstance(source, float):
        return celtypes.StringType(_double_text(float(source)))
    if isinstance(source, datetime.datetime):
        return celtypes.StringType(_iso_timestamp(source))
    if isinstance(source, datetime.timedelta):
        return celtypes.StringType(_duration_text(source))
    if source is None or isinstance(source, celtypes.NullType):
        return CELEvalError(
            "string() has no text for null. Write (x == null ? '' : string(x)) for an x "
            "that can be null"
        )
    if isinstance(source, (list, tuple, Mapping)):
        kind = "map" if isinstance(source, Mapping) else "list"
        return CELEvalError(
            f"string() has no text for a {kind}. Use size() for how many it has, "
            f"or a template for the text of the whole {kind}"
        )
    if isinstance(source, type):
        return CELEvalError(
            "string() has no text for a type. Compare it with another one, such as "
            "type(x) == int"
        )
    return celtypes.StringType(source, *args)


def _text_of_bool(value: bool) -> celtypes.StringType:
    old = _old_ways.get() or _OldWays()
    python_text = str(value != old.flipped)
    text = celtypes.StringType(python_text if old.python_texts else python_text.lower())
    # Not a class of its own, which `type(string(x)) == string` would see.
    vars(text)["of_bool"] = True
    return text


def _is_text_of_bool(value: Any) -> bool:
    return isinstance(value, celtypes.StringType) and "of_bool" in vars(value)


def _double_text(number: float) -> str:
    """*number* with the fewest digits that give it back, as electricity writes
    it: never with an exponent, and a whole one without a point. Where two such
    texts are equally near, Python takes the even one and Rust the larger."""
    if math.isnan(number):
        return "NaN"
    if math.isinf(number):
        return "inf" if number > 0 else "-inf"
    shortest = Decimal(repr(number))
    larger = Decimal(number).quantize(shortest, rounding=ROUND_HALF_UP)
    return format(larger if float(larger) == number else shortest, "f").removesuffix(".0")


#: CEL's heterogeneous equality (cel-spec #103): comparing values of
#: different runtime types yields false rather than an error, while
#: int/uint/double are one numeric family and do compare. celpy raises a
#: no-such-overload error for both cases, so the two operators are
#: overridden here rather than left to surface as evaluation failures.
#:
#: ``_+_``/``_-_``/``_*_``/``_/_``/``_%_``/``_[_]`` are overridden so a
#: ``CELEvalError`` operand (an unset read, or any other) is the result
#: outright, rather than becoming celpy's own "no such overload" error.
#:
#: ``<``, ``<=``, ``>``, ``>=`` and ``in`` take numbers of two kinds, which celpy
#: has only for a ``double`` or a ``uint`` on the left, and not for ``in`` (#1263).
#:
#: The arithmetic and the conversions to numbers and texts are CEL's, and not
#: Python's (#1232, #1237).
#: Their names have an ``@`` because ``int`` by itself is a type, which
#: ``type(x) == int`` compares with (:func:`_called`).
_FUNCTIONS: dict[str, Any] = {
    "_==_": _spec_eq,
    "_!=_": _spec_ne,
    "_in_": _in,
    "_<_": _comparison("_<_", operator.lt),
    "_<=_": _comparison("_<=_", operator.le),
    "_>_": _comparison("_>_", operator.gt),
    "_>=_": _comparison("_>=_", operator.ge),
    "-_": _negate,
    "_+_": _arithmetic("+", operator.add),
    "_-_": _arithmetic("-", operator.sub),
    "_*_": _arithmetic("*", operator.mul),
    "_/_": _arithmetic("/", _divide),
    "_%_": _arithmetic("%", operator.mod),
    "_[_]": _propagate_first_error(operator.getitem),
    "@bool": _of_one_value("bool", _to_bool),
    "@bytes": _of_one_value("bytes", celtypes.BytesType),
    "@double": _to_number("double", celtypes.DoubleType),
    "@duration": _of_one_value("duration", _to_duration),
    "@int": _to_number("int", celtypes.IntType),
    "@string": _of_one_value("string", _to_text),
    "@list": _same("list", celtypes.ListType),
    "@map": _same("map", celtypes.MapType),
    "contains": _contains,
    "matches": _matches,
    "@timestamp": _of_one_value("timestamp", _to_time),
    "@uint": _to_number("uint", celtypes.UintType),
}

_ENV = celpy.Environment()

#: ``celpy.Environment`` wraps a lark parser; parsing is not documented as
#: thread-safe and the cache is shared, so both live under one lock.
_LOCK = threading.Lock()
_CACHE: dict[str, _Compiled] = {}

#: One explicit limit on a CEL expression's nesting depth, checked once
#: per expression right after it parses -- the same number electricity's
#: own compiler enforces, so the two engines reject exactly the same
#: expressions rather than each failing wherever its own recursion
#: happens to give out.
#:
#: Measured directly, with this module's own ``_compile``/``evaluate_cel``
#: copied into a throwaway venv on CPython 3.10, 3.11, 3.12 and 3.13 (the
#: pinned ``cel-python`` always raises the recursion limit to 2500 --
#: ``celpy.Environment.__init__`` -- so that is the real budget on every
#: version, not CPython's own default): for every shape in
#: :func:`_nesting_depth`'s own construct list, built as a chain of only
#: that one construct and nothing else, the tightest first-failure depth
#: across all four versions is 49 (a nested list or a nested map literal,
#: on 3.10 and 3.11, failing during evaluation rather than at parse --
#: every other shape's own floor is higher: parens/calls 55, an index
#: chain 241, a method-call chain 299, a member-access chain 411, a
#: logical or unary run 489, an else-if ternary ladder 822). 32 sits
#: well under that floor, with margin
#: for a Python version this module has not been measured against yet
#: and for however much of the budget the calling context (a `while`
#: condition inside a `use` child, say) has already spent by the time an
#: expression is compiled. ``tests/core/test_cel_eval.py`` proves every
#: shape accepted at this limit evaluates without error, and that the
#: ``RecursionError`` guards below are unreachable under it.
MAX_CEL_NESTING_DEPTH = 32

#: Grammar rules cel-python's parser recurses into themselves on the
#: left (``addition: [addition_add | addition_sub] multiplication``, and
#: identically for ``multiplication``, ``relation``, ``conditionaland``
#: and ``conditionalor``): each is a plain pass-through with exactly one
#: child when its own operator is absent, and the one real nesting
#: construct -- a binary arithmetic (``+ - * / %``), relational/equality
#: (``< <= > >= == !=``) or ``in`` link for the first three, a ``&&``/
#: ``||`` link for the last two -- with two (the left chain, recursed,
#: and the right operand). Counted the same as every other construct
#: that nests (parens, calls, literals, member/index/method links,
#: logical and unary operators, the ternary): every one of these
#: recurses in the parsed tree exactly the same way, so a long chain of
#: any of them can exhaust Python's recursion budget the same way a
#: long accessor chain can, and the explicit limit would not be
#: Python-independent if it left any of them uncounted.
_CHAIN_RULES = frozenset(
    {"addition", "multiplication", "relation", "conditionaland", "conditionalor"}
)

#: Grammar rules that always add one level of nesting wherever they
#: occur: grouping and call parentheses (``paren_expr``, ``ident_arg``,
#: ``dot_ident_arg``), a list or map literal (``list_lit``, ``map_lit``),
#: and a member-access, index, method-call or message-literal link
#: (``member_dot``, ``member_index``, ``member_dot_arg``,
#: ``member_object``).
_ALWAYS_NESTS = frozenset(
    {
        "paren_expr",
        "ident_arg",
        "dot_ident_arg",
        "list_lit",
        "map_lit",
        "member_dot",
        "member_index",
        "member_dot_arg",
        "member_object",
    }
)


def _is_nesting_construct(node: lark.Tree) -> bool:
    """Whether *node* itself is one nesting level, not a grammar wrapper.

    ``unary`` is ``member | unary_not unary | unary_neg unary`` -- a
    pass-through to ``member`` with one child, or one prefix ``!``/``-``
    link with two. ``expr`` is ``conditionalor ["?" conditionalor ":"
    expr]`` -- a pass-through with one child when there is no ``?:``, or
    a ternary with three (the condition, the ``true`` branch, and the
    ``false`` branch, itself an ``expr`` so an else-if ladder nests one
    level deeper per link, on the right, the same way the chain rules
    nest on the left).
    """
    data = str(node.data)
    if data == "unary" or data in _CHAIN_RULES:
        return len(node.children) == 2
    if data == "expr":
        return len(node.children) == 3
    return data in _ALWAYS_NESTS


@dataclass
class _DepthFrame:
    node: lark.Tree
    index: int = 0
    best_child_depth: int = 0


def _nesting_depth(node: Any) -> int:
    """The deepest nesting level under *node*: one per parenthesis, call,
    list/map literal, member-access/index/method-call link, logical
    operator and unary operator, plus every binary arithmetic,
    relational, equality and ``in`` link (:data:`_CHAIN_RULES`'s own
    docstring says why those count too) -- every other grammar rule is a
    pure wrapper and adds nothing.

    Walked iteratively, with an explicit stack of :class:`_DepthFrame`
    standing in for the call stack a recursive version would use,
    instead of Python function recursion -- so no expression, however
    deep, can make this function itself hit the recursion limit it
    exists to enforce before anything else does. Each frame resumes its
    own ``children`` at ``index`` rather than iterating them with a
    ``for`` loop, so a frame already on the stack is revisited, not
    re-entered, when control returns to it.
    """
    if not isinstance(node, lark.Tree):
        return 0
    stack = [_DepthFrame(node)]
    while True:
        frame = stack[-1]
        children = frame.node.children
        if frame.index < len(children):
            child = children[frame.index]
            frame.index += 1
            if isinstance(child, lark.Tree):
                stack.append(_DepthFrame(child))
            continue
        depth_here = (
            frame.best_child_depth + 1
            if _is_nesting_construct(frame.node)
            else frame.best_child_depth
        )
        stack.pop()
        if not stack:
            return depth_here
        parent = stack[-1]
        if depth_here > parent.best_child_depth:
            parent.best_child_depth = depth_here


def _too_deeply_nested_error(expr: str) -> CelValidationError:
    return CelValidationError(
        f"expression is nested too deeply (limit {MAX_CEL_NESTING_DEPTH})",
        expression=expr,
        too_deeply_nested=True,
    )


def _compile(expr: str) -> _Compiled:
    """Parse *expr* once and memoise the runner and its state paths."""
    with _LOCK:
        cached = _CACHE.get(expr)
        if cached is not None:
            return cached
        try:
            tree = _ENV.compile(expr)
        except Exception as exc:
            raise CelValidationError(str(exc).strip(), expression=expr) from exc
        # Checked immediately after parsing and before any of the walks
        # below -- which, like cel-python's own evaluator, recurse once
        # per tree level and have no depth budget of their own -- ever
        # runs. ``_nesting_depth`` itself never recurses, so it cannot
        # be the thing that overflows, whatever the real depth is.
        if _nesting_depth(tree) > MAX_CEL_NESTING_DEPTH:
            raise _too_deeply_nested_error(expr)
        too_large = _too_large_number(tree)
        if too_large is not None:
            raise CelValidationError(too_large, expression=expr)
        try:
            found = _collect_state_paths(tree)
            runner = _ENV.program(tree, functions=_FUNCTIONS)
            reads_whole_state = _count_state_idents(tree) != len(found)
            null_questions = tuple(_find_null_questions(tree, frozenset()))
        except RecursionError:
            # Unreachable once every expression admitted above is proven
            # safe at MAX_CEL_NESTING_DEPTH (test_cel_eval.py's own
            # sweep) -- kept only as a last-resort guard.
            raise _too_deeply_nested_error(expr) from None
        except Exception as exc:
            raise CelValidationError(str(exc).strip(), expression=expr) from exc
        paths = tuple((path, guarded) for _node, path, guarded in found)
        compiled = _Compiled(
            runner=runner,
            paths=paths,
            occurrences=tuple(
                (node, path) for node, path, guarded in found if not guarded
            ),
            reads=tuple((node, path) for node, path, _guarded in found),
            null_questions=null_questions,
            reads_whole_state=reads_whole_state,
        )
        if len(_CACHE) >= _CACHE_MAX_ENTRIES:
            _CACHE.clear()
        _CACHE[expr] = compiled
        return compiled


def _too_large_number(tree: lark.Tree) -> str | None:
    """What is wrong with the first whole number in *tree* that CEL has no room for."""
    tokens = [cast(lark.Token, literal.children[0]) for literal in tree.find_data("literal")]
    for token in sorted(tokens, key=lambda token: token.start_pos or 0):
        try:
            if token.type == "INT_LIT":
                celtypes.IntType(token.value)
            elif token.type == "UINT_LIT":
                celtypes.UintType(token.value[:-1])
        except ValueError:
            limits = (
                "with 'u' goes from 0 to 18446744073709551615"
                if token.type == "UINT_LIT"
                else f"goes from {_LOWEST} to {_HIGHEST}"
            )
            return (
                f"{token.value} is too large for CEL, where a whole number {limits}"
                f"{_as_double(token.value)}"
            )
    return None


def _as_double(literal: str) -> str:
    """How to write the whole number *literal* as a double, if it is one."""
    digits = literal.rstrip("uU")
    number = int(digits, 16 if "x" in digits.lower() else 10)
    if math.isinf(_rounded(number)):
        return ""
    digits = str(abs(number))
    sign = "-" if number < 0 else ""
    short = f"{digits[0]}.{digits[1:]}".rstrip("0").rstrip(".")
    return f". Write {sign}{short}e{len(digits) - 1} or {sign}{digits}.0"


def clear_expression_cache() -> None:
    """Drop every compiled expression. For tests and benchmarks."""
    with _LOCK:
        _CACHE.clear()


# ---------------------------------------------------------------------------
# Parse-tree inspection
# ---------------------------------------------------------------------------

#: Single-child wrapper nodes a dotted chain passes through on its way to
#: the root ``ident``.
_PASSTHROUGH = frozenset({"member", "primary"})


def _dotted_chain(node: Any) -> list[str] | None:
    """The segments of *node* if it is a pure ``a.b.c`` chain, else ``None``.

    Anything else in the chain — an index, a call, an arithmetic term —
    disqualifies it, because the result would no longer be a path that
    can be resolved structurally against a state mapping.
    """
    if not isinstance(node, lark.Tree):
        return None
    data = str(node.data)
    if data == "member_dot":
        base, name = node.children[0], node.children[1]
        prefix = _dotted_chain(base)
        if prefix is None:
            return None
        return [*prefix, str(name)]
    if data == "ident" and node.children:
        return [str(node.children[0])]
    if data in _PASSTHROUGH and len(node.children) == 1:
        return _dotted_chain(node.children[0])
    return None


def _collect_state_paths(
    node: Any, *, guarded: bool = False
) -> list[tuple[Any, str, bool]]:
    """Every ``state.`` read occurrence under *node*: node, dotted path, and
    whether it guards a ``has()``.

    Walks top-down and stops at the longest dotted chain, so
    ``state.a.b.c`` is reported once rather than once per prefix.
    """
    if not isinstance(node, lark.Tree):
        return []
    data = str(node.data)

    if data == "member_dot":
        segments = _dotted_chain(node)
        if segments is not None:
            return (
                [(node, ".".join(segments), guarded)]
                if segments[0] == "state"
                else []
            )

    if data == "ident_arg" and node.children and str(node.children[0]) == "has":
        return [
            occurrence
            for child in node.children[1:]
            for occurrence in _collect_state_paths(child, guarded=True)
        ]

    return [
        occurrence
        for child in node.children
        for occurrence in _collect_state_paths(child, guarded=guarded)
    ]


def inner_node(node: Any) -> Any:
    """*node* without the rules and parentheses around it that only pass on what
    is in them."""
    while (
        isinstance(node, lark.Tree)
        and len(node.children) == 1
        and isinstance(node.children[0], lark.Tree)
        and str(node.data) not in ("list_lit", "map_lit", "member_object")
    ):
        node = node.children[0]
    return node


def _find_null_questions(node: Any, bound: frozenset[str]) -> Iterator[_NullQuestion]:
    """Every path under *node* that is compared with the word ``null``. None in
    a ``has()``, which asks something else, and none that begins with a variable
    of a macro, which *bound* has the names of."""
    if not isinstance(node, lark.Tree):
        return
    rule = str(node.data)
    parts = node.children
    if rule == "ident_arg" and str(parts[0]) == "has":
        return
    if rule == "relation" and len(parts) == 2:
        operator_and_left = cast(lark.Tree, parts[0])
        if str(operator_and_left.data) in ("relation_eq", "relation_ne"):
            both = (operator_and_left.children[0], parts[1])
            for one, other in (both, both[::-1]):
                asked = _path_of(one) if _is_null(other) else None
                if asked is not None and asked.path[0] not in bound:
                    yield asked
    if rule == "member_dot_arg" and str(parts[1]) in LIST_MACROS and len(parts) > 2:
        arguments = cast(lark.Tree, parts[2]).children
        variable = inner_node(arguments[0])
        if len(arguments) == 2 and isinstance(variable, lark.Tree) and variable.data == "ident":
            yield from _find_null_questions(parts[0], bound)
            yield from _find_null_questions(arguments[1], bound | {str(variable.children[0])})
            return
    for part in parts:
        yield from _find_null_questions(part, bound)


def _is_null(node: Any) -> bool:
    literal = inner_node(node)
    return (
        isinstance(literal, lark.Tree)
        and str(literal.data) == "literal"
        and cast(lark.Token, literal.children[0]).type == "NULL_LIT"
    )


def _path_of(node: Any) -> _NullQuestion | None:
    """*node* as a path that begins with a name and goes on from there."""
    last = inner_node(node)
    names: list[str] = []
    reads: list[lark.Tree] = []
    current = last
    while isinstance(current, lark.Tree) and str(current.data) in ("member_dot", "member_index"):
        reads.append(current)
        if current.data == "member_dot":
            names.append(str(current.children[1]))
        else:
            names.clear()
        current = inner_node(current.children[0])
    if not reads or not isinstance(current, lark.Tree) or str(current.data) != "ident":
        return None
    names.append(str(current.children[0]))
    return _NullQuestion(last, tuple(reversed(names)), tuple(reads))


def _is_not_there(path: Sequence[str], names: Mapping[str, Any]) -> bool:
    """Whether *path* leads to nothing or to ``null`` from the values in *names*.
    What goes on after a text or a number isn't missing, but a mistake."""
    if path[0] not in names:
        return False
    current = names[path[0]]
    for part in path[1:]:
        if not isinstance(current, Mapping):
            return current is None or isinstance(current, (list, tuple, set, frozenset))
        if part not in current:
            return True
        current = current[part]
    return current is None


def _count_state_idents(node: Any) -> int:
    """How many times ``state`` is named anywhere under *node*.

    Compared against the number of collected paths to tell a plain dotted
    read from a use of ``state`` as a value in its own right.
    """
    if not isinstance(node, lark.Tree):
        return 0
    if str(node.data) == "ident" and node.children:
        return 1 if str(node.children[0]) == "state" else 0
    return sum(_count_state_idents(child) for child in node.children)


def _first_unresolved(
    paths: Sequence[str], ctx: Mapping[str, Any]
) -> str | None:
    """The first path in *paths* that *ctx* does not supply."""
    for path in paths:
        current: Any = ctx
        for part in path.split(".")[1:]:
            if isinstance(current, Mapping) and part in current:
                current = current[part]
            else:
                return path
        if current is None:
            return path
    return None


# ---------------------------------------------------------------------------
# Python -> CEL value conversion
# ---------------------------------------------------------------------------


#: The names of CEL's types as values, by the Python classes that cel-python
#: has for them; `bool` before `int`, which it subclasses.
_TYPE_VALUES: tuple[tuple[Any, str], ...] = (
    (_BOOL, "bool"),
    (celtypes.UintType, "uint"),
    (int, "int"),
    (float, "double"),
    (str, "string"),
    (bytes, "bytes"),
    (list, "list"),
    (dict, "map"),
    ((celtypes.NullType, type(None)), "null_type"),
    (datetime.datetime, "google.protobuf.Timestamp"),
    (datetime.timedelta, "google.protobuf.Duration"),
    (type, "type"),
)


def cel_to_json(value: Any) -> Any:
    """Convert a CEL result into a JSON value.

    Lists and maps keep their order; a map key that is an ``int``, ``uint``
    or ``bool`` becomes its JSON text (``"1"``, ``"true"``), as ``json.dumps``
    would write it. A timestamp becomes an ISO 8601 UTC string
    (``2026-01-02T03:04:05Z``, with a fraction only when it has one) and a
    duration an ISO 8601 duration (``PT1H30M``, ``PT0.5S``, ``-PT1M30S``).

    A type, such as ``type(x)`` gives, becomes its name.

    Raises ``ValueError`` for bytes, a non-finite double, or anything else
    with no JSON form.
    """
    # celpy hands back its own types, and plain Python ones from some
    # operations (string concatenation gives a `str`); `bool` is checked
    # before `int`, which it subclasses in both.
    if value is None:
        return None
    if isinstance(value, (celtypes.BoolType, bool)):
        return bool(value)
    if isinstance(value, int):
        return int(value)
    if isinstance(value, float):
        number = float(value)
        if not math.isfinite(number):
            raise ValueError(f"{number} is not a finite number")
        return number
    if isinstance(value, str):
        return str(value)
    if isinstance(value, bytes):
        raise ValueError("bytes have no JSON form; convert them with string()")
    if isinstance(value, datetime.datetime):
        return _iso_timestamp(value)
    if isinstance(value, datetime.timedelta):
        return _iso_duration(value)
    if isinstance(value, Mapping):
        return {_json_key(key): cel_to_json(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [cel_to_json(item) for item in value]
    if isinstance(value, type):
        for of_python, name in _TYPE_VALUES:
            if issubclass(value, of_python):
                return name
    raise ValueError(f"a {type(value).__name__} has no JSON form")


def _json_key(key: Any) -> str:
    if isinstance(key, (celtypes.BoolType, bool)):
        return "true" if key else "false"
    if isinstance(key, int):
        return str(int(key))
    if isinstance(key, str):
        return str(key)
    raise ValueError(f"a {type(key).__name__} map key has no JSON form")


def _iso_timestamp(value: datetime.datetime) -> str:
    moment = (
        value.astimezone(datetime.timezone.utc)
        if value.tzinfo is not None
        else value
    )
    # Written out: what isoformat() makes of cel-python's own class isn't the same
    # in every Python, and strftime() doesn't fill up a year before 1000 everywhere.
    text = (
        f"{moment.year:04d}-{moment.month:02d}-{moment.day:02d}"
        f"T{moment.hour:02d}:{moment.minute:02d}:{moment.second:02d}"
    )
    if moment.microsecond:
        text += f".{moment.microsecond:06d}".rstrip("0")
    return text + "Z"


def _duration_text(value: datetime.timedelta) -> str:
    """The seconds of *value*, as ``string()`` writes them: ``1.5s``."""
    micros = value // datetime.timedelta(microseconds=1)
    seconds, fraction = divmod(abs(micros), 1_000_000)
    text = f"{seconds}.{fraction:06d}".rstrip("0").rstrip(".")
    return f"{'-' if micros < 0 else ''}{text}s"


def _iso_duration(value: datetime.timedelta) -> str:
    micros = (value.days * 86_400 + value.seconds) * 1_000_000 + value.microseconds
    sign = "-" if micros < 0 else ""
    micros = abs(micros)
    hours, micros = divmod(micros, 3_600 * 1_000_000)
    minutes, micros = divmod(micros, 60 * 1_000_000)
    seconds, fraction = divmod(micros, 1_000_000)
    parts = []
    if hours:
        parts.append(f"{hours}H")
    if minutes:
        parts.append(f"{minutes}M")
    if seconds or fraction or not parts:
        second_text = str(seconds)
        if fraction:
            second_text += f".{fraction:06d}".rstrip("0")
        parts.append(f"{second_text}S")
    return f"{sign}PT{''.join(parts)}"


#: The whole numbers that CEL has.
_LOWEST = -(2**63)
_HIGHEST = 2**63 - 1


def _rounded(number: int) -> float:
    """The double for *number*, which is endless if it is too large for one."""
    try:
        return float(number)
    except OverflowError:
        return math.inf if number > 0 else -math.inf


def _numbers_in(value: Any) -> Iterator[int | float]:
    """Each number in *value*, of CEL or of Python, but not the keys of a map."""
    if isinstance(value, Mapping):
        for item in value.values():
            yield from _numbers_in(item)
    elif isinstance(value, (list, tuple, set, frozenset)):
        for item in value:
            yield from _numbers_in(item)
    elif isinstance(value, (int, float)) and not isinstance(value, _BOOL):
        yield _of_python(value)


def _refuse_rounded(result: Any, given: Mapping[str, Any]) -> None:
    """Raises ``ValueError`` if *result*, which somebody keeps, has a number of
    *given* that :func:`_to_cel` has made a double of.

    What ``uint()`` has made of that double is refused, too, unless it is the
    number that was given.
    """
    numbers = list(_numbers_in(result))
    doubles = {number for number in numbers if isinstance(number, float) and abs(number) > _HIGHEST}
    wholes = {number for number in numbers if isinstance(number, int) and number > _HIGHEST}
    if not doubles and not wholes:
        return
    lost = [
        number
        for number in _numbers_in(given)
        if isinstance(number, int)
        and not _LOWEST <= number <= _HIGHEST
        and (
            _rounded(number) in doubles
            or (_rounded(number) in wholes and number not in wholes)
        )
    ]
    if lost:
        number = min(lost)
        limit = f"up to {_HIGHEST}" if number > 0 else f"down to {_LOWEST}"
        raise ValueError(
            f"the result has {_digits(number)}, and CEL can only pass on whole numbers "
            f"{limit} exactly. Take it from the step itself, with a tag or with from:"
        )


def _digits(number: int) -> str:
    """*number* as a text, of which only the beginning if it is very long."""
    # Python refuses to write an int of more than 4300 digits, but not a Decimal.
    digits = str(Decimal(number).copy_abs())
    sign = "-" if number < 0 else ""
    return sign + (digits if len(digits) <= 40 else f"{digits[:20]}... ({len(digits)} digits)")


def _to_cel(value: Any) -> Any:
    """Convert a Python value into the CEL type system.

    A whole number that CEL has no room for becomes a double. As the key of a
    map, which can't be a double, it is left out.

    This is also the sandbox boundary: a value with no CEL counterpart
    becomes CEL ``null`` rather than being handed to the evaluator as a
    live Python object, so no expression can reach an attribute, a method
    or a class through state.
    """
    if value is None:
        return None
    if isinstance(value, bool):
        return celtypes.BoolType(value)
    if isinstance(value, int):
        if _LOWEST <= value <= _HIGHEST:
            return celtypes.IntType(value)
        return celtypes.DoubleType(_rounded(value))
    if isinstance(value, float):
        return celtypes.DoubleType(value)
    if isinstance(value, str):
        return celtypes.StringType(value)
    if isinstance(value, bytes):
        return celtypes.BytesType(value)
    if isinstance(value, Mapping):
        return celtypes.MapType(
            {
                _to_cel(key): _to_cel(item)
                for key, item in value.items()
                if not isinstance(key, int) or _LOWEST <= key <= _HIGHEST
            }
        )
    if isinstance(value, (list, tuple, set, frozenset)):
        return celtypes.ListType([_to_cel(item) for item in value])
    if isinstance(value, datetime.datetime):
        return celtypes.TimestampType(value)
    if isinstance(value, datetime.timedelta):
        return celtypes.DurationType(value)
    logger.debug(
        "CEL: %s has no CEL counterpart; exposing it as null", type(value).__name__
    )
    return None
