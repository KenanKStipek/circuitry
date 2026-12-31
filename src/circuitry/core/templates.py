"""Mustache syntax checks and rendering that fails loudly.

A malformed template — an unclosed ``{{tag}``, a section closed under the
wrong name — is an authoring error. The compiler tokenizes every template an
orchestration renders (:func:`template_syntax_error`), so ``cof check`` and
``cof run`` reject it before anything executes; :func:`render_template`
raises :class:`TemplateError` instead of handing back the raw text, so a
template that still fails at run time goes through the effect's
``on_error`` like any other failure.
"""

from __future__ import annotations

import contextvars
import datetime
import json
from typing import Any

import chevron  # type: ignore[import-untyped]
import chevron.renderer  # type: ignore[import-untyped]
from chevron.tokenizer import ChevronError  # type: ignore[import-untyped]

__all__ = [
    "TemplateError",
    "pop_bare_effect_scope",
    "push_bare_effect_scope",
    "render_template",
    "splice_text",
    "template_syntax_error",
]

#: Per-call, per-thread/task override for ``render_template(..., escape=False)``
#: (#397) — read by :func:`_escape_aware`, which replaces
#: ``chevron.renderer._html_escape`` below. A plain module-level flag would
#: race across the real OS threads a tree-flow/loop dynamic dispatches
#: effects on; a ``ContextVar`` isolates each one (a new thread starts with
#: the default, unaffected by a sibling's in-flight render), and ``set``/
#: ``reset`` nest correctly for a render that itself triggers a render (a
#: declared prompt's own ``{{> name}}``).
_NO_ESCAPE = contextvars.ContextVar("circuitry_template_no_escape", default=False)

#: chevron's own escaper, before the module-level name below is replaced.
_html_escape = chevron.renderer._html_escape


def _escape_aware(string: str) -> str:
    if _NO_ESCAPE.get():
        return string
    return _html_escape(string)


# chevron's renderer calls ``_html_escape(thing)`` as a bare module-global
# name at render time (not a bound default argument), so replacing the name
# in its module namespace is enough to redirect every call through here —
# see the module docstring of this file for why ``render_template`` is the
# only place chevron is ever invoked.
chevron.renderer._html_escape = _escape_aware


#: One entry per enclosing effect container, nearest first: its own
#: self-alias (``"prime"`` for a document's own root or a ``use``/
#: decomposition child's own isolated root, ``"inner"`` for a reflector's
#: own inner dynamic, or a nested dynamic's own declared name) and its own
#: body-and-``finally:`` effect names. The self-alias is always a live,
#: literal top-level key in the context a bare reference resolves
#: against -- ``core.dynamic`` widens the context with exactly that one
#: key, on every dynamic, so it stays reachable this way regardless of how
#: deep a loop body, an ``if`` branch or a tree branch nests it, where the
#: canonical dotted spelling computed from the chain (``"prime.outer.d"``)
#: would not be live (#778). Populated by
#: :func:`push_bare_effect_scope` (``core.dynamic``, on every dynamic,
#: use/reflector/decomposition child root included) so a bare reference at
#: the document root, in a chain or tree dynamic, in a ``use`` child's
#: root or in ``finally:`` resolves the same way a loop body's/``if``
#: branch's own sibling already does (#778). A ``ContextVar``, not a plain
#: module global: tree-flow dispatches concurrent children onto real OS
#: threads (``cancellation.submit_with_context``), and each one must see
#: the chain as it stood at submission time without a sibling thread's own
#: further nesting leaking across.
_BARE_EFFECT_CHAIN: contextvars.ContextVar[tuple[tuple[str, frozenset[str]], ...]] = (
    contextvars.ContextVar("circuitry_bare_effect_chain", default=())
)


