"""Structural checks every runnable orchestration passes before it executes.

``cof check`` (``runtime_shim.validate``), ``cof run`` (``runtime_shim.run``)
and a ``use`` effect loading its child all call :func:`structural_errors`, so
a document one of them rejects the others reject too. Three parts:

* the JSON schema (``schema/orchestration.schema.json``), reported with the
  path of the offending node;
* unknown keys. The schema leaves effects and the top level open, so a
  misspelled key would otherwise be dropped without a word. A key that is a
  near miss of a key the effect type knows (``whlie``, ``max_iteration``,
  ``adapter`` on a prompt) is an error — the author meant the known key and
  it is not being applied. Any other unknown key is a warning
  (:func:`unknown_key_warnings`): it is ignored, and may be deliberate;
* an ``interface.inputs`` default that doesn't match its declared ``type``
  (:func:`interface_default_type_errors`) — see #301. Unlike a CLI ``-e``
  value or a ``use:`` child input, a YAML/JSON default is already a typed
  value, not text to coerce: a quoted ``"3"`` for an ``integer`` input is
  the author's own mistake, so it is an error, not a silent coercion.
"""

from __future__ import annotations

import difflib
import json
import re
from collections.abc import Iterable, Mapping, Sequence
from functools import cache, lru_cache
from pathlib import Path
from typing import Any

from .finding import Finding, Rename, Replace
from .interface_inputs import _TYPE_NAMES, _matches_type
from .templates import template_syntax_error
from .yaml_load import read_yaml

__all__ = [
    "close_names",
    "group_field_errors",
    "interface_default_type_errors",
    "interface_unknown_type_errors",
    "name_syntax_error",
    "near_miss",
    "orchestration_schema",
    "schema_error_sort_key",
    "schema_errors",
    "structural_errors",
    "unknown_key_errors",
    "unknown_key_warnings",
]

#: Effect types whose ``group:`` names a concurrency-group slot they can
#: actually hold (core.concurrency.RunConcurrencyLimiter) — the leaves. A
#: container (dynamic/loop/if/reflector/use) never dispatches itself, so it
#: can never hold one; see #274.
_LEAF_EFFECT_TYPES = frozenset({"tool", "prompt"})

_SCHEMA_PATH = Path(__file__).parent.parent / "schema" / "orchestration.schema.json"

#: Effect type -> the schema definition that lists its keys.
_EFFECT_DEFS = {
    "prompt": "PromptEffect",
    "dynamic": "DynamicEffect",
    "if": "ConditionalEffect",
    "conditional": "ConditionalEffect",
    "loop": "LoopEffect",
    "reflector": "ReflectorEffect",
    "tool": "ToolEffect",
    "use": "UseEffect",
    "yield": "YieldEffect",
    "report": "ReportEffect",
}

#: Keys the compiler still reads that the schema does not list: the legacy
#: ``steps``/``strategy`` spellings of ``effects``/``flow``.
_LEGACY_CONTAINER_KEYS = frozenset({"steps", "strategy"})

#: Top-level keys a document may carry besides the schema's own properties —
#: ``runtime``/``plugins`` feed the run's configuration (see the reference's
#: File Structure section).
_EXTRA_TOP_LEVEL_KEYS = frozenset({"runtime", "plugins"}) | _LEGACY_CONTAINER_KEYS

#: A top-level ``label:`` is refused: the orchestration's own ``name:`` is
#: the run's label (#908). An effect's own ``label:`` (#861) is unrelated.
_TOP_LEVEL_LABEL_ERROR = "top level: key 'label' is now 'name' — use name: instead."

#: Keys that are not misspellings but are still a mistake for a known one.
#: ``adapter`` is a real top-level key; on an effect it is ``provider``.
_MISTAKEN_FOR = {"adapter": "provider"}

#: Keys whose value is a list of child effects. ``finally`` is only legal on
#: ``dynamic`` (and the document root, walked separately below), but a
#: near-miss key inside one is still a document author's typo worth catching
#: here rather than only at runtime (issue #272).
_CHILD_KEYS = ("effects", "steps", "then", "else", "body", "finally")


@lru_cache(maxsize=1)
def orchestration_schema() -> dict[str, Any]:
    """The orchestration JSON schema (read once per process)."""
    return json.loads(_SCHEMA_PATH.read_text(encoding="utf-8"))