def push_bare_effect_scope(
    *, own_name: str, own_effect_names: frozenset[str], isolated: bool
) -> contextvars.Token[tuple[tuple[str, frozenset[str]], ...]]:
    """Push one more enclosing effect container onto the chain a bare
    reference's own fallback walks (#778) — pair with
    :func:`pop_bare_effect_scope` in a ``finally``.

    *own_name* is this container's own name — ``self.defn.name`` in
    ``core.dynamic``, always ``"prime"`` for a document's real root or a
    ``use``/decomposition child's own isolated root (every orchestration
    document compiles with that root name), ``"inner"`` for a reflector's
    own inner dynamic, or a nested dynamic's own declared name. *own_effect_names*
    is its own body-and-``finally:`` effect names — a bare head matching one
    of them resolves to ``"<own_name>.<the rest of the reference>"``,
    looked up against the same context the fallback itself just missed on.
    *own_name* alone, never a dotted path built from an ancestor's own
    name, because ``core.dynamic`` widens that same context with exactly
    this one flat key (``self.defn.name: dyn``) on every dynamic, nested
    or not — the live node stays reachable this way through a loop body,
    an ``if`` branch or a tree branch, where the canonical dotted spelling
    computed from an ancestor's own path would not be (#778).

    *isolated* starts a brand new chain rooted at *own_name* alone, sharing
    nothing with whatever chain is already running — a document executed
    via ``use``, a reflector or a decomposition plan has its own isolated
    state and its own effect names, unrelated to its caller's. Otherwise
    this container nests under the nearest entry already on the chain —
    a plain ``dynamic:`` block inside the same document.
    """
    chain = () if isolated else _BARE_EFFECT_CHAIN.get()
    new_chain = ((own_name, own_effect_names), *chain)
    return _BARE_EFFECT_CHAIN.set(new_chain)


def pop_bare_effect_scope(
    token: contextvars.Token[tuple[tuple[str, frozenset[str]], ...]],
) -> None:
    """Undo the matching :func:`push_bare_effect_scope` call."""
    _BARE_EFFECT_CHAIN.reset(token)


#: The only ``getattr`` fallback :func:`_get_key` resolves — a
#: ``datetime.date``/``datetime.datetime``'s own data fields — keyed by
#: the narrowest type each applies to. Everything else a ``getattr`` call
#: could reach (a method, ``int``/``float``'s ``real``/``imag``/
#: ``numerator``/``denominator``, ``tzinfo``/``fold``/``min``/``max``/
#: ``resolution``, any dunder) is a miss, exactly like an
#: ``AttributeError`` would be.
_DATE_ATTRS = frozenset({"year", "month", "day"})
_DATETIME_ATTRS = _DATE_ATTRS | frozenset({"hour", "minute", "second", "microsecond"})


def _get_key(
    key: str, scopes: list[Any], warn: bool = False, *, _bare_fallback: bool = True
) -> Any:
    """chevron's own ``_get_key`` (``renderer.py``), with three changes: a
    ``getattr`` hit resolves only a ``datetime.date``/``datetime.datetime``
    value's own ``year``/``month``/``day``/``hour``/``minute``/``second``/
    ``microsecond`` fields; every other attribute — a method, a dunder, any
    other type's own attributes — is treated as a miss, exactly like an
    ``AttributeError`` would be, instead of being returned; and, once every
    scope has missed, a bare reference whose first segment names an effect
    of an enclosing container falls back to that container's own dotted
    path (#778, see :func:`push_bare_effect_scope`) before giving up; and the
    nearest scope is wrapped with :func:`_wrap_container` (#1265).

    Mustache has no concept of a method call; a tag whose name happens to
    match one of its scope's methods (``title`` inside ``{{#title}}``,
    ``count``/``format``/... on any string) means the value in scope, not
    a description of that method. Vendored rather than patched upstream
    (#389) so a miss still falls through to the next scope the same way
    any other missing key does, and the one named exception — a date or
    datetime's own calendar fields, ``{{d.year}}`` — keeps resolving
    exactly as before.

    *_bare_fallback* is ``False`` only for the recursive dotted-path lookup
    the fallback itself performs — that lookup's own key already starts
    with a container's own path (``"prime..."``), never another effect's
    bare name, so it has nothing left to fall back to; without this the
    fallback could in principle recurse (a document is free to name an
    effect the same as a container's own path segment).
    """
    # An item of a list becomes a scope as it is. In place, because the section of a flag leaves
    # ``True`` on top, and chevron then takes what is under it for ``{{.}}`` by itself (#1265).
    scopes[0] = _wrap_container(scopes[0])
    if key == ".":
        return scopes[0]

    for outer_scope in scopes:
        current = outer_scope
        try:
            for child in key.split("."):
                if current is None:
                    raise KeyError(child)
                try:
                    current = current[child]
                except (TypeError, AttributeError):
                    try:
                        attr = getattr(current, child)
                    except (TypeError, AttributeError):
                        current = current[int(child)]
                    else:
                        if isinstance(current, datetime.datetime):
                            allowed = child in _DATETIME_ATTRS
                        elif isinstance(current, datetime.date):
                            allowed = child in _DATE_ATTRS
                        else:
                            allowed = False
                        current = attr if allowed else current[int(child)]
                current = _wrap_container(current)

            if current in (0, False):
                return current

            try:
                if current._CHEVRON_return_scope_when_falsy:
                    return current
            except AttributeError:
                return current or ""
        except (AttributeError, KeyError, IndexError, ValueError):
            pass

    if _bare_fallback:
        head = key.split(".", 1)[0]
        for path, names in _BARE_EFFECT_CHAIN.get():
            if head in names:
                return _get_key(f"{path}.{key}", scopes, warn, _bare_fallback=False)

    if warn:
        import sys
        from os import linesep

        sys.stderr.write(f"Could not find key '{key}'{linesep}")

    return ""