#: `jsonschema.exceptions.ValidationError.json_path`'s own pattern for a
#: property name plain enough to spell `.name` rather than `['name']`.
_JSON_PATH_COMPATIBLE_PROPERTY_PATTERN = re.compile(r"^[a-zA-Z][a-zA-Z0-9_]*$")


def _error_where(err: Any) -> str:
    """Where *err* occurred, the same way ``err.json_path`` renders it,
    except a non-string mapping key (a float/bool/null YAML read as a key)
    renders as its own text instead of crashing ``jsonschema``'s own
    property, which assumes every path element is a string or an int.
    """
    path = "$"
    for elem in err.absolute_path:
        if isinstance(elem, int):
            path += f"[{elem}]"
        elif isinstance(elem, str) and _JSON_PATH_COMPATIBLE_PROPERTY_PATTERN.match(elem):
            path += f".{elem}"
        elif isinstance(elem, str):
            escaped = elem.replace("\\", "\\\\").replace("'", r"\'")
            path += f"['{escaped}']"
        else:
            # `str()`, not `repr()`: for a `float`/`bool`/`None` key the
            # two happen to agree, but a YAML timestamp key (PyYAML's own
            # implicit resolver reads `2024-01-01:` as a `datetime.date`)
            # renders `2024-01-01` this way, not `repr()`'s own
            # `datetime.date(2024, 1, 1)` -- matching electricity's own
            # `Value::py_str` exactly.
            path += f"[{elem}]"
    return path.removeprefix("$").removeprefix(".") or "top level"


def _error_message(err: Any) -> str:
    """*err*'s own message, plus the deepest sub-error when there is one.

    ``EffectDef`` dispatches on ``type`` through nested if/then and several
    definitions use ``oneOf``, so the top-level message is often a bare "is
    not valid under any of the given schemas"; the best-matching sub-error
    says what is actually wrong.
    """
    import jsonschema  # type: ignore[import-untyped]

    message = err.message
    # "{...the whole effect...} is not valid under any of the given schemas":
    # the path already says which node, and a loop's repr includes its body.
    instance_repr = repr(err.instance)
    if isinstance(err.instance, (dict, list)) and message.startswith(instance_repr):
        message = "value" + message[len(instance_repr) :]
    if err.context:
        sub = jsonschema.exceptions.best_match(err.context)
        if sub is not None and sub.message != err.message:
            message = f"{message} ({sub.message})"
    return message


def _describe_schema_error(err: Any) -> Finding:
    """``<path>: <message>``. The path is spelled the way lint spells it
    (``effects[0].each``). For a slip that can only mean one thing, it says
    what was meant, and has the fix."""
    where = _error_where(err)
    path = "" if where == "top level" else where
    key = _unexpected_key(err) if err.validator == "additionalProperties" else None
    message = f"{where}: {_rule_sentence(err) or _error_message(err)}"
    meant = _meant(err)
    fix: Replace | Rename | None = None
    if meant is not None:
        message += f" — did you mean {meant!r}?"
        fix = Rename(meant) if key is not None else Replace(meant)
    return Finding(message, _schema_code(err, path), path, key=key, fix=fix)


#: What an entry of ``rules:`` can say of its step.
_RULE_KEYS = ("only_after", "at_most", "always", "always_after")


def _rule_sentence(err: Any) -> str | None:
    """What is wrong with an entry of ``rules:`` that says nothing, or too much, of a
    step, or ``always: false``."""
    place = list(err.absolute_path)
    if place[:1] != ["rules"] or len(place) < 2:
        return None
    if place[2:] == ["always"] and err.validator == "const":
        return "can only be true. Without the entry, nothing is asked of the step"
    if place[2:] or not _chooses_between_keys(err) or not isinstance(err.instance, dict):
        return None
    *first, last = [repr(key) for key in _RULE_KEYS if key in err.instance] or [""]
    if first:
        return (
            f"an entry says one thing about a step, and this one has {', '.join(first)} and "
            f"{last}: write an entry for each"
        )
    step = err.instance.get("step")
    of = f" for {step!r}" if isinstance(step, str) else ""
    return (
        f"it doesn't say what has to hold{of}: it needs 'only_after', 'at_most', 'always' or "
        "'always_after'"
    )


def _meant(err: Any) -> str | None:
    """The allowed value, or the known key, that is a slip away from the one
    that *err* is about, if there is exactly one."""
    if err.validator == "enum" and isinstance(err.instance, str):
        allowed = (value for value in err.validator_value if isinstance(value, str))
        return only_close_name(err.instance, allowed)
    if err.validator == "additionalProperties" and len(_unexpected_keys(err)) == 1:
        key = _unexpected_key(err)
        known = frozenset(err.schema.get("properties", {}))
        return near_miss(key, known) if key is not None else None
    return None


def _schema_code(err: Any, path: str) -> str:
    if err.validator == "enum" and path.endswith("].type"):
        return "unknown-type"
    if _chooses_between_keys(err):
        return "conflicting-keys"
    codes = {
        "additionalProperties": "unknown-key",
        "required": "missing-key",
        "type": "wrong-type",
    }
    return codes.get(err.validator, "invalid-value")


def _chooses_between_keys(err: Any) -> bool:
    """Whether each of the alternatives only names a key that has to be there."""
    return err.validator == "oneOf" and all(
        set(way) == {"required"} for way in err.validator_value
    )


def _unexpected_keys(err: Any) -> list[Any]:
    """The keys the schema has no place for."""
    known = err.schema.get("properties", {})
    return [key for key in err.instance if key not in known]


def _unexpected_key(err: Any) -> str | None:
    """The first of them."""
    key = next(iter(_unexpected_keys(err)), None)
    return key if isinstance(key, str) else None


def _path_segment_sort_keys(root: Any, path: Any) -> list[tuple[int, Any]]:
    """Each of *path*'s own elements' sort key, walking *root* alongside
    it to tell a genuine array index (sorted numerically, rank 0) from a
    mapping key that merely happens to be an int/bool/float/etc. YAML
    scalar (rank 1, sorted by its own text, the same as a string key's
    own rank 2) — `err.absolute_path` alone can't tell the two apart
    (both are a plain Python ``int`` for a genuine index or an
    int-valued key alike), and comparing the *rendered* path as one
    string instead would put ``effects[10]`` before ``effects[2]``."""
    keys: list[tuple[int, Any]] = []
    node = root
    for elem in path:
        if isinstance(node, list):
            keys.append((0, elem))
        elif isinstance(elem, str):
            keys.append((2, elem))
        else:
            keys.append((1, str(elem)))
        node = _child_at(node, elem)
    return keys


def _child_at(node: Any, elem: Any) -> Any:
    """*node*'s own child at *elem* (a mapping key or a list index), or
    ``None`` when *elem* doesn't name one."""
    if isinstance(node, Mapping) and elem in node:
        return node[elem]
    is_real_index = isinstance(elem, int) and not isinstance(elem, bool)
    if isinstance(node, list) and is_real_index and 0 <= elem < len(node):
        return node[elem]
    return None


def schema_error_sort_key(root: Any, err: Any) -> tuple[list[tuple[int, Any]], str]:
    """``(path, message)`` — every place a list of schema errors is shown
    (``cof check``, a run's own refusal text, the TUI's validate view)
    sorts by this, not ``jsonschema``'s own ``str(err)`` (issue #778's own
    step 5). The path sorts element by element (:func:`_path_segment_
    sort_keys`), not as one rendered string: a shorter path that is a
    genuine prefix of a longer one still sorts first, the same way
    Python's own list/tuple comparison already works."""
    return (_path_segment_sort_keys(root, err.absolute_path), _error_message(err))


def schema_violations(orch: Any) -> list[Any]:
    """``jsonschema``'s errors, sorted by (path, message) rather than its own
    ``str(err)``. Never drops one below a literal ``None`` key, which
    `jsonschema`'s own ``descend`` would, as if there were no path segment at
    all (see :func:`.schema_corners.extended_validator`)."""
    from .schema_corners import extended_validator

    validator = extended_validator(orchestration_schema())
    return sorted(
        validator.iter_errors(orch),
        key=lambda err: schema_error_sort_key(orch, err),
    )


def schema_errors(orch: Any, misspelled: Iterable[str] = ()) -> list[str]:
    """Every schema violation in *orch*, in the order of
    :func:`schema_violations` — empty when it conforms.

    *misspelled* are the keys that :func:`unknown_key_errors` named. What
    only follows from one of them, or from one found here, is left out."""
    misspelled = list(misspelled)
    found = [
        (shown, _describe_schema_error(shown))
        for err in schema_violations(orch)
        for shown in _slips_in_alternatives(orch, err) or [err]
    ]
    named = _renamed_keys(misspelled)
    renamed = _renamed_keys([*misspelled, *(finding for _, finding in found)])
    return [
        finding
        for err, finding in found
        if not _follows_from_a_slip(err, named, renamed)
    ]