chevron.renderer._get_key = _get_key


class TemplateError(ValueError):
    """A Mustache template could not be parsed or rendered."""


def _json_text(value: Any) -> str:
    """The JSON text ``params_json`` already produces for *value* — the
    one call site every list/dict-as-JSON path in this module shares.
    """
    return json.dumps(value, ensure_ascii=False, default=str)


class _JsonAwareDict(dict):
    """A dict that stringifies as JSON so chevron's ``{{{...}}}`` splices real JSON, not repr()."""

    _CHEVRON_return_scope_when_falsy = True

    def __str__(self) -> str:
        return _json_text(self)


class _JsonAwareList(list):
    """A list that stringifies as JSON so chevron's ``{{{...}}}`` splices real JSON, not repr()."""

    _CHEVRON_return_scope_when_falsy = True

    def __str__(self) -> str:
        return _json_text(self)


def _wrap_container(value: Any) -> Any:
    """Wrap *value* in :class:`_JsonAwareDict`/:class:`_JsonAwareList` if it
    is a plain ``dict``/``list`` — one level deep only, never a whole
    state tree. Called from :func:`_get_key` at the exact points chevron
    would otherwise see a raw value: every lookup result (so a section's
    pushed scope, and a further ``{{x.y}}`` step into it, are wrapped too,
    one level at a time, as they are reached) and the root scope
    (``{{.}}``/:func:`render_template`'s own *ctx*).

    Chevron's ``{{{...}}}`` calls plain ``str()`` on whatever it finds,
    which turns a real Python list/dict into its repr (e.g.
    ``['AAPL', 'MSFT']``), not JSON; :class:`_JsonAwareDict`/
    :class:`_JsonAwareList`'s own ``__str__`` fixes that for whichever
    node chevron actually stringifies. ``json.dumps`` already walks a
    plain nested dict/list on its own, so wrapping only the node chevron
    is about to touch — rather than recursively wrapping *value*'s own
    contents up front — renders the exact same JSON text, without paying
    to walk the whole tree on every render (a tool call's state can be
    large, and this runs once per ``{{...}}`` tag) or recursing through
    it (a very deeply nested value would otherwise exhaust the stack
    before a template ever got to see it).
    """
    if isinstance(value, dict) and not isinstance(value, _JsonAwareDict):
        return _JsonAwareDict(value)
    if isinstance(value, list) and not isinstance(value, _JsonAwareList):
        return _JsonAwareList(value)
    return value


def splice_text(value: Any) -> str:
    """The text a bare ``{{var}}``/``{{{var}}}`` tag would splice for
    *value*: JSON (matching :func:`render_template`'s own wrapping) for a
    whole list or dict, ``str(value)`` otherwise.

    For a caller that resolves and stringifies a value itself, outside any
    Mustache render (``core.prompt_compose``'s own ``{{> name}}`` effect-
    reference splice, which runs before the including template ever
    reaches chevron) — so the same list/dict renders the same way there
    too.
    """
    if isinstance(value, (dict, list)):
        return _json_text(value)
    return str(value)