def _slips_in_alternatives(orch: Any, err: Any) -> list[Any]:
    """The slips that keep a value from being one of the alternatives it may
    be: they say more than that it is none of them."""
    slips = {
        str(_describe_schema_error(sub)): sub
        for sub in err.context or ()
        if _meant(sub) is not None
    }
    return sorted(slips.values(), key=lambda sub: schema_error_sort_key(orch, sub))


def _renamed_keys(findings: Iterable[str]) -> dict[str, dict[str, str]]:
    """The misspelled keys that *findings* name, by the path of their mapping,
    each with the key that was meant."""
    renamed: dict[str, dict[str, str]] = {}
    for found in findings:
        if not isinstance(found, Finding) or not isinstance(found.fix, Rename):
            continue
        if found.path is not None and found.key is not None:
            renamed.setdefault(found.path, {})[found.key] = found.fix.text
    return renamed


def _follows_from_a_slip(
    err: Any, named: dict[str, dict[str, str]], renamed: dict[str, dict[str, str]]
) -> bool:
    """Whether *err* goes away once the misspelled keys of its mapping are put
    right. *named* are those that have a sentence of their own already."""
    where = _error_where(err)
    path = "" if where == "top level" else where
    if err.validator == "additionalProperties":
        slips = named.get(path, {})
        return all(key in slips for key in _unexpected_keys(err))
    meant = renamed.get(path, {}).values()
    if err.validator == "required":
        # `jsonschema` says which key only in its message.
        return any(err.message == f"{key!r} is a required property" for key in meant)
    if meant and _chooses_between_keys(err):
        keys = {*err.instance, *meant}
        ways = [way for way in err.validator_value if keys.issuperset(way["required"])]
        return len(ways) == 1
    return False


@cache
def _known_effect_keys(effect_type: str) -> frozenset[str]:
    definition = orchestration_schema()["$defs"][_EFFECT_DEFS[effect_type]]
    keys = frozenset(definition.get("properties", {}))
    if effect_type in ("dynamic", "reflector"):
        keys |= _LEGACY_CONTAINER_KEYS
    return keys


@lru_cache(maxsize=1)
def _known_top_level_keys() -> frozenset[str]:
    return frozenset(orchestration_schema()["properties"]) | _EXTRA_TOP_LEVEL_KEYS


def near_miss(key: str, known: frozenset[str]) -> str | None:
    """The known key *key* was probably meant to be, or ``None``."""
    normalized = key.strip().lower().replace("-", "_")
    if normalized in known:
        return normalized
    mistaken_for = _MISTAKEN_FOR.get(normalized)
    if mistaken_for in known:
        return mistaken_for
    matches = difflib.get_close_matches(normalized, sorted(known), n=1, cutoff=0.8)
    return matches[0] if matches else None


def close_names(name: str, known: Iterable[str]) -> list[str]:
    """Those of *known* that *name* may be a misspelling of, the closest first
    and three at most, by the rule of :func:`near_miss`."""
    known = sorted(known)
    normalized = name.strip().lower().replace("-", "_")
    if normalized in known:
        return [normalized]
    return difflib.get_close_matches(normalized, known, n=3, cutoff=0.8)


def only_close_name(name: str, known: Iterable[str]) -> str | None:
    """The one of *known* that *name* is a misspelling of, if no other is close
    as well."""
    close = close_names(name, known)
    return close[0] if len(close) == 1 else None