def _describe(exc: Exception) -> str:
    # chevron's messages span several lines ("Trying to close tag ...\nlast
    # open tag is ..."); one line reads better inside a list of errors.
    return " ".join(str(exc).split()) or type(exc).__name__


def _reject_partials(template: str, *, allow_partials: bool = False) -> None:
    """Raise :class:`ChevronError` if *template* contains a partial tag.

    Checked with chevron's own tokenizer (token type ``"partial"``), not a
    regex, so ``{{{ }}}`` and ``{{& }}`` (both tokenize as ``"no escape"``)
    are unaffected — only ``{{> name}}`` is a partial. By default partials
    are not supported: a template is rendered with chevron's defaults, so
    ``{{> name}}`` would read ``name.mustache`` from the process's working
    directory. ``allow_partials=True`` — used only by the compile-time
    syntax check (:func:`template_syntax_error`) on the exact fields
    ``{{> name}}`` composition reaches (``core.prompt_compose``) — lets a
    well-formed partial tag pass this *syntax* gate; whether the name it
    carries actually resolves is a separate, later check
    (``core.prompt_compose.check_prompt_composition``), and
    :func:`render_template` itself still always rejects one, unconditionally
    (#396 expands every ``{{> name}}`` before a template ever reaches it).
    """
    for token_type, value in chevron.tokenizer.tokenize(template):
        if token_type == "partial" and not allow_partials:
            raise ChevronError(f"partials are not supported: {{{{> {value}}}}}")


def template_syntax_error(template: str, *, allow_partials: bool = False) -> str | None:
    """Why *template* is not valid Mustache, or ``None`` when it parses."""
    try:
        _reject_partials(template, allow_partials=allow_partials)
    except Exception as exc:  # chevron raises ChevronError, and IndexError on '{{}}'
        return _describe(exc)
    return None


def render_template(
    template: str, ctx: Any, *, label: str = "template", escape: bool = True
) -> str:
    """Render *template* against *ctx*; raise :class:`TemplateError` if it cannot.

    Fails before rendering — and never touches the file system — for a
    template containing a partial tag, rather than handing it to chevron:
    this is the only render path (:func:`chevron.render` is never called
    elsewhere in this codebase), so it covers templates that exist only at
    run time — generated reflector/decompose plans, ``use: inline``
    children — not just ones ``cof check`` sees statically. ``partials_dict``
    and ``partials_path`` are also pinned so a partial tag reintroduced by a
    future chevron version still can't reach the file system.

    *escape* defaults to ``True`` — chevron's own default, so every existing
    call site is unaffected. ``escape=False`` makes every ``{{x}}`` in this
    one render insert its value exactly as ``{{{x}}}``/``{{&x}}`` already do
    (#397): prompt text (a ``prompt``/``yield`` effect's own template and
    messages, a declared prompt, a prompt file, and the question a
    model-mode ``if``/``while``/``expect:`` template asks (#925)) is not
    HTML, so escaping it only corrupts quoted text, code, JSON and XML-style
    tags a prompt commonly carries. Every other template — tool params,
    ``params_json``, ``use`` inputs/``inline``, asset refs — keeps the
    default.

    *ctx* (and, lazily, every list/dict :func:`_get_key` resolves while
    rendering) is wrapped with :func:`_wrap_container` before chevron ever
    sees it, so a whole list or dict inserted anywhere by this one render
    path — every call site in this codebase — renders as JSON text,
    matching ``params_json``, instead of Python's ``repr()``.
    """
    token = _NO_ESCAPE.set(not escape)
    try:
        _reject_partials(template)
        return str(
            chevron.render(
                template, _wrap_container(ctx), partials_dict={}, partials_path=None
            )
        )
    except ChevronError as exc:
        raise TemplateError(
            f"{label}: malformed Mustache template: {_describe(exc)}"
        ) from exc
    except Exception as exc:
        raise TemplateError(f"{label}: could not render: {_describe(exc)}") from exc
    finally:
        _NO_ESCAPE.reset(token)