def _unknown_keys(orch: Any) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    if not isinstance(orch, Mapping):
        return errors, warnings

    def report(key: Any, known: frozenset[str], where: str, owner: str) -> None:
        label = repr(key) if isinstance(key, str) else f"{key!r} (YAML read the unquoted key as a {type(key).__name__})"
        path = "" if where == "top level" else where
        match = near_miss(key, known) if isinstance(key, str) else None
        if match is not None:
            errors.append(
                Finding(
                    f"{where}: unknown key {label} on {owner} — did you mean '{match}'? "
                    "As written it is ignored.",
                    "unknown-key",
                    path,
                    key=key,
                    fix=Rename(match),
                )
            )
        else:
            warnings.append(
                Finding(
                    f"{where}: unknown key {label} on {owner} is ignored. "
                    f"Known keys: {', '.join(sorted(known))}.",
                    "unknown-key",
                    path,
                    key=key if isinstance(key, str) else None,
                )
            )

    top_known = _known_top_level_keys()
    for key in orch:
        # Compared the way a near miss is, so `Label:` or `LABEL:` is refused too.
        if isinstance(key, str) and key.strip().lower().replace("-", "_") == "label":
            errors.append(
                Finding(
                    _TOP_LEVEL_LABEL_ERROR, "renamed-key", key=key, fix=Rename("name")
                )
            )
        elif key not in top_known:
            report(key, top_known, "top level", "the document")

    only_type = frozenset({"type"})

    def walk(effects: Any, path: str) -> None:
        if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
            return
        for index, effect in enumerate(effects):
            if not isinstance(effect, Mapping):
                continue
            here = f"{path}[{index}]"
            raw_type = effect.get("type")
            effect_type = raw_type.strip().lower() if isinstance(raw_type, str) else ""
            if effect_type in _EFFECT_DEFS:
                known = _known_effect_keys(effect_type)
                for key in effect:
                    if key not in known:
                        report(key, known, here, f"a '{effect_type}' effect")
            elif "type" not in effect:
                # Without its type nothing else is known about the step.
                for key in effect:
                    if isinstance(key, str) and near_miss(key, only_type) == "type":
                        report(key, only_type, here, "an effect")
            for child_key in _CHILD_KEYS:
                walk(effect.get(child_key), f"{here}.{child_key}")

    effects = orch.get("effects")
    walk(effects if effects is not None else orch.get("steps"), "effects")
    walk(orch.get("finally"), "finally")
    return errors, warnings


def unknown_key_errors(orch: Any) -> list[str]:
    """Unknown keys that are near misses of a known key — the author's typo."""
    return _unknown_keys(orch)[0]


def unknown_key_warnings(orch: Any) -> list[str]:
    """Unknown keys that resemble no known key: ignored, possibly on purpose."""
    return _unknown_keys(orch)[1]


def group_field_errors(orch: Any) -> list[str]:
    """``group:`` set on anything but a tool/prompt effect — a container
    (dynamic/loop/if/reflector/use) can never hold the concurrency-group
    slot it would name, since it never dispatches itself; only a leaf effect
    does (#274).
    """
    errors: list[str] = []
    if not isinstance(orch, Mapping):
        return errors

    def walk(effects: Any, path: str) -> None:
        if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
            return
        for index, effect in enumerate(effects):
            if not isinstance(effect, Mapping):
                continue
            here = f"{path}[{index}]"
            raw_type = effect.get("type")
            effect_type = raw_type.strip().lower() if isinstance(raw_type, str) else ""
            if (
                "group" in effect
                and effect_type in _EFFECT_DEFS
                and effect_type not in _LEAF_EFFECT_TYPES
            ):
                errors.append(
                    Finding(
                        f"{here}: 'group' is only allowed on tool/prompt effects "
                        "(it names a concurrency-group slot a leaf effect holds "
                        f"at dispatch) — found on a '{effect_type}' effect.",
                        "misplaced-key",
                        here,
                        key="group",
                    )
                )
            for child_key in _CHILD_KEYS:
                walk(effect.get(child_key), f"{here}.{child_key}")

    effects = orch.get("effects")
    walk(effects if effects is not None else orch.get("steps"), "effects")
    walk(orch.get("finally"), "finally")
    return errors


def _unquote_hint(value: str, declared_type: str) -> str:
    """A hint if *value*, unquoted, would itself satisfy *declared_type*.

    Checked against how YAML itself would read the unquoted text — not
    ``_coerce``'s lenient CLI word list (``y``/``t``/``1`` for ``boolean``):
    those stay a string or become an int when actually unquoted in YAML, so
    the hint would tell the author to make a change that doesn't fix
    anything.
    """
    import yaml

    try:
        coerced = read_yaml(value)
    except yaml.YAMLError:
        return ""
    if not _matches_type(coerced, declared_type):
        return ""
    return f" — quoting it makes it a string; remove the quotes to declare it as {declared_type}"


def interface_unknown_type_errors(orch: Any) -> list[str]:
    """An ``interface.inputs`` declared ``type`` that isn't one of the six
    recognized names (#301 note 7).

    An unrecognized ``type`` is otherwise silently unchecked — not by the
    schema (``type`` is a free string there) and not by
    :func:`interface_default_type_errors` or ``check_interface_inputs``,
    which both skip a type they don't recognize rather than reject it.
    """
    if not isinstance(orch, Mapping):
        return []
    interface = orch.get("interface")
    if not isinstance(interface, Mapping):
        return []
    iface_inputs = interface.get("inputs")
    if not isinstance(iface_inputs, Mapping):
        return []

    errors: list[str] = []
    allowed = ", ".join(_TYPE_NAMES)
    for key, spec in iface_inputs.items():
        if not isinstance(spec, Mapping) or "type" not in spec:
            continue
        declared_type = spec["type"]
        if isinstance(declared_type, str) and declared_type in _TYPE_NAMES:
            continue
        meant = (
            only_close_name(declared_type, _TYPE_NAMES)
            if isinstance(declared_type, str)
            else None
        )
        hint = f" Did you mean {meant!r}?" if meant is not None else ""
        errors.append(
            Finding(
                f"interface.inputs.{key}.type: {declared_type!r} is not a recognized "
                f"type — expected one of {allowed}.{hint}",
                "invalid-value",
                f"interface.inputs.{key}",
                key="type",
                fix=Replace(meant) if meant is not None else None,
            )
        )
    return errors


def interface_default_type_errors(orch: Any) -> list[str]:
    """An ``interface.inputs`` default that doesn't match its declared ``type``.

    Applies the same ``_matches_type`` rules :func:`interface_inputs.check_interface_inputs`
    applies at run time, but without its string coercion: a default is
    already a real YAML/JSON value, not a CLI ``-e``/``use:`` value crossing
    as text, so a string default for a non-string type is always wrong — a
    quoted numeral gets a hint to unquote it, naming the input, the type and
    the value either way.
    """
    if not isinstance(orch, Mapping):
        return []
    interface = orch.get("interface")
    if not isinstance(interface, Mapping):
        return []
    iface_inputs = interface.get("inputs")
    if not isinstance(iface_inputs, Mapping):
        return []

    errors: list[str] = []
    for key, spec in iface_inputs.items():
        if not isinstance(spec, Mapping) or "default" not in spec:
            continue
        declared_type = spec.get("type")
        if not isinstance(declared_type, str) or declared_type not in _TYPE_NAMES:
            continue
        value = spec["default"]
        if _matches_type(value, declared_type):
            continue
        hint = _unquote_hint(value, declared_type) if isinstance(value, str) else ""
        errors.append(
            Finding(
                f"interface.inputs.{key}.default: declared type {declared_type!r} "
                f"but {value!r} is {type(value).__name__}{hint}.",
                "wrong-type",
                f"interface.inputs.{key}",
                key="default",
            )
        )
    return errors


def name_syntax_error(orch: Any) -> str | None:
    """Why the top-level ``name:`` template does not parse, or ``None``.

    Checked only by ``cof check`` (``cli.runtime_shim.validate``) —
    deliberately *not* folded into :func:`structural_errors`, which
    ``cof run`` and a ``use`` effect loading its child also call: a
    malformed ``name:`` is still worth flagging before a run starts, but a
    run that reaches one anyway (an unchecked file, or a child document,
    whose own ``name:`` is never read at all) must not abort over cosmetic
    display text — it warns once and continues with no label instead (see
    ``core.label``). A non-string ``name:`` stays a :func:`schema_errors`
    violation like any other wrong-typed key, shared everywhere as usual.
    """
    if not isinstance(orch, Mapping):
        return None
    name = orch.get("name")
    if not isinstance(name, str):
        return None
    reason = template_syntax_error(name)
    if reason is None:
        return None
    return Finding(
        f"name: malformed Mustache template: {reason}", "template-syntax", "name"
    )


def structural_errors(orch: Any) -> list[str]:
    """Near-miss unknown keys first (the likelier cause), then schema errors,
    then an ``interface.inputs`` unrecognized type, then a default that
    doesn't match its (recognized) type."""
    misspelled = unknown_key_errors(orch)
    return [
        *misspelled,
        *schema_errors(orch, misspelled),
        *group_field_errors(orch),
        *interface_unknown_type_errors(orch),
        *interface_default_type_errors(orch),
    ]
